use std::path::Path;

use serde::Serialize;
use tauri::AppHandle;
use terax_state::workspace::TabId;

pub const BROWSER_SHORTCUT_EVENT: &str = "terax:browser-shortcut";
pub const BROWSER_SAVE_LOGIN_EVENT: &str = "terax:browser-save-login-prompt";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotFormat {
    Png,
    Jpeg,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NavState {
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub loading: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFindResult {
    pub found: bool,
    pub total: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserShortcutEvent {
    pub tab_id: TabId,
    pub sub_tab_id: super::SubTabId,
    pub action: &'static str,
}

pub fn clamp_zoom(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return 1.0;
    }
    (zoom.clamp(0.5, 3.0) * 100.0).round() / 100.0
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub fn map_browser_shortcut(
    key_chars: &str,
    has_cmd: bool,
    has_shift: bool,
    has_ctrl: bool,
    has_opt: bool,
) -> Option<&'static str> {
    if !has_cmd || has_ctrl || has_opt {
        return None;
    }
    let key = key_chars.to_ascii_lowercase();
    match key.as_str() {
        "l" if !has_shift => Some("focusAddress"),
        "r" if !has_shift => Some("reload"),
        "f" if !has_shift => Some("find"),
        "[" if !has_shift => Some("back"),
        "]" if !has_shift => Some("forward"),
        "[" | "{" if has_shift => Some("prevSubTab"),
        "]" | "}" if has_shift => Some("nextSubTab"),
        "t" if !has_shift => Some("newSubTab"),
        "=" | "+" => Some("zoomIn"),
        "-" if !has_shift => Some("zoomOut"),
        "0" if !has_shift => Some("zoomReset"),
        "w" if !has_shift => Some("closeTab"),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::panic::AssertUnwindSafe;
    use std::path::{Path, PathBuf};
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::slice;
    use std::sync::{Mutex, Once, OnceLock};
    use std::time::Duration;

    use base64::Engine as _;
    use block2::{Block, RcBlock};
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, NSObject, Sel};
    use objc2::{
        AnyThread, ClassType, DefinedClass, MainThreadMarker, define_class, ffi, msg_send, sel,
    };
    use objc2_app_kit::{NSApplication, NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{
        NSArray, NSDictionary, NSNumber, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
        NSURL, NSUUID,
    };
    use serde::Deserialize;
    use tauri::{AppHandle, Emitter, Manager};
    use tokio::sync::oneshot;

    use crate::modules::browser::lifecycle::{LiveMediaFlags, MemoryPressureLevel, decide_media_suspension};
    use crate::modules::browser::policy::{PopupOpenDisposition, ValidatedTarget};
    use crate::modules::browser::{
        BROWSER_DOWNLOAD_EVENT, BROWSER_SUBTAB_CLOSED_EVENT, BROWSER_SUBTAB_OPENED_EVENT,
        BrowserBounds, BrowserDownloadsState, BrowserState, BrowserSubTabClosedEvent,
        BrowserSubTabOpenedEvent, BrowserZoomState, SubTabKey, adblock, omnibox, policy,
    };

    use super::{
        BROWSER_SHORTCUT_EVENT, BrowserFindResult, BrowserShortcutEvent, NavState, ScreenshotFormat,
        clamp_zoom, map_browser_shortcut,
    };

    const LOGIN_HANDLER_NAME: &str = "tetraLoginSubmit";
    const LOGIN_CAPTURE_SCRIPT: &str = r#"/*tetra-login-capture*/
(function(){
  if (window.__tetraLoginCaptureInstalled) return;
  window.__tetraLoginCaptureInstalled = true;
  var lastSig = "";
  var lastAt = 0;

  function isVisible(el) {
    if (!el || el.disabled) return false;
    var r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }

  function findUsername(scope) {
    var selectors = [
      'input[autocomplete="username"]',
      'input[type="email"]',
      'input[name*="user" i]',
      'input[name*="email" i]',
      'input[name*="login" i]',
      'input[id*="user" i]',
      'input[id*="email" i]'
    ];
    for (var i = 0; i < selectors.length; i++) {
      var list = scope.querySelectorAll(selectors[i]);
      for (var j = 0; j < list.length; j++) {
        if (list[j].value && isVisible(list[j])) return list[j].value;
      }
    }
    var texts = scope.querySelectorAll('input[type="text"], input:not([type])');
    for (var k = 0; k < texts.length; k++) {
      if (texts[k].value && isVisible(texts[k])) return texts[k].value;
    }
    return "";
  }

  function emitLogin(formHint) {
    try {
      var scope = formHint && formHint.querySelectorAll ? formHint : document;
      var pwInputs = scope.querySelectorAll('input[type="password"]');
      var password = "";
      var activeForm = formHint || null;
      for (var i = 0; i < pwInputs.length; i++) {
        if (pwInputs[i].value) {
          password = pwInputs[i].value;
          activeForm = activeForm || pwInputs[i].form || null;
          break;
        }
      }
      if (!password) return;
      var username = findUsername(activeForm || document);
      var origin = window.location.origin;
      if (!origin || origin === "null") return;
      var actionUrl = (activeForm && typeof activeForm.action === "string" && activeForm.action)
        ? activeForm.action
        : window.location.href;
      var sig = origin + "|" + username + "|" + password;
      var now = Date.now();
      if (sig === lastSig && now - lastAt < 800) return;
      lastSig = sig;
      lastAt = now;
      var handler = window.webkit
        && window.webkit.messageHandlers
        && window.webkit.messageHandlers.tetraLoginSubmit;
      if (handler && typeof handler.postMessage === "function") {
        handler.postMessage(JSON.stringify({
          origin: origin,
          actionUrl: actionUrl,
          username: username,
          password: password
        }));
      }
    } catch (_) {}
  }

  document.addEventListener("submit", function(ev) {
    emitLogin(ev && ev.target ? ev.target : null);
  }, true);

  document.addEventListener("keydown", function(ev) {
    if (!ev || ev.key !== "Enter") return;
    var target = ev.target;
    if (!target || target.tagName !== "INPUT") return;
    if (target.type === "password" || (target.form && target.form.querySelector('input[type="password"]'))) {
      emitLogin(target.form || null);
    }
  }, true);
})();
"#;

    const DISPATCH_MEMORYPRESSURE_WARN: usize = 0x02;
    const DISPATCH_MEMORYPRESSURE_CRITICAL: usize = 0x04;

    unsafe extern "C" {
        static _dispatch_source_type_memorypressure: c_void;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
        fn dispatch_source_create(
            source_type: *const c_void,
            handle: usize,
            mask: usize,
            queue: *mut c_void,
        ) -> *mut c_void;
        fn dispatch_set_context(object: *mut c_void, context: *mut c_void);
        fn dispatch_source_set_event_handler_f(
            source: *mut c_void,
            handler: extern "C" fn(*mut c_void),
        );
        fn dispatch_source_get_data(source: *mut c_void) -> usize;
        fn dispatch_resume(object: *mut c_void);
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CapturedLoginPayload {
        origin: String,
        action_url: String,
        username: String,
        password: String,
    }

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static WEBVIEW_REGISTRY: OnceLock<Mutex<HashMap<usize, SubTabKey>>> = OnceLock::new();
    static NATIVE_KEYS: OnceLock<Mutex<HashSet<SubTabKey>>> = OnceLock::new();
    static UCC_REFCOUNTS: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    static LOGIN_WKS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    static ADBLOCK_SCRIPT_UCCS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    static BROWSER_WK_CLASS: OnceLock<Option<usize>> = OnceLock::new();
    static KEY_MONITOR_ONCE: Once = Once::new();
    static LOGIN_PROTOCOL_ONCE: Once = Once::new();
    static NAV_PROTOCOL_ONCE: Once = Once::new();
    static UI_PROTOCOL_ONCE: Once = Once::new();
    static DOWNLOAD_PROTOCOL_ONCE: Once = Once::new();
    static MEMORY_PRESSURE_ONCE: Once = Once::new();
    type MemoryPressureCallback = Box<dyn Fn(MemoryPressureLevel) + Send + Sync>;
    static MEMORY_PRESSURE_HANDLER: OnceLock<MemoryPressureCallback> = OnceLock::new();

    struct ObserverIvars {
        key: SubTabKey,
        kvo_attached: Cell<bool>,
    }

    struct DownloadIvars {
        key: SubTabKey,
        tracking_key: RefCell<String>,
        path: RefCell<Option<PathBuf>>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[ivars = DownloadIvars]
        struct TetraDownloadDelegate;

        unsafe impl NSObjectProtocol for TetraDownloadDelegate {}

        impl TetraDownloadDelegate {
            #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
            fn decide_destination(
                &self,
                download: *mut AnyObject,
                response: *mut AnyObject,
                suggested_filename: *mut NSString,
                completion_handler: *mut AnyObject,
            ) {
                let mut file_url: Option<Retained<NSURL>> = None;
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let Some(app) = APP_HANDLE.get() else {
                        return;
                    };
                    let Some(dl_state) = app.try_state::<BrowserDownloadsState>() else {
                        return;
                    };
                    let mut url_str = String::new();
                    if !download.is_null() {
                        let req: *mut AnyObject = msg_send![download, originalRequest];
                        if !req.is_null() {
                            let url_obj: *mut NSURL = msg_send![req, URL];
                            if !url_obj.is_null() {
                                let abs: *mut NSString = msg_send![url_obj, absoluteString];
                                url_str = nsstring_to_rust(abs).unwrap_or_default();
                            }
                        }
                    }
                    if url_str.is_empty() && !response.is_null() {
                        let url_obj: *mut NSURL = msg_send![response, URL];
                        if !url_obj.is_null() {
                            let abs: *mut NSString = msg_send![url_obj, absoluteString];
                            url_str = nsstring_to_rust(abs).unwrap_or_default();
                        }
                    }
                    let suggested = nsstring_to_rust(suggested_filename)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "download".to_owned());
                    let tracking_key = format!("{url_str}#{}", download as usize);
                    *self.ivars().tracking_key.borrow_mut() = tracking_key.clone();
                    let (target_path, payload) = dl_state.begin_download_with_name(
                        self.ivars().key,
                        &tracking_key,
                        &url_str,
                        &suggested,
                    );
                    *self.ivars().path.borrow_mut() = Some(target_path.clone());
                    let _ = app.emit_to("main", BROWSER_DOWNLOAD_EVENT, payload);
                    let ns_path = NSString::from_str(&target_path.to_string_lossy());
                    file_url = Some(NSURL::fileURLWithPath_isDirectory(&ns_path, false));
                }));

                if !completion_handler.is_null() {
                    let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let blk = &*completion_handler.cast::<Block<dyn Fn(*const NSURL)>>();
                        let arg = file_url.as_ref().map_or(std::ptr::null(), Retained::as_ptr);
                        blk.call((arg,));
                    }));
                }
            }

            #[unsafe(method(downloadDidFinish:))]
            fn download_did_finish(&self, download: *mut AnyObject) {
                self.finish_download(download, true);
            }

            #[unsafe(method(download:didFailWithError:resumeData:))]
            fn download_did_fail(
                &self,
                download: *mut AnyObject,
                _error: *mut AnyObject,
                _resume_data: *mut AnyObject,
            ) {
                self.finish_download(download, false);
            }
        }
    );

    impl TetraDownloadDelegate {
        fn new(key: SubTabKey) -> Retained<Self> {
            DOWNLOAD_PROTOCOL_ONCE.call_once(|| unsafe {
                if let Some(proto) = AnyProtocol::get(c"WKDownloadDelegate") {
                    let cls_ptr = Self::class() as *const AnyClass as *mut AnyClass;
                    let _ = ffi::class_addProtocol(cls_ptr, proto);
                }
            });
            let alloc = Self::alloc().set_ivars(DownloadIvars {
                key,
                tracking_key: RefCell::new(String::new()),
                path: RefCell::new(None),
            });
            unsafe { msg_send![super(alloc), init] }
        }

        fn finish_download(&self, download: *mut AnyObject, success: bool) {
            if !download.is_null() {
                ACTIVE_DOWNLOADS.with(|m| {
                    m.borrow_mut().remove(&(download as usize));
                });
            }
            let Some(app) = APP_HANDLE.get() else {
                return;
            };
            let Some(dl_state) = app.try_state::<BrowserDownloadsState>() else {
                return;
            };
            let tracking_key = self.ivars().tracking_key.borrow().clone();
            let reported_path = self.ivars().path.borrow().clone();
            let payload = dl_state.finish_download_by_key(
                self.ivars().key,
                &tracking_key,
                reported_path,
                success,
            );
            let _ = app.emit_to("main", BROWSER_DOWNLOAD_EVENT, payload);
        }
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[ivars = ObserverIvars]
        struct TetraBrowserObserver;

        unsafe impl NSObjectProtocol for TetraBrowserObserver {}

        impl TetraBrowserObserver {
            #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
            fn observe_value_for_key_path(
                &self,
                key_path: Option<&NSString>,
                of_object: Option<&AnyObject>,
                _change: Option<&AnyObject>,
                _context: *mut c_void,
            ) {
                let (Some(key_path), Some(object), Some(app)) =
                    (key_path, of_object, APP_HANDLE.get())
                else {
                    return;
                };
                let key = self.ivars().key;
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    if app.state::<BrowserState>().is_sleeping(key) {
                        return;
                    }
                    if key_path.isEqualToString(&NSString::from_str("title")) {
                        let title_ptr: *mut NSString = msg_send![object, title];
                        if let Some(title) = nsstring_to_rust(title_ptr) {
                            let trimmed = title.trim().to_owned();
                            if trimmed.is_empty() {
                                return;
                            }
                            if let Some(snapshot) = app.state::<BrowserState>().update_and_emit(
                                app,
                                key,
                                |entry| {
                                    entry.snapshot.title = trimmed.clone();
                                },
                            ) {
                                if let Some(history) = app.try_state::<omnibox::BrowserHistoryState>() {
                                    omnibox::update_visit_title(
                                        app,
                                        &history,
                                        &snapshot.url,
                                        &trimmed,
                                    );
                                }
                            }
                        }
                    } else if key_path.isEqualToString(&NSString::from_str("URL")) {
                        let url_obj: *mut NSURL = msg_send![object, URL];
                        if url_obj.is_null() {
                            return;
                        }
                        let abs: *mut NSString = msg_send![url_obj, absoluteString];
                        let Some(raw) = nsstring_to_rust(abs) else {
                            return;
                        };
                        if raw == "about:blank" {
                            return;
                        }
                        let can_go_back: bool = msg_send![object, canGoBack];
                        let can_go_forward: bool = msg_send![object, canGoForward];
                        let favicon = tauri::Url::parse(&raw)
                            .ok()
                            .and_then(|u| policy::default_favicon_url(&u));
                        app.state::<BrowserState>()
                            .update_and_emit(app, key, |entry| {
                                entry.snapshot.url = raw;
                                entry.snapshot.favicon = favicon;
                                entry.snapshot.can_go_back = can_go_back;
                                entry.snapshot.can_go_forward = can_go_forward;
                            });
                    }
                }));
            }

            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn decide_policy_for_navigation_action(
                &self,
                _webview: *mut AnyObject,
                action: *mut AnyObject,
                decision_handler: *mut AnyObject,
            ) {
                // WKNavigationActionPolicy: 0 = Cancel, 1 = Allow, 2 = Download
                let mut policy_code: isize = 1;
                let key = self.ivars().key;
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    if !action.is_null() {
                        let can_dl: bool =
                            msg_send![action, respondsToSelector: sel!(shouldPerformDownload)];
                        let should_dl = can_dl && {
                            let val: bool = msg_send![action, shouldPerformDownload];
                            val
                        };
                        if should_dl {
                            policy_code = 2;
                            return;
                        }
                        let req: *mut AnyObject = msg_send![action, request];
                        if !req.is_null() {
                            let url_obj: *mut NSURL = msg_send![req, URL];
                            if !url_obj.is_null() {
                                let abs: *mut NSString = msg_send![url_obj, absoluteString];
                                if let Some(raw) = nsstring_to_rust(abs) {
                                    if let Ok(parsed) = tauri::Url::parse(&raw) {
                                        let root = APP_HANDLE
                                            .get()
                                            .and_then(|app| app.state::<BrowserState>().read_root(key));
                                        if !policy::is_navigation_allowed(&parsed, root.as_deref()) {
                                            policy_code = 0;
                                        }
                                    } else {
                                        policy_code = 0;
                                    }
                                }
                            }
                        }
                    }
                }));
                if !decision_handler.is_null() {
                    let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let blk = &*decision_handler.cast::<Block<dyn Fn(isize)>>();
                        blk.call((policy_code,));
                    }));
                }
            }

            #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
            fn decide_policy_for_navigation_response(
                &self,
                _webview: *mut AnyObject,
                response: *mut AnyObject,
                decision_handler: *mut AnyObject,
            ) {
                // WKNavigationResponsePolicy: 1 = Allow, 2 = Download
                let mut policy_code: isize = 1;
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    if !response.is_null() {
                        let can_show: bool = msg_send![response, canShowMIMEType];
                        if !can_show {
                            policy_code = 2;
                        }
                    }
                }));
                if !decision_handler.is_null() {
                    let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let blk = &*decision_handler.cast::<Block<dyn Fn(isize)>>();
                        blk.call((policy_code,));
                    }));
                }
            }

            #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
            fn navigation_action_did_become_download(
                &self,
                _webview: *mut AnyObject,
                _action: *mut AnyObject,
                download: *mut AnyObject,
            ) {
                attach_download_delegate(self.ivars().key, download);
            }

            #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
            fn navigation_response_did_become_download(
                &self,
                _webview: *mut AnyObject,
                _response: *mut AnyObject,
                download: *mut AnyObject,
            ) {
                attach_download_delegate(self.ivars().key, download);
            }

            #[unsafe(method(webView:didStartProvisionalNavigation:))]
            fn did_start_provisional_navigation(
                &self,
                webview: *mut AnyObject,
                _nav: *mut AnyObject,
            ) {
                handle_native_nav_event(self.ivars().key, webview, true, false, false);
            }

            #[unsafe(method(webView:didCommitNavigation:))]
            fn did_commit_navigation(&self, webview: *mut AnyObject, _nav: *mut AnyObject) {
                handle_native_nav_event(self.ivars().key, webview, true, false, true);
            }

            #[unsafe(method(webView:didFinishNavigation:))]
            fn did_finish_navigation(&self, webview: *mut AnyObject, _nav: *mut AnyObject) {
                handle_native_nav_event(self.ivars().key, webview, false, true, true);
            }

            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn did_fail_navigation(
                &self,
                webview: *mut AnyObject,
                _nav: *mut AnyObject,
                _err: *mut AnyObject,
            ) {
                handle_native_nav_event(self.ivars().key, webview, false, false, false);
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn did_fail_provisional_navigation(
                &self,
                webview: *mut AnyObject,
                _nav: *mut AnyObject,
                _err: *mut AnyObject,
            ) {
                handle_native_nav_event(self.ivars().key, webview, false, false, false);
            }

            #[unsafe(method(webViewWebContentProcessDidTerminate:))]
            fn web_content_process_did_terminate(&self, webview: *mut AnyObject) {
                let key = self.ivars().key;
                let Some(app) = APP_HANDLE.get() else {
                    return;
                };
                if app.state::<BrowserState>().is_visible(key) {
                    if !webview.is_null() {
                        let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                            let _nav: Option<Retained<AnyObject>> = msg_send![webview, reload];
                        }));
                    }
                    return;
                }
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    super::super::handle_terminated_hidden_subtab(&app_handle, key).await;
                });
            }
        }
    );

    impl TetraBrowserObserver {
        fn new(wk: &AnyObject, key: SubTabKey) -> Retained<Self> {
            NAV_PROTOCOL_ONCE.call_once(|| unsafe {
                if let Some(proto) = AnyProtocol::get(c"WKNavigationDelegate") {
                    let cls_ptr = Self::class() as *const AnyClass as *mut AnyClass;
                    let _ = ffi::class_addProtocol(cls_ptr, proto);
                }
            });
            let alloc = Self::alloc().set_ivars(ObserverIvars {
                key,
                kvo_attached: Cell::new(false),
            });
            let observer: Retained<Self> = unsafe { msg_send![super(alloc), init] };
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_title = NSString::from_str("title");
                let ns_url = NSString::from_str("URL");
                // NSKeyValueObservingOptionNew = 1
                let _: () = msg_send![
                    wk,
                    addObserver: &*observer,
                    forKeyPath: &*ns_title,
                    options: 1_usize,
                    context: std::ptr::null_mut::<c_void>()
                ];
                let _: () = msg_send![
                    wk,
                    addObserver: &*observer,
                    forKeyPath: &*ns_url,
                    options: 1_usize,
                    context: std::ptr::null_mut::<c_void>()
                ];
                observer.ivars().kvo_attached.set(true);
            }));
            observer
        }

        fn detach(&self, wk: &AnyObject) {
            if !self.ivars().kvo_attached.replace(false) {
                return;
            }
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_title = NSString::from_str("title");
                let ns_url = NSString::from_str("URL");
                let _: () = msg_send![wk, removeObserver: self, forKeyPath: &*ns_title];
                let _: () = msg_send![wk, removeObserver: self, forKeyPath: &*ns_url];
            }));
        }
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[ivars = ()]
        struct TetraBrowserUIDelegate;

        unsafe impl NSObjectProtocol for TetraBrowserUIDelegate {}

        impl TetraBrowserUIDelegate {
            #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
            fn run_alert(
                &self,
                webview: *mut AnyObject,
                message: *mut NSString,
                frame: *mut AnyObject,
                completion_handler: *mut AnyObject,
            ) {
                unsafe {
                    js_alert_panel(webview, message, frame, completion_handler);
                }
            }

            #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
            fn run_confirm(
                &self,
                webview: *mut AnyObject,
                message: *mut NSString,
                frame: *mut AnyObject,
                completion_handler: *mut AnyObject,
            ) {
                unsafe {
                    js_confirm_panel(webview, message, frame, completion_handler);
                }
            }

            #[unsafe(method(webView:runJavaScriptTextInputPanelWithMessage:defaultText:initiatedByFrame:completionHandler:))]
            fn run_prompt(
                &self,
                webview: *mut AnyObject,
                prompt: *mut NSString,
                default_text: *mut NSString,
                frame: *mut AnyObject,
                completion_handler: *mut AnyObject,
            ) {
                unsafe {
                    js_prompt_panel(webview, prompt, default_text, frame, completion_handler);
                }
            }

            #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
            fn run_open_panel(
                &self,
                _webview: *mut AnyObject,
                parameters: *mut AnyObject,
                _frame: *mut AnyObject,
                completion_handler: *mut AnyObject,
            ) {
                let selected: Option<Retained<NSArray<NSURL>>> =
                    objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let mtm = MainThreadMarker::new()?;
                        let panel = NSOpenPanel::openPanel(mtm);
                        panel.setCanChooseFiles(true);
                        if !parameters.is_null() {
                            let allow_multi: bool =
                                msg_send![parameters, allowsMultipleSelection];
                            let allow_dir: bool = msg_send![parameters, allowsDirectories];
                            panel.setAllowsMultipleSelection(allow_multi);
                            panel.setCanChooseDirectories(allow_dir);
                        }
                        let response = panel.runModal();
                        if response == NSModalResponseOK {
                            Some(panel.URLs())
                        } else {
                            None
                        }
                    }))
                    .ok()
                    .flatten();

                if !completion_handler.is_null() {
                    let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let blk = &*completion_handler
                            .cast::<Block<dyn Fn(*const NSArray<NSURL>)>>();
                        let arg = selected.as_ref().map_or(std::ptr::null(), Retained::as_ptr);
                        blk.call((arg,));
                    }));
                }
            }

            #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
            fn request_media_capture_permission(
                &self,
                _webview: *mut AnyObject,
                _origin: *mut AnyObject,
                _frame: *mut AnyObject,
                _capture_type: isize,
                decision_handler: *mut AnyObject,
            ) {
                if !decision_handler.is_null() {
                    let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let blk = &*decision_handler.cast::<Block<dyn Fn(isize)>>();
                        // WKPermissionDecision::Prompt = 0
                        blk.call((0_isize,));
                    }));
                }
            }

            #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
            fn create_webview_with_config(
                &self,
                opener_wk: *mut AnyObject,
                configuration: *mut AnyObject,
                action: *mut AnyObject,
                window_features: *mut AnyObject,
            ) -> *mut AnyObject {
                unsafe {
                    handle_create_webview(opener_wk, configuration, action, window_features)
                }
            }

            #[unsafe(method(webViewDidClose:))]
            fn did_close(&self, wk_ptr: *mut AnyObject) {
                if wk_ptr.is_null() {
                    return;
                }
                let key = {
                    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&(wk_ptr as usize))
                };
                let (Some(key), Some(app)) = (key, APP_HANDLE.get().cloned()) else {
                    return;
                };
                tauri::async_runtime::spawn(async move {
                    app.state::<BrowserState>().close_subtab(&app, key);
                    let _ = app.emit_to(
                        "main",
                        BROWSER_SUBTAB_CLOSED_EVENT,
                        BrowserSubTabClosedEvent {
                            tab_id: key.0,
                            sub_tab_id: key.1,
                        },
                    );
                });
            }
        }
    );

    impl TetraBrowserUIDelegate {
        fn new() -> Retained<Self> {
            UI_PROTOCOL_ONCE.call_once(|| unsafe {
                if let Some(proto) = AnyProtocol::get(c"WKUIDelegate") {
                    let cls_ptr = Self::class() as *const AnyClass as *mut AnyClass;
                    let _ = ffi::class_addProtocol(cls_ptr, proto);
                }
            });
            let alloc = Self::alloc().set_ivars(());
            unsafe { msg_send![super(alloc), init] }
        }
    }

    struct NativeWebviewRecord {
        webview: Retained<AnyObject>,
        _ui_delegate: Retained<TetraBrowserUIDelegate>,
        observer: Retained<TetraBrowserObserver>,
        media_suspended: Cell<bool>,
        last_rect: Cell<Option<(i32, i32, i32, i32)>>,
        last_hidden: Cell<Option<bool>>,
    }

    thread_local! {
        static NATIVE_WEBVIEWS: RefCell<HashMap<SubTabKey, NativeWebviewRecord>> =
            RefCell::new(HashMap::new());
        static SLEEPING_STATES: RefCell<HashMap<SubTabKey, Retained<AnyObject>>> =
            RefCell::new(HashMap::new());
        static ACTIVE_DOWNLOADS: RefCell<HashMap<usize, Retained<TetraDownloadDelegate>>> =
            RefCell::new(HashMap::new());
        static COMPILED_ADBLOCK_CACHE: RefCell<Option<(String, u64, Retained<AnyObject>)>> =
            const { RefCell::new(None) };
    }

    fn registry() -> &'static Mutex<HashMap<usize, SubTabKey>> {
        WEBVIEW_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn native_keys() -> &'static Mutex<HashSet<SubTabKey>> {
        NATIVE_KEYS.get_or_init(|| Mutex::new(HashSet::new()))
    }

    fn ucc_refcounts() -> &'static Mutex<HashMap<usize, usize>> {
        UCC_REFCOUNTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn login_wks() -> &'static Mutex<HashSet<usize>> {
        LOGIN_WKS.get_or_init(|| Mutex::new(HashSet::new()))
    }

    fn adblock_script_uccs() -> &'static Mutex<HashSet<usize>> {
        ADBLOCK_SCRIPT_UCCS.get_or_init(|| Mutex::new(HashSet::new()))
    }

    pub fn has_native_webview(key: SubTabKey) -> bool {
        native_keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&key)
    }

    fn attach_download_delegate(key: SubTabKey, download: *mut AnyObject) {
        if download.is_null() {
            return;
        }
        let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let del = TetraDownloadDelegate::new(key);
            let _: () = msg_send![download, setDelegate: &*del];
            ACTIVE_DOWNLOADS.with(|m| {
                m.borrow_mut().insert(download as usize, del);
            });
        }));
    }

    unsafe extern "C-unwind" fn perform_key_equivalent_no(
        _this: *mut AnyObject,
        _cmd: Sel,
        _event: *mut AnyObject,
    ) -> Bool {
        // Mirror wry's child-webview override so Cmd+key menu bindings propagate cleanly.
        Bool::NO
    }

    unsafe fn browser_wk_class() -> Option<&'static AnyClass> {
        let addr_opt = *BROWSER_WK_CLASS.get_or_init(|| {
            let super_cls = AnyClass::get(c"WKWebView")?;
            if let Some(existing) = AnyClass::get(c"TetraBrowserWebView") {
                return Some(existing as *const AnyClass as usize);
            }
            let cls_ptr = unsafe {
                ffi::objc_allocateClassPair(
                    super_cls as *const AnyClass,
                    c"TetraBrowserWebView".as_ptr(),
                    0,
                )
            };
            if cls_ptr.is_null() {
                return None;
            }
            let imp: objc2::runtime::Imp =
                unsafe { std::mem::transmute(perform_key_equivalent_no as *const c_void) };
            #[cfg(target_arch = "aarch64")]
            let types = c"B@:@".as_ptr();
            #[cfg(not(target_arch = "aarch64"))]
            let types = c"c@:@".as_ptr();
            let _ = unsafe {
                ffi::class_addMethod(cls_ptr, sel!(performKeyEquivalent:), imp, types)
            };
            unsafe {
                ffi::objc_registerClassPair(cls_ptr);
            }
            Some(cls_ptr as *const AnyClass as usize)
        });
        addr_opt.map(|addr| unsafe { &*(addr as *const AnyClass) })
    }

    unsafe fn rect_for_bounds(parent_view: *mut AnyObject, bounds: BrowserBounds) -> NSRect {
        let (x, y, width, height) = bounds.sanitized();
        if parent_view.is_null() {
            return NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        }
        let parent_frame: NSRect = unsafe { msg_send![parent_view, frame] };
        let is_flipped: bool = unsafe { msg_send![parent_view, isFlipped] };
        let origin_y = if is_flipped {
            y
        } else {
            parent_frame.size.height - y - height
        };
        NSRect::new(NSPoint::new(x, origin_y), NSSize::new(width, height))
    }

    unsafe fn is_camera_or_mic_active(wk: &AnyObject) -> bool {
        objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let has_cam: bool = msg_send![wk, respondsToSelector: sel!(cameraCaptureState)];
            let cam_active = has_cam && {
                let state: isize = msg_send![wk, cameraCaptureState];
                state != 0
            };
            if cam_active {
                return true;
            }
            let has_mic: bool = msg_send![wk, respondsToSelector: sel!(microphoneCaptureState)];
            has_mic && {
                let state: isize = msg_send![wk, microphoneCaptureState];
                state != 0
            }
        }))
        .unwrap_or(false)
    }

    unsafe fn sync_media_suspension(wk: &AnyObject, visible: bool, suspended_flag: &Cell<bool>) {
        if visible {
            if !suspended_flag.get() {
                return;
            }
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let responds: bool = msg_send![
                    wk,
                    respondsToSelector: sel!(setAllMediaPlaybackSuspended:completionHandler:)
                ];
                if !responds {
                    return;
                }
                if suspended_flag.replace(false) {
                    let nil_cb: *const AnyObject = std::ptr::null();
                    let _: () = msg_send![
                        wk,
                        setAllMediaPlaybackSuspended: false,
                        completionHandler: nil_cb
                    ];
                }
            }));
            return;
        }
        if suspended_flag.get() {
            return;
        }
        let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let responds: bool = msg_send![
                wk,
                respondsToSelector: sel!(setAllMediaPlaybackSuspended:completionHandler:)
            ];
            if !responds {
                return;
            }
            let capture_active = is_camera_or_mic_active(wk);
            let nil_cb: *const AnyObject = std::ptr::null();
            match decide_media_suspension(false, capture_active) {
                crate::modules::browser::lifecycle::MediaSuspensionAction::Resume => {}
                crate::modules::browser::lifecycle::MediaSuspensionAction::Suspend => {
                    if !suspended_flag.replace(true) {
                        let _: () = msg_send![
                            wk,
                            setAllMediaPlaybackSuspended: true,
                            completionHandler: nil_cb
                        ];
                    }
                }
                crate::modules::browser::lifecycle::MediaSuspensionAction::PreserveActiveCapture => {
                }
            }
        }));
    }

    unsafe fn setup_browser_wk(
        app: &AppHandle,
        wk: Retained<AnyObject>,
        key: SubTabKey,
        initial_zoom: f64,
    ) {
        let clamped_zoom = clamp_zoom(initial_zoom);
        // NSViewMinYMargin = 8, matching wry child webviews.
        let _: () = unsafe { msg_send![&*wk, setAutoresizingMask: 8_usize] };
        let responds_ua: bool =
            unsafe { msg_send![&*wk, respondsToSelector: sel!(setCustomUserAgent:)] };
        if responds_ua {
            let ns_ua = NSString::from_str(policy::SAFARI_MACOS_USER_AGENT);
            let _: () = unsafe { msg_send![&*wk, setCustomUserAgent: &*ns_ua] };
        }
        let responds_insp: bool =
            unsafe { msg_send![&*wk, respondsToSelector: sel!(setInspectable:)] };
        if responds_insp {
            let _: () = unsafe { msg_send![&*wk, setInspectable: true] };
        }
        let responds_nav_gest: bool = unsafe {
            msg_send![&*wk, respondsToSelector: sel!(setAllowsBackForwardNavigationGestures:)]
        };
        if responds_nav_gest {
            let _: () = unsafe { msg_send![&*wk, setAllowsBackForwardNavigationGestures: true] };
        }
        let responds_mag: bool =
            unsafe { msg_send![&*wk, respondsToSelector: sel!(setAllowsMagnification:)] };
        if responds_mag {
            let _: () = unsafe { msg_send![&*wk, setAllowsMagnification: true] };
        }
        let responds_preview: bool =
            unsafe { msg_send![&*wk, respondsToSelector: sel!(setAllowsLinkPreview:)] };
        if responds_preview {
            let _: () = unsafe { msg_send![&*wk, setAllowsLinkPreview: true] };
        }
        let responds_zoom: bool =
            unsafe { msg_send![&*wk, respondsToSelector: sel!(setPageZoom:)] };
        if responds_zoom {
            let _: () = unsafe { msg_send![&*wk, setPageZoom: clamped_zoom] };
        }

        let ui_delegate = TetraBrowserUIDelegate::new();
        let _: () = unsafe { msg_send![&*wk, setUIDelegate: &*ui_delegate] };
        let observer = TetraBrowserObserver::new(&wk, key);
        let _: () = unsafe { msg_send![&*wk, setNavigationDelegate: &*observer] };

        unsafe {
            attach_login_capture(&wk);
        }

        {
            let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(Retained::as_ptr(&wk) as usize, key);
        }
        {
            let mut keys = native_keys().lock().unwrap_or_else(|e| e.into_inner());
            keys.insert(key);
        }
        NATIVE_WEBVIEWS.with(|m| {
            m.borrow_mut().insert(
                key,
                NativeWebviewRecord {
                    webview: wk,
                    _ui_delegate: ui_delegate,
                    observer,
                    media_suspended: Cell::new(false),
                    last_rect: Cell::new(None),
                    last_hidden: Cell::new(None),
                },
            );
        });

        unsafe {
            install_keyboard_monitor();
        }
        let _ = APP_HANDLE.set(app.clone());
    }

    unsafe fn dispose_native_record(rec: NativeWebviewRecord) {
        let wk_ptr = Retained::as_ptr(&rec.webview) as usize;
        {
            let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&wk_ptr);
        }
        let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            rec.observer.detach(&rec.webview);
            let nil: *const AnyObject = std::ptr::null();
            let _: () = msg_send![&*rec.webview, setNavigationDelegate: nil];
            let _: () = msg_send![&*rec.webview, setUIDelegate: nil];
            detach_login_capture(&rec.webview);
            let _: () = msg_send![&*rec.webview, stopLoading];
            let _: () = msg_send![&*rec.webview, setHidden: true];
            let _: () = msg_send![&*rec.webview, removeFromSuperview];
        }));
    }

    fn handle_native_nav_event(
        key: SubTabKey,
        webview: *mut AnyObject,
        loading: bool,
        finished: bool,
        committed: bool,
    ) {
        if webview.is_null() {
            return;
        }
        let Some(app) = APP_HANDLE.get() else {
            return;
        };
        if app.state::<BrowserState>().is_sleeping(key) {
            return;
        }
        let mut updated_url: Option<String> = None;
        let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let wk = &*webview;
            let url_obj: *mut NSURL = msg_send![wk, URL];
            let raw_url = if url_obj.is_null() {
                None
            } else {
                let abs: *mut NSString = msg_send![url_obj, absoluteString];
                nsstring_to_rust(abs)
            };
            let title_ptr: *mut NSString = msg_send![wk, title];
            let raw_title = nsstring_to_rust(title_ptr)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let can_go_back: bool = msg_send![wk, canGoBack];
            let can_go_forward: bool = msg_send![wk, canGoForward];

            let clean_url = raw_url.filter(|u| u != "about:blank");
            if committed {
                if let Some(ref url_str) = clean_url {
                    if url_str.starts_with("http://") || url_str.starts_with("https://") {
                        adblock::sync_page_flag_for_subtab(
                            app,
                            key,
                            adblock::is_effective_for_app(app, url_str),
                        );
                    }
                }
            }
            let host_zoom = clean_url
                .as_deref()
                .and_then(|u| {
                    app.try_state::<BrowserZoomState>()
                        .map(|zs| zs.zoom_for_url(app, u))
                })
                .unwrap_or_else(|| {
                    app.state::<BrowserState>()
                        .snapshot(key)
                        .map_or(1.0, |s| s.zoom)
                });
            let favicon = clean_url
                .as_deref()
                .and_then(|u| tauri::Url::parse(u).ok())
                .and_then(|u| policy::default_favicon_url(&u));

            if finished {
                let responds_zoom: bool = msg_send![wk, respondsToSelector: sel!(setPageZoom:)];
                if responds_zoom {
                    let _: () = msg_send![wk, setPageZoom: host_zoom];
                }
            }

            let inspector_open = if committed {
                inspector_visible(wk)
            } else {
                app.state::<BrowserState>()
                    .snapshot(key)
                    .is_some_and(|s| s.devtools_open)
            };
            let url_for_history = clean_url.clone();
            let snapshot = app.state::<BrowserState>().update_and_emit(app, key, |entry| {
                entry.snapshot.sleeping = false;
                if let Some(url) = clean_url {
                    entry.snapshot.url = url;
                }
                if let Some(t) = raw_title {
                    entry.snapshot.title = t;
                }
                if favicon.is_some() {
                    entry.snapshot.favicon = favicon;
                }
                entry.snapshot.loading = loading;
                entry.snapshot.can_go_back = can_go_back;
                entry.snapshot.can_go_forward = can_go_forward;
                entry.snapshot.devtools_open = inspector_open;
                entry.snapshot.zoom = host_zoom;
                if loading {
                    entry.snapshot.has_password_field = false;
                }
            });

            if finished {
                if let Some((sx, sy)) = app.state::<BrowserState>().take_saved_scroll(key) {
                    if sx > 0.0 || sy > 0.0 {
                        let script = format!(
                            "if((window.scrollX||0)===0&&(window.scrollY||0)===0)window.scrollTo({},{});",
                            sx.round() as i64,
                            sy.round() as i64
                        );
                        let ns_script = NSString::from_str(&script);
                        let nil_cb: *const AnyObject = std::ptr::null();
                        let _: () = msg_send![
                            wk,
                            evaluateJavaScript: &*ns_script,
                            completionHandler: nil_cb
                        ];
                    }
                }
                if let (Some(snap), Some(url)) = (snapshot, url_for_history) {
                    if snap.artifact_path.is_none() {
                        if let Some(history) = app.try_state::<omnibox::BrowserHistoryState>() {
                            omnibox::record_navigation(app, &history, &url, Some(&snap.title));
                        }
                    }
                    updated_url = Some(url);
                } else if let Some(snap) = app.state::<BrowserState>().snapshot(key) {
                    updated_url = Some(snap.url);
                }
            }
        }));

        if finished && updated_url.is_some() {
            let app_handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let has_pw = detect_password_field(&app_handle, key).await;
                app_handle
                    .state::<BrowserState>()
                    .update_and_emit(&app_handle, key, |entry| {
                        entry.snapshot.has_password_field = has_pw;
                    });
            });
        }
    }

    fn with_target_wk<F>(app: &AppHandle, key: SubTabKey, f: F) -> Result<(), String>
    where
        F: FnOnce(Option<&AnyObject>) + Send + 'static,
    {
        if !has_native_webview(key) {
            return Err(format!(
                "browser tab {} sub-tab {} has no active webview",
                key.0, key.1
            ));
        }
        let invoke = move || {
            let wk_ref: Option<Retained<AnyObject>> = NATIVE_WEBVIEWS
                .with(|m| m.borrow().get(&key).map(|rec| rec.webview.clone()));
            f(wk_ref.as_deref());
        };
        if MainThreadMarker::new().is_some() {
            invoke();
            Ok(())
        } else {
            app.run_on_main_thread(invoke).map_err(|e| e.to_string())
        }
    }

    unsafe fn inspector_visible(wk: &AnyObject) -> bool {
        objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let responds: bool = msg_send![wk, respondsToSelector: sel!(_inspector)];
            if !responds {
                return false;
            }
            let tool: *mut AnyObject = msg_send![wk, _inspector];
            if tool.is_null() {
                return false;
            }
            let can_vis: bool = msg_send![tool, respondsToSelector: sel!(isVisible)];
            if can_vis {
                msg_send![tool, isVisible]
            } else {
                false
            }
        }))
        .unwrap_or(false)
    }

    fn objc_error(prefix: &str, exception: Option<Retained<objc2::exception::Exception>>) -> String {
        let detail = exception.map_or_else(|| "unknown exception".to_owned(), |e| format!("{e:?}"));
        format!("{prefix}: {detail}")
    }

    unsafe fn nsstring_to_rust(ptr: *mut NSString) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let s = unsafe { &*ptr };
        Some(s.to_string())
    }

    unsafe fn dialog_title_for_frame(frame_ptr: *mut AnyObject) -> String {
        if frame_ptr.is_null() {
            return "Page message".to_string();
        }
        let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let req: *mut AnyObject = msg_send![frame_ptr, request];
            if req.is_null() {
                return None;
            }
            let url: *mut NSURL = msg_send![req, URL];
            if url.is_null() {
                return None;
            }
            let host: *mut NSString = msg_send![url, host];
            nsstring_to_rust(host).filter(|h| !h.is_empty())
        }));
        res.ok().flatten().unwrap_or_else(|| "Page message".to_string())
    }

    unsafe fn js_alert_panel(
        _webview: *mut AnyObject,
        message: *mut NSString,
        frame: *mut AnyObject,
        completion_handler: *mut AnyObject,
    ) {
        let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            if let Some(alert_cls) = AnyClass::get(c"NSAlert") {
                let alloc: Allocated<AnyObject> = msg_send![alert_cls, alloc];
                let alert: Retained<AnyObject> = msg_send![alloc, init];
                let title = dialog_title_for_frame(frame);
                let body = nsstring_to_rust(message).unwrap_or_default();
                let ns_title = NSString::from_str(&title);
                let ns_body = NSString::from_str(&body);
                let ns_ok = NSString::from_str("OK");
                let _: () = msg_send![&*alert, setMessageText: &*ns_title];
                let _: () = msg_send![&*alert, setInformativeText: &*ns_body];
                let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*ns_ok];
                let _resp: isize = msg_send![&*alert, runModal];
            }
        }));
        if !completion_handler.is_null() {
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let blk = &*completion_handler.cast::<Block<dyn Fn()>>();
                blk.call(());
            }));
        }
    }

    unsafe fn js_confirm_panel(
        _webview: *mut AnyObject,
        message: *mut NSString,
        frame: *mut AnyObject,
        completion_handler: *mut AnyObject,
    ) {
        let accepted = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let Some(alert_cls) = AnyClass::get(c"NSAlert") else {
                return false;
            };
            let alloc: Allocated<AnyObject> = msg_send![alert_cls, alloc];
            let alert: Retained<AnyObject> = msg_send![alloc, init];
            let title = dialog_title_for_frame(frame);
            let body = nsstring_to_rust(message).unwrap_or_default();
            let ns_title = NSString::from_str(&title);
            let ns_body = NSString::from_str(&body);
            let ns_ok = NSString::from_str("OK");
            let ns_cancel = NSString::from_str("Cancel");
            let _: () = msg_send![&*alert, setMessageText: &*ns_title];
            let _: () = msg_send![&*alert, setInformativeText: &*ns_body];
            let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*ns_ok];
            let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*ns_cancel];
            let resp: isize = msg_send![&*alert, runModal];
            resp == 1000
        }))
        .unwrap_or(false);

        if !completion_handler.is_null() {
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let blk = &*completion_handler.cast::<Block<dyn Fn(Bool)>>();
                blk.call((Bool::new(accepted),));
            }));
        }
    }

    unsafe fn js_prompt_panel(
        _webview: *mut AnyObject,
        prompt: *mut NSString,
        default_text: *mut NSString,
        frame: *mut AnyObject,
        completion_handler: *mut AnyObject,
    ) {
        let entered: Option<Retained<NSString>> =
            objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let alert_cls = AnyClass::get(c"NSAlert")?;
                let tf_cls = AnyClass::get(c"NSTextField")?;
                let alloc: Allocated<AnyObject> = msg_send![alert_cls, alloc];
                let alert: Retained<AnyObject> = msg_send![alloc, init];
                let title = dialog_title_for_frame(frame);
                let body = nsstring_to_rust(prompt).unwrap_or_default();
                let initial = nsstring_to_rust(default_text).unwrap_or_default();

                let ns_title = NSString::from_str(&title);
                let ns_body = NSString::from_str(&body);
                let ns_initial = NSString::from_str(&initial);
                let ns_ok = NSString::from_str("OK");
                let ns_cancel = NSString::from_str("Cancel");

                let _: () = msg_send![&*alert, setMessageText: &*ns_title];
                let _: () = msg_send![&*alert, setInformativeText: &*ns_body];
                let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*ns_ok];
                let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*ns_cancel];

                let tf_alloc: Allocated<AnyObject> = msg_send![tf_cls, alloc];
                let frame_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(280.0, 24.0));
                let field: Retained<AnyObject> = msg_send![tf_alloc, initWithFrame: frame_rect];
                let _: () = msg_send![&*field, setEditable: true];
                let _: () = msg_send![&*field, setSelectable: true];
                let _: () = msg_send![&*field, setBezeled: true];
                let _: () = msg_send![&*field, setStringValue: &*ns_initial];
                let _: () = msg_send![&*alert, setAccessoryView: &*field];

                let alert_win: *mut AnyObject = msg_send![&*alert, window];
                if !alert_win.is_null() {
                    let _: bool = msg_send![alert_win, makeFirstResponder: &*field];
                }

                let resp: isize = msg_send![&*alert, runModal];
                if resp == 1000 {
                    let value_ptr: *mut NSString = msg_send![&*field, stringValue];
                    NonNull::new(value_ptr).and_then(|p| Retained::retain(p.as_ptr()))
                } else {
                    None
                }
            }))
            .ok()
            .flatten();

        if !completion_handler.is_null() {
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let blk = &*completion_handler.cast::<Block<dyn Fn(*const NSString)>>();
                let arg = entered.as_ref().map_or(std::ptr::null(), Retained::as_ptr);
                blk.call((arg,));
            }));
        }
    }

    unsafe fn handle_create_webview(
        opener_wk: *mut AnyObject,
        configuration: *mut AnyObject,
        action: *mut AnyObject,
        window_features: *mut AnyObject,
    ) -> *mut AnyObject {
        if opener_wk.is_null() {
            return std::ptr::null_mut();
        }
        let opener_key = {
            registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(opener_wk as usize))
                .copied()
        };
        let Some(opener_key) = opener_key else {
            return std::ptr::null_mut();
        };

        let result: Option<Retained<AnyObject>> =
            objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let app = APP_HANDLE.get()?;
                let mut raw_url = String::new();
                let mut nav_type: isize = -1;
                if !action.is_null() {
                    nav_type = msg_send![action, navigationType];
                    let req: *mut AnyObject = msg_send![action, request];
                    if !req.is_null() {
                        let url_obj: *mut NSURL = msg_send![req, URL];
                        if !url_obj.is_null() {
                            let abs: *mut NSString = msg_send![url_obj, absoluteString];
                            if let Some(s) = nsstring_to_rust(abs) {
                                raw_url = s;
                            }
                        }
                    }
                }
                let has_features = if window_features.is_null() {
                    false
                } else {
                    let w: *mut AnyObject = msg_send![window_features, width];
                    let h: *mut AnyObject = msg_send![window_features, height];
                    let x: *mut AnyObject = msg_send![window_features, x];
                    let y: *mut AnyObject = msg_send![window_features, y];
                    !w.is_null() || !h.is_null() || !x.is_null() || !y.is_null()
                };

                let disposition =
                    policy::classify_new_window_request(&raw_url, nav_type, has_features);
                match disposition {
                    PopupOpenDisposition::Deny => return None,
                    PopupOpenDisposition::StandaloneSubTab(parsed) => {
                        let sub_tab_id = app.state::<BrowserState>().alloc_popup_sub_tab_id();
                        let title = parsed
                            .host_str()
                            .filter(|h| !h.is_empty())
                            .unwrap_or("New Tab")
                            .to_owned();
                        let _ = app.emit_to(
                            "main",
                            BROWSER_SUBTAB_OPENED_EVENT,
                            BrowserSubTabOpenedEvent {
                                tab_id: opener_key.0,
                                sub_tab_id,
                                opener_sub_tab_id: opener_key.1,
                                url: parsed.to_string(),
                                title,
                                native_attached: false,
                                snapshot: None,
                            },
                        );
                        return None;
                    }
                    PopupOpenDisposition::RelatedSubTab => {}
                }

                if configuration.is_null() {
                    return None;
                }
                let parent_view: *mut AnyObject = msg_send![opener_wk, superview];
                if parent_view.is_null() {
                    return None;
                }
                let wk_cls = browser_wk_class().or_else(|| AnyClass::get(c"WKWebView"))?;
                let sub_tab_id = app.state::<BrowserState>().alloc_popup_sub_tab_id();
                let popup_key = (opener_key.0, sub_tab_id);
                let initial_zoom = app
                    .try_state::<BrowserZoomState>()
                    .map_or(1.0, |zs| zs.zoom_for_url(app, &raw_url));
                let opener_hidden: bool = msg_send![opener_wk, isHidden];
                let popup_visible = !opener_hidden;
                let snapshot = app.state::<BrowserState>().upsert_popup_initial(
                    popup_key,
                    opener_key.1,
                    &raw_url,
                    initial_zoom,
                    popup_visible,
                );

                let opener_frame: NSRect = msg_send![opener_wk, frame];
                let alloc: Allocated<AnyObject> = msg_send![wk_cls, alloc];
                let popup_wk: Retained<AnyObject> = msg_send![
                    alloc,
                    initWithFrame: opener_frame,
                    configuration: configuration
                ];

                setup_browser_wk(app, popup_wk.clone(), popup_key, snapshot.zoom);

                if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
                    adblock::apply_to_subtab(
                        app,
                        popup_key,
                        &adblock_state,
                        Some(snapshot.url.as_str()),
                    );
                }

                let _: () = msg_send![parent_view, addSubview: &*popup_wk];
                if opener_hidden {
                    let _: () = msg_send![&*popup_wk, setHidden: true];
                } else {
                    let _: () = msg_send![opener_wk, setHidden: true];
                    app.state::<BrowserState>().mark_hidden(opener_key);
                    let _: () = msg_send![&*popup_wk, setHidden: false];
                    let win: *mut AnyObject = msg_send![&*popup_wk, window];
                    if !win.is_null() {
                        let _: bool = msg_send![win, makeFirstResponder: &*popup_wk];
                    }
                }

                super::super::emit_state(app, &snapshot);
                let _ = app.emit_to(
                    "main",
                    BROWSER_SUBTAB_OPENED_EVENT,
                    BrowserSubTabOpenedEvent {
                        tab_id: opener_key.0,
                        sub_tab_id,
                        opener_sub_tab_id: opener_key.1,
                        url: snapshot.url.clone(),
                        title: snapshot.title.clone(),
                        native_attached: true,
                        snapshot: Some(snapshot),
                    },
                );

                Some(popup_wk)
            }))
            .ok()
            .flatten();

        match result {
            Some(wk) => Retained::autorelease_return(wk),
            None => std::ptr::null_mut(),
        }
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[ivars = ()]
        struct TetraBrowserLoginMessageHandler;

        unsafe impl NSObjectProtocol for TetraBrowserLoginMessageHandler {}

        impl TetraBrowserLoginMessageHandler {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive_script_message(&self, _ucc: *mut AnyObject, message: *mut AnyObject) {
                if message.is_null() {
                    return;
                }
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let msg_wk: *mut AnyObject = msg_send![message, webView];
                    if msg_wk.is_null() {
                        return;
                    }
                    let key = {
                        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
                        guard.get(&(msg_wk as usize)).copied()
                    };
                    let Some(key) = key else {
                        return;
                    };
                    let body: *mut AnyObject = msg_send![message, body];
                    if body.is_null() {
                        return;
                    }
                    let is_str: bool = msg_send![body, isKindOfClass: NSString::class()];
                    if !is_str {
                        return;
                    }
                    let Some(json_str) = nsstring_to_rust(body.cast::<NSString>()) else {
                        return;
                    };
                    let Ok(parsed) = serde_json::from_str::<CapturedLoginPayload>(&json_str) else {
                        return;
                    };
                    let Some(app) = APP_HANDLE.get() else {
                        return;
                    };
                    crate::modules::browser::credentials::record_pending_login(
                        app,
                        key,
                        parsed.origin,
                        parsed.action_url,
                        parsed.username,
                        parsed.password,
                    );
                }));
            }
        }
    );

    impl TetraBrowserLoginMessageHandler {
        fn new() -> Retained<Self> {
            LOGIN_PROTOCOL_ONCE.call_once(|| unsafe {
                if let Some(proto) = AnyProtocol::get(c"WKScriptMessageHandler") {
                    let cls_ptr = Self::class() as *const AnyClass as *mut AnyClass;
                    let _ = ffi::class_addProtocol(cls_ptr, proto);
                }
            });
            let alloc = Self::alloc().set_ivars(());
            unsafe { msg_send![super(alloc), init] }
        }
    }

    unsafe fn attach_login_capture(wk: &AnyObject) {
        let wk_key = wk as *const AnyObject as usize;
        {
            let mut wks = login_wks().lock().unwrap_or_else(|e| e.into_inner());
            if !wks.insert(wk_key) {
                return;
            }
        }
        let Some(world_cls) = AnyClass::get(c"WKContentWorld") else {
            return;
        };
        let Some(script_cls) = AnyClass::get(c"WKUserScript") else {
            return;
        };
        let world_responds: bool =
            unsafe { msg_send![world_cls, respondsToSelector: sel!(defaultClientWorld)] };
        if !world_responds {
            return;
        }
        let world: *mut AnyObject = unsafe { msg_send![world_cls, defaultClientWorld] };
        let Some(world_ref) = NonNull::new(world).and_then(|p| unsafe { Retained::retain(p.as_ptr()) })
        else {
            return;
        };

        let config: *mut AnyObject = unsafe { msg_send![wk, configuration] };
        let Some(config_ref) =
            NonNull::new(config).and_then(|p| unsafe { Retained::retain(p.as_ptr()) })
        else {
            return;
        };
        let ucc: *mut AnyObject = unsafe { msg_send![&*config_ref, userContentController] };
        let Some(ucc_ref) = NonNull::new(ucc).and_then(|p| unsafe { Retained::retain(p.as_ptr()) })
        else {
            return;
        };

        let ucc_key = Retained::as_ptr(&ucc_ref) as usize;
        let is_first_for_ucc = {
            let mut counts = ucc_refcounts().lock().unwrap_or_else(|e| e.into_inner());
            let entry = counts.entry(ucc_key).or_insert(0);
            *entry += 1;
            *entry == 1
        };
        if !is_first_for_ucc {
            return;
        }

        let ns_name = NSString::from_str(LOGIN_HANDLER_NAME);
        let responds_add: bool = unsafe {
            msg_send![
                &*ucc_ref,
                respondsToSelector: sel!(addScriptMessageHandler:contentWorld:name:)
            ]
        };
        let responds_init: bool = unsafe {
            msg_send![
                script_cls,
                instancesRespondToSelector: sel!(initWithSource:injectionTime:forMainFrameOnly:inContentWorld:)
            ]
        };
        if !responds_add || !responds_init {
            return;
        }

        let handler = TetraBrowserLoginMessageHandler::new();
        let _: () = unsafe {
            msg_send![
                &*ucc_ref,
                addScriptMessageHandler: &*handler,
                contentWorld: &*world_ref,
                name: &*ns_name
            ]
        };

        let ns_src = NSString::from_str(LOGIN_CAPTURE_SCRIPT);
        let alloc: Allocated<AnyObject> = unsafe { msg_send![script_cls, alloc] };
        // injectionTime: 1 = WKUserScriptInjectionTimeAtDocumentEnd
        let script: Retained<AnyObject> = unsafe {
            msg_send![
                alloc,
                initWithSource: &*ns_src,
                injectionTime: 1_isize,
                forMainFrameOnly: false,
                inContentWorld: &*world_ref
            ]
        };
        let _: () = unsafe { msg_send![&*ucc_ref, addUserScript: &*script] };
    }

    unsafe fn detach_login_capture(wk: &AnyObject) {
        let wk_key = wk as *const AnyObject as usize;
        let was_attached = login_wks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&wk_key);
        if !was_attached {
            return;
        }
        let config: *mut AnyObject = unsafe { msg_send![wk, configuration] };
        let Some(cfg_ref) =
            NonNull::new(config).and_then(|p| unsafe { Retained::retain(p.as_ptr()) })
        else {
            return;
        };
        let ucc: *mut AnyObject = unsafe { msg_send![&*cfg_ref, userContentController] };
        let Some(ucc_ref) = NonNull::new(ucc).and_then(|p| unsafe { Retained::retain(p.as_ptr()) })
        else {
            return;
        };
        let ucc_key = Retained::as_ptr(&ucc_ref) as usize;
        let should_remove = {
            let mut counts = ucc_refcounts().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(count) = counts.get_mut(&ucc_key) {
                if *count <= 1 {
                    counts.remove(&ucc_key);
                    true
                } else {
                    *count -= 1;
                    false
                }
            } else {
                false
            }
        };
        if !should_remove {
            return;
        }
        adblock_script_uccs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ucc_key);
        let ns_name = NSString::from_str(LOGIN_HANDLER_NAME);
        let responds_world: bool = unsafe {
            msg_send![
                &*ucc_ref,
                respondsToSelector: sel!(removeScriptMessageHandlerForName:contentWorld:)
            ]
        };
        if responds_world {
            if let Some(world_cls) = AnyClass::get(c"WKContentWorld") {
                let world: *mut AnyObject = unsafe { msg_send![world_cls, defaultClientWorld] };
                if !world.is_null() {
                    let _: () = unsafe {
                        msg_send![
                            &*ucc_ref,
                            removeScriptMessageHandlerForName: &*ns_name,
                            contentWorld: world
                        ]
                    };
                    return;
                }
            }
        }
        let _: () = unsafe { msg_send![&*ucc_ref, removeScriptMessageHandlerForName: &*ns_name] };
    }

    fn active_browser_key(mtm: MainThreadMarker) -> Option<SubTabKey> {
        let app = NSApplication::sharedApplication(mtm);
        let key_win = app.keyWindow()?;
        let responder = key_win.firstResponder()?;
        let mut cur: *mut AnyObject = Retained::as_ptr(&responder) as *mut AnyObject;
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        while !cur.is_null() {
            if let Some(&key) = guard.get(&(cur as usize)) {
                return Some(key);
            }
            unsafe {
                let responds: bool = msg_send![cur, respondsToSelector: sel!(superview)];
                if !responds {
                    break;
                }
                cur = msg_send![cur, superview];
            }
        }
        None
    }

    unsafe fn install_keyboard_monitor() {
        KEY_MONITOR_ONCE.call_once(|| unsafe {
            let Some(event_cls) = AnyClass::get(c"NSEvent") else {
                return;
            };
            let block = RcBlock::new(|event: NonNull<AnyObject>| -> *mut AnyObject {
                let ev_ptr = event.as_ptr();
                let handled = objc2::exception::catch(AssertUnwindSafe(|| {
                    let flags: usize = msg_send![ev_ptr, modifierFlags];
                    let has_cmd = (flags & (1_usize << 20)) != 0;
                    if !has_cmd {
                        return false;
                    }
                    let Some(mtm) = MainThreadMarker::new() else {
                        return false;
                    };
                    let Some((tab_id, sub_tab_id)) = active_browser_key(mtm) else {
                        return false;
                    };
                    let has_shift = (flags & (1_usize << 17)) != 0;
                    let has_ctrl = (flags & (1_usize << 18)) != 0;
                    let has_opt = (flags & (1_usize << 19)) != 0;
                    let chars: *mut NSString = msg_send![ev_ptr, charactersIgnoringModifiers];
                    let Some(key_chars) = nsstring_to_rust(chars) else {
                        return false;
                    };
                    let Some(action) =
                        map_browser_shortcut(&key_chars, has_cmd, has_shift, has_ctrl, has_opt)
                    else {
                        return false;
                    };
                    let Some(app) = APP_HANDLE.get() else {
                        return false;
                    };
                    if matches!(action, "focusAddress" | "find" | "newSubTab") {
                        if let Some(main_wv) = app.get_webview("main") {
                            let _ = main_wv.set_focus();
                        }
                    }
                    let _ = app.emit_to(
                        "main",
                        BROWSER_SHORTCUT_EVENT,
                        BrowserShortcutEvent {
                            tab_id,
                            sub_tab_id,
                            action,
                        },
                    );
                    true
                }))
                .unwrap_or(false);

                if handled {
                    std::ptr::null_mut()
                } else {
                    ev_ptr
                }
            });

            // NSEventMaskKeyDown = 1 << 10
            let monitor: *mut AnyObject = msg_send![
                event_cls,
                addLocalMonitorForEventsMatchingMask: (1_u64 << 10),
                handler: &*block
            ];
            if !monitor.is_null() {
                if let Some(retained) =
                    NonNull::new(monitor).and_then(|p| Retained::retain(p.as_ptr()))
                {
                    std::mem::forget(retained);
                }
                std::mem::forget(block);
            }
        });
    }

    extern "C" fn memory_pressure_callback(ctx: *mut c_void) {
        if ctx.is_null() {
            return;
        }
        let flags = unsafe { dispatch_source_get_data(ctx) };
        let level = if (flags & DISPATCH_MEMORYPRESSURE_CRITICAL) != 0 {
            Some(MemoryPressureLevel::Critical)
        } else if (flags & DISPATCH_MEMORYPRESSURE_WARN) != 0 {
            Some(MemoryPressureLevel::Warn)
        } else {
            None
        };
        if let (Some(level), Some(handler)) = (level, MEMORY_PRESSURE_HANDLER.get()) {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| handler(level)));
        }
    }

    pub fn install_memory_pressure_monitor(
        handler: impl Fn(MemoryPressureLevel) + Send + Sync + 'static,
    ) {
        let _ = MEMORY_PRESSURE_HANDLER.set(Box::new(handler));
        MEMORY_PRESSURE_ONCE.call_once(|| unsafe {
            let queue = dispatch_get_global_queue(0, 0);
            let source = dispatch_source_create(
                std::ptr::addr_of!(_dispatch_source_type_memorypressure),
                0,
                DISPATCH_MEMORYPRESSURE_WARN | DISPATCH_MEMORYPRESSURE_CRITICAL,
                queue,
            );
            if !source.is_null() {
                dispatch_set_context(source, source);
                dispatch_source_set_event_handler_f(source, memory_pressure_callback);
                dispatch_resume(source);
            }
        });
    }

    unsafe fn load_target_on_wk(wk: &AnyObject, target: &ValidatedTarget) -> Result<(), String> {
        objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            match target {
                ValidatedTarget::Web(url) => {
                    let ns_str = NSString::from_str(url.as_str());
                    let ns_url: *mut AnyObject = msg_send![NSURL::class(), URLWithString: &*ns_str];
                    if !ns_url.is_null() {
                        if let Some(req_cls) = AnyClass::get(c"NSURLRequest") {
                            let req: *mut AnyObject = msg_send![req_cls, requestWithURL: ns_url];
                            if !req.is_null() {
                                let _nav: Option<Retained<AnyObject>> =
                                    msg_send![wk, loadRequest: req];
                            }
                        }
                    }
                }
                ValidatedTarget::Artifact {
                    file_path,
                    read_root,
                    ..
                } => {
                    let file = NSString::from_str(&file_path.to_string_lossy());
                    let root = NSString::from_str(&read_root.to_string_lossy());
                    let file_url = NSURL::fileURLWithPath_isDirectory(&file, false);
                    let root_url = NSURL::fileURLWithPath_isDirectory(&root, true);
                    let _nav: Option<Retained<AnyObject>> = msg_send![
                        wk,
                        loadFileURL: &*file_url,
                        allowingReadAccessToURL: &*root_url
                    ];
                }
            }
        }))
        .map_err(|e| objc_error("loadTarget", e))
    }

    pub async fn create_native_webview(
        app: &AppHandle,
        key: SubTabKey,
        target: &ValidatedTarget,
        initial_zoom: f64,
        bounds: BrowserBounds,
        visible: bool,
        restore_saved_state: bool,
    ) -> Result<(), String> {
        let app_clone = app.clone();
        let target_owned = target.clone();
        let show = visible && bounds.is_non_empty();
        let clamped_zoom = clamp_zoom(initial_zoom);
        let (tx, rx) = oneshot::channel();

        app.run_on_main_thread(move || {
            let outcome = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let main_window = app_clone
                    .get_window("main")
                    .ok_or_else(|| "main window is unavailable".to_owned())?;
                let ns_win_ptr = main_window
                    .ns_window()
                    .map_err(|e| format!("main ns_window unavailable: {e}"))?
                    as *mut AnyObject;
                if ns_win_ptr.is_null() {
                    return Err("main ns_window pointer is null".to_owned());
                }
                let parent_view: *mut AnyObject = msg_send![ns_win_ptr, contentView];
                if parent_view.is_null() {
                    return Err("main window contentView is null".to_owned());
                }

                let cfg_cls = AnyClass::get(c"WKWebViewConfiguration")
                    .ok_or_else(|| "WKWebViewConfiguration unavailable".to_owned())?;
                let cfg_alloc: Allocated<AnyObject> = msg_send![cfg_cls, alloc];
                let config: Retained<AnyObject> = msg_send![cfg_alloc, init];

                if let Some(ds_cls) = AnyClass::get(c"WKWebsiteDataStore") {
                    let supports_id: bool =
                        msg_send![ds_cls, respondsToSelector: sel!(dataStoreForIdentifier:)];
                    let ds_ptr: *mut AnyObject = if supports_id {
                        let uuid = NSUUID::from_bytes(policy::browser_data_store_id(
                            &app_clone.config().identifier,
                        ));
                        msg_send![ds_cls, dataStoreForIdentifier: &*uuid]
                    } else {
                        msg_send![ds_cls, defaultDataStore]
                    };
                    if !ds_ptr.is_null() {
                        let _: () = msg_send![&*config, setWebsiteDataStore: ds_ptr];
                    }
                }

                // Block audible autoplay by default (matching Safari); allow muted autoplay.
                let responds_media: bool = msg_send![
                    &*config,
                    respondsToSelector: sel!(setMediaTypesRequiringUserActionForPlayback:)
                ];
                if responds_media {
                    // WKAudiovisualMediaTypeAudio = 1 << 0
                    let _: () = msg_send![
                        &*config,
                        setMediaTypesRequiringUserActionForPlayback: 1_usize
                    ];
                }

                let prefs: *mut AnyObject = msg_send![&*config, preferences];
                if !prefs.is_null() {
                    // WKInactiveSchedulingPolicy::Suspend = 0
                    let responds_sched: bool =
                        msg_send![prefs, respondsToSelector: sel!(setInactiveSchedulingPolicy:)];
                    if responds_sched {
                        let _: () = msg_send![prefs, setInactiveSchedulingPolicy: 0_isize];
                    }
                    let yes_num = NSNumber::numberWithBool(true);
                    let _: () = msg_send![
                        prefs,
                        setValue: &*yes_num,
                        forKey: &*NSString::from_str("tabFocusesLinks")
                    ];
                    let _: () = msg_send![
                        prefs,
                        setValue: &*yes_num,
                        forKey: &*NSString::from_str("developerExtrasEnabled")
                    ];
                }

                if adblock::is_enabled_for_app(&app_clone) {
                    let ucc: *mut AnyObject = msg_send![&*config, userContentController];
                    if !ucc.is_null() {
                        if let Some(script_cls) = AnyClass::get(c"WKUserScript") {
                            let ns_src = NSString::from_str(adblock::YOUTUBE_ADBLOCK_SCRIPT);
                            let alloc: Allocated<AnyObject> = msg_send![script_cls, alloc];
                            // injectionTime: 0 = WKUserScriptInjectionTimeAtDocumentStart
                            let script: Retained<AnyObject> = msg_send![
                                alloc,
                                initWithSource: &*ns_src,
                                injectionTime: 0_isize,
                                forMainFrameOnly: true
                            ];
                            let _: () = msg_send![ucc, addUserScript: &*script];
                            adblock_script_uccs()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(ucc as usize);
                            if let Some(ab) = app_clone.try_state::<adblock::BrowserAdblockState>() {
                                ab.mark_yt_script_attached(key);
                            }
                        }
                    }
                }

                let wk_cls = browser_wk_class()
                    .or_else(|| AnyClass::get(c"WKWebView"))
                    .ok_or_else(|| "WKWebView unavailable".to_owned())?;
                let frame = rect_for_bounds(parent_view, bounds);
                let wk_alloc: Allocated<AnyObject> = msg_send![wk_cls, alloc];
                let wk: Retained<AnyObject> = msg_send![
                    wk_alloc,
                    initWithFrame: frame,
                    configuration: &*config
                ];

                setup_browser_wk(&app_clone, wk.clone(), key, clamped_zoom);

                if let Some(adblock_state) = app_clone.try_state::<adblock::BrowserAdblockState>() {
                    let target_url = match &target_owned {
                        ValidatedTarget::Web(u) => Some(u.as_str()),
                        ValidatedTarget::Artifact { .. } => None,
                    };
                    adblock::apply_to_subtab(&app_clone, key, &adblock_state, target_url);
                }

                let _: () = msg_send![parent_view, addSubview: &*wk];
                let _: () = msg_send![&*wk, setHidden: !show];
                NATIVE_WEBVIEWS.with(|m| {
                    if let Some(rec) = m.borrow().get(&key) {
                        sync_media_suspension(&rec.webview, show, &rec.media_suspended);
                    }
                });

                let saved = SLEEPING_STATES.with(|m| m.borrow_mut().remove(&key));
                let mut restored = false;
                if restore_saved_state && matches!(target_owned, ValidatedTarget::Web(_)) {
                    if let Some(state_obj) = saved {
                        let supports_restore: bool =
                            msg_send![&*wk, respondsToSelector: sel!(setInteractionState:)];
                        if supports_restore {
                            let _: () = msg_send![&*wk, setInteractionState: &*state_obj];
                            let url_after: *mut NSURL = msg_send![&*wk, URL];
                            restored = !url_after.is_null();
                        }
                    }
                }
                if !restored {
                    load_target_on_wk(&wk, &target_owned)?;
                }
                Ok(())
            }))
            .unwrap_or_else(|exc| Err(objc_error("create_native_webview", exc)));
            let _ = tx.send(outcome);
        })
        .map_err(|e| e.to_string())?;

        rx.await
            .map_err(|_| "main thread dropped native webview creation".to_owned())?
    }

    pub fn close_native_webview(app: &AppHandle, key: SubTabKey) {
        let had_live = native_keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        if !had_live {
            return;
        }
        let cleanup = move || unsafe {
            if let Some(rec) = NATIVE_WEBVIEWS.with(|m| m.borrow_mut().remove(&key)) {
                dispose_native_record(rec);
            }
        };
        if MainThreadMarker::new().is_some() {
            cleanup();
        } else {
            let _ = app.run_on_main_thread(cleanup);
        }
    }

    pub fn discard_sleeping_state(app: &AppHandle, key: SubTabKey) {
        let cleanup = move || {
            SLEEPING_STATES.with(|m| {
                m.borrow_mut().remove(&key);
            });
        };
        if MainThreadMarker::new().is_some() {
            cleanup();
        } else {
            let _ = app.run_on_main_thread(cleanup);
        }
    }

    pub async fn sleep_native_webview(app: &AppHandle, key: SubTabKey) -> bool {
        let app_clone = app.clone();
        let (tx, rx) = oneshot::channel();
        let sleep_fn = move || unsafe {
            let mut slept = false;
            let _ = objc2::exception::catch(AssertUnwindSafe(|| {
                if !app_clone.state::<BrowserState>().is_visible(key) {
                    if let Some(rec) = NATIVE_WEBVIEWS.with(|m| m.borrow_mut().remove(&key)) {
                        native_keys()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&key);
                        let supports_state: bool =
                            msg_send![&*rec.webview, respondsToSelector: sel!(interactionState)];
                        if supports_state {
                            let state_ptr: *mut AnyObject =
                                msg_send![&*rec.webview, interactionState];
                            if let Some(state_ref) = NonNull::new(state_ptr)
                                .and_then(|p| Retained::retain(p.as_ptr()))
                            {
                                SLEEPING_STATES.with(|m| {
                                    m.borrow_mut().insert(key, state_ref);
                                });
                            }
                        }
                        dispose_native_record(rec);
                        slept = true;
                    }
                }
            }));
            let _ = tx.send(slept);
        };
        if MainThreadMarker::new().is_some() {
            sleep_fn();
        } else if app.run_on_main_thread(sleep_fn).is_err() {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    pub async fn probe_live_media_flags(app: &AppHandle, key: SubTabKey) -> LiveMediaFlags {
        let (tx, rx) = oneshot::channel::<LiveMediaFlags>();
        if with_target_wk(app, key, move |wk_opt| {
            let tx_cell = RefCell::new(Some(tx));
            let Some(wk) = wk_opt else {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(LiveMediaFlags::default());
                }
                return;
            };
            let capture_active = unsafe { is_camera_or_mic_active(wk) };
            if capture_active {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(LiveMediaFlags {
                        camera_or_mic_active: true,
                        media_playing: false,
                    });
                }
                return;
            }
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let responds: bool = msg_send![
                    wk,
                    respondsToSelector: sel!(requestMediaPlaybackStateWithCompletionHandler:)
                ];
                if !responds {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(LiveMediaFlags::default());
                    }
                    return;
                }
                let cb_tx = Rc::new(tx_cell);
                let block = RcBlock::new(move |state: isize| {
                    // WKMediaPlaybackState::Playing = 1
                    let playing = state == 1;
                    if let Some(tx) = cb_tx.borrow_mut().take() {
                        let _ = tx.send(LiveMediaFlags {
                            camera_or_mic_active: false,
                            media_playing: playing,
                        });
                    }
                });
                let _: () = msg_send![
                    wk,
                    requestMediaPlaybackStateWithCompletionHandler: &*block
                ];
            }));
        })
        .is_err()
        {
            return LiveMediaFlags::default();
        }
        tokio::time::timeout(Duration::from_millis(200), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    }

    pub async fn read_scroll_position(app: &AppHandle, key: SubTabKey) -> Option<(f64, f64)> {
        let (tx, rx) = oneshot::channel::<Option<(f64, f64)>>();
        if with_target_wk(app, key, move |wk_opt| {
            let tx_cell = RefCell::new(Some(tx));
            let Some(wk) = wk_opt else {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(None);
                }
                return;
            };
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_script = NSString::from_str(
                    "(function(){var x=Math.round(window.scrollX||0),y=Math.round(window.scrollY||0);return x+','+y;})();",
                );
                let cb_tx = Rc::new(tx_cell);
                let block = RcBlock::new(move |val: *mut AnyObject, _err: *mut AnyObject| {
                    let coords = if val.is_null() {
                        None
                    } else {
                        objc2::exception::catch(AssertUnwindSafe(|| {
                            let is_str: bool = msg_send![val, isKindOfClass: NSString::class()];
                            if !is_str {
                                return None;
                            }
                            let raw = nsstring_to_rust(val.cast::<NSString>())?;
                            let (xs, ys) = raw.split_once(',')?;
                            let x = xs.trim().parse::<f64>().ok()?;
                            let y = ys.trim().parse::<f64>().ok()?;
                            Some((x, y))
                        }))
                        .ok()
                        .flatten()
                    };
                    if let Some(tx) = cb_tx.borrow_mut().take() {
                        let _ = tx.send(coords);
                    }
                });
                let _: () = msg_send![
                    wk,
                    evaluateJavaScript: &*ns_script,
                    completionHandler: &*block
                ];
            }));
        })
        .is_err()
        {
            return None;
        }
        tokio::time::timeout(Duration::from_millis(150), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    }

    pub fn set_native_bounds(
        app: &AppHandle,
        key: SubTabKey,
        bounds: BrowserBounds,
        visible: bool,
        suspend_media: bool,
    ) -> Result<(), String> {
        let show = visible && bounds.is_non_empty();
        if !has_native_webview(key) {
            return Err(format!(
                "browser tab {} sub-tab {} has no active webview",
                key.0, key.1
            ));
        }
        let invoke = move || unsafe {
            NATIVE_WEBVIEWS.with(|m| {
                let borrow = m.borrow();
                let Some(rec) = borrow.get(&key) else {
                    return;
                };
                let _ = objc2::exception::catch(AssertUnwindSafe(|| {
                    let wk = &*rec.webview;
                    let parent_view: *mut AnyObject = msg_send![wk, superview];
                    if !parent_view.is_null() {
                        let rect = rect_for_bounds(parent_view, bounds);
                        let rect_key = (
                            rect.origin.x.round() as i32,
                            rect.origin.y.round() as i32,
                            rect.size.width.round() as i32,
                            rect.size.height.round() as i32,
                        );
                        if rec.last_rect.replace(Some(rect_key)) != Some(rect_key) {
                            let _: () = msg_send![wk, setFrame: rect];
                        }
                    }
                    let hidden = !show;
                    if rec.last_hidden.replace(Some(hidden)) != Some(hidden) {
                        let _: () = msg_send![wk, setHidden: hidden];
                    }
                    if show || suspend_media {
                        sync_media_suspension(wk, show, &rec.media_suspended);
                    }
                }));
            });
        };
        if MainThreadMarker::new().is_some() {
            invoke();
            Ok(())
        } else {
            app.run_on_main_thread(invoke).map_err(|e| e.to_string())
        }
    }

    pub async fn navigate_native(
        app: &AppHandle,
        key: SubTabKey,
        target: &ValidatedTarget,
        initial_zoom: f64,
        bounds: BrowserBounds,
        visible: bool,
    ) -> Result<(), String> {
        let clamped_zoom = clamp_zoom(initial_zoom);
        let target_owned = target.clone();
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("native webview was closed".to_owned()));
                return;
            };
            let res = unsafe { load_target_on_wk(wk, &target_owned) }.and_then(|()| {
                objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let responds_zoom: bool = msg_send![wk, respondsToSelector: sel!(setPageZoom:)];
                    if responds_zoom {
                        let _: () = msg_send![wk, setPageZoom: clamped_zoom];
                    }
                }))
                .map_err(|e| objc_error("setPageZoom", e))
            });
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "native webview disposed during navigation".to_owned())??;
        set_native_bounds(app, key, bounds, visible, true)
    }

    pub async fn set_page_zoom(
        app: &AppHandle,
        key: SubTabKey,
        zoom: f64,
    ) -> Result<f64, String> {
        let clamped = clamp_zoom(zoom);
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let responds: bool = msg_send![wk, respondsToSelector: sel!(setPageZoom:)];
                if responds {
                    let _: () = msg_send![wk, setPageZoom: clamped];
                }
                clamped
            }))
            .map_err(|e| objc_error("setPageZoom", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during setPageZoom".to_owned())?
    }

    async fn capture_wk_snapshot_bytes(
        app: &AppHandle,
        key: SubTabKey,
        format: ScreenshotFormat,
        max_width: Option<f64>,
        jpeg_quality: Option<f64>,
        after_screen_updates: bool,
        timeout_ms: u64,
    ) -> Result<Option<Vec<u8>>, String> {
        let (tx, rx) = oneshot::channel::<Option<Vec<u8>>>();
        let tx_cell = RefCell::new(Some(tx));
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(None);
                }
                return;
            };
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let responds: bool = msg_send![
                    wk,
                    respondsToSelector: sel!(takeSnapshotWithConfiguration:completionHandler:)
                ];
                if !responds {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(None);
                    }
                    return;
                }
                let cb_tx = Rc::new(tx_cell);
                let block = RcBlock::new(move |image: *mut AnyObject, _err: *mut AnyObject| {
                    let encoded = if image.is_null() {
                        None
                    } else {
                        objc2::exception::catch(AssertUnwindSafe(|| {
                            let tiff: *mut AnyObject = msg_send![image, TIFFRepresentation];
                            if tiff.is_null() {
                                return None;
                            }
                            let rep_cls = AnyClass::get(c"NSBitmapImageRep")?;
                            let rep: *mut AnyObject = msg_send![rep_cls, imageRepWithData: tiff];
                            if rep.is_null() {
                                return None;
                            }
                            let (file_type, props): (
                                usize,
                                Retained<NSDictionary<NSString, AnyObject>>,
                            ) = match format {
                                // NSBitmapImageFileType::PNG = 4
                                ScreenshotFormat::Png => {
                                    (4_usize, NSDictionary::from_slices::<NSString>(&[], &[]))
                                }
                                // NSBitmapImageFileType::JPEG = 3
                                ScreenshotFormat::Jpeg => {
                                    let props = if let Some(quality) = jpeg_quality {
                                        let k = NSString::from_str("NSImageCompressionFactor");
                                        let v = NSNumber::numberWithDouble(quality);
                                        let v_obj: &AnyObject =
                                            &*(Retained::as_ptr(&v).cast::<AnyObject>());
                                        NSDictionary::from_slices(&[&*k], &[v_obj])
                                    } else {
                                        NSDictionary::from_slices::<NSString>(&[], &[])
                                    };
                                    (3_usize, props)
                                }
                            };
                            let rep_data: *mut AnyObject = msg_send![
                                rep,
                                representationUsingType: file_type,
                                properties: &*props
                            ];
                            if rep_data.is_null() {
                                return None;
                            }
                            let bytes: *const u8 = msg_send![rep_data, bytes];
                            let len: usize = msg_send![rep_data, length];
                            if bytes.is_null() || len == 0 {
                                return None;
                            }
                            Some(slice::from_raw_parts(bytes, len).to_vec())
                        }))
                        .ok()
                        .flatten()
                    };
                    if let Some(tx) = cb_tx.borrow_mut().take() {
                        let _ = tx.send(encoded);
                    }
                });
                let cfg_ref = (max_width.is_some() || after_screen_updates)
                    .then(|| {
                        AnyClass::get(c"WKSnapshotConfiguration").map(|cls| {
                            let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
                            let cfg: Retained<AnyObject> = msg_send![alloc, init];
                            if let Some(width_px) = max_width {
                                let num = NSNumber::numberWithDouble(width_px);
                                let has_w: bool =
                                    msg_send![&*cfg, respondsToSelector: sel!(setSnapshotWidth:)];
                                if has_w {
                                    let _: () = msg_send![&*cfg, setSnapshotWidth: &*num];
                                }
                            }
                            let has_after: bool =
                                msg_send![&*cfg, respondsToSelector: sel!(setAfterScreenUpdates:)];
                            if has_after {
                                let _: () =
                                    msg_send![&*cfg, setAfterScreenUpdates: after_screen_updates];
                            }
                            cfg
                        })
                    })
                    .flatten();
                let cfg_ptr: *const AnyObject = cfg_ref
                    .as_deref()
                    .map_or(std::ptr::null(), |c| c as *const AnyObject);
                let _: () = msg_send![
                    wk,
                    takeSnapshotWithConfiguration: cfg_ptr,
                    completionHandler: &*block
                ];
            }));
        })?;

        Ok(tokio::time::timeout(Duration::from_millis(timeout_ms), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten())
    }

    pub async fn capture_snapshot_data_url(
        app: &AppHandle,
        key: SubTabKey,
    ) -> Result<Option<String>, String> {
        let bytes = capture_wk_snapshot_bytes(
            app,
            key,
            ScreenshotFormat::Jpeg,
            Some(960.0),
            Some(0.55),
            false,
            80,
        )
        .await?;
        Ok(bytes.map(|raw| {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
            format!("data:image/jpeg;base64,{b64}")
        }))
    }

    pub async fn capture_compact_sleep_thumbnail(
        app: &AppHandle,
        key: SubTabKey,
    ) -> Option<String> {
        capture_wk_snapshot_bytes(
            app,
            key,
            ScreenshotFormat::Jpeg,
            Some(640.0),
            Some(0.5),
            false,
            150,
        )
        .await
        .ok()
        .flatten()
        .map(|raw| {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
            format!("data:image/jpeg;base64,{b64}")
        })
    }

    pub async fn capture_screenshot_bytes(
        app: &AppHandle,
        key: SubTabKey,
        format: ScreenshotFormat,
        max_width: Option<f64>,
        timeout_ms: u64,
    ) -> Result<Vec<u8>, String> {
        let jpeg_quality = (format == ScreenshotFormat::Jpeg).then_some(0.85);
        capture_wk_snapshot_bytes(
            app,
            key,
            format,
            max_width,
            jpeg_quality,
            true,
            timeout_ms.clamp(500, 30_000),
        )
        .await?
        .ok_or_else(|| "failed to capture browser screenshot".to_owned())
    }

    async fn eval_js_i64(app: &AppHandle, key: SubTabKey, script: String) -> Option<i64> {
        let (tx, rx) = oneshot::channel::<Option<i64>>();
        if with_target_wk(app, key, move |wk_opt| {
            let tx_cell = RefCell::new(Some(tx));
            let Some(wk) = wk_opt else {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(None);
                }
                return;
            };
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_script = NSString::from_str(&script);
                let cb_tx = Rc::new(tx_cell);
                let block = RcBlock::new(move |val: *mut AnyObject, _err: *mut AnyObject| {
                    let parsed = if val.is_null() {
                        None
                    } else {
                        objc2::exception::catch(AssertUnwindSafe(|| {
                            let responds: bool =
                                msg_send![val, respondsToSelector: sel!(integerValue)];
                            if responds {
                                let num: isize = msg_send![val, integerValue];
                                Some(num as i64)
                            } else {
                                None
                            }
                        }))
                        .ok()
                        .flatten()
                    };
                    if let Some(tx) = cb_tx.borrow_mut().take() {
                        let _ = tx.send(parsed);
                    }
                });
                let _: () = msg_send![
                    wk,
                    evaluateJavaScript: &*ns_script,
                    completionHandler: &*block
                ];
            }));
        })
        .is_err()
        {
            return None;
        }
        tokio::time::timeout(Duration::from_millis(200), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    }

    pub async fn eval_js(app: &AppHandle, key: SubTabKey, script: &str) -> Result<(), String> {
        let owned = script.to_owned();
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_script = NSString::from_str(&owned);
                let nil_handler: *const AnyObject = std::ptr::null();
                let _: () = msg_send![
                    wk,
                    evaluateJavaScript: &*ns_script,
                    completionHandler: nil_handler
                ];
            }))
            .map_err(|e| objc_error("evaluateJavaScript", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during evaluateJavaScript".to_owned())?
    }

    pub async fn eval_js_string(
        app: &AppHandle,
        key: SubTabKey,
        script: &str,
        timeout_ms: u64,
    ) -> Result<String, String> {
        let owned = script.to_owned();
        let (tx, rx) = oneshot::channel::<Result<String, String>>();
        with_target_wk(app, key, move |wk_opt| {
            let cb_tx = Rc::new(RefCell::new(Some(tx)));
            let Some(wk) = wk_opt else {
                if let Some(tx) = cb_tx.borrow_mut().take() {
                    let _ = tx.send(Err("webview was closed".to_owned()));
                }
                return;
            };
            let cb_tx_err = Rc::clone(&cb_tx);
            let invoke_res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_script = NSString::from_str(&owned);
                let block = RcBlock::new(move |val: *mut AnyObject, err: *mut AnyObject| {
                    let outcome = if !err.is_null() {
                        let msg = objc2::exception::catch(AssertUnwindSafe(|| {
                            let desc: *mut NSString = msg_send![err, localizedDescription];
                            nsstring_to_rust(desc)
                        }))
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "JavaScript evaluation failed".to_owned());
                        Err(msg)
                    } else if val.is_null() {
                        Ok(String::new())
                    } else {
                        let text = objc2::exception::catch(AssertUnwindSafe(|| {
                            let is_str: bool = msg_send![val, respondsToSelector: sel!(UTF8String)];
                            if is_str {
                                return nsstring_to_rust(val.cast::<NSString>());
                            }
                            let has_sv: bool =
                                msg_send![val, respondsToSelector: sel!(stringValue)];
                            if has_sv {
                                let sv: *mut NSString = msg_send![val, stringValue];
                                return nsstring_to_rust(sv);
                            }
                            let desc: *mut NSString = msg_send![val, description];
                            nsstring_to_rust(desc)
                        }))
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        Ok(text)
                    };
                    if let Some(tx) = cb_tx.borrow_mut().take() {
                        let _ = tx.send(outcome);
                    }
                });
                let _: () = msg_send![
                    wk,
                    evaluateJavaScript: &*ns_script,
                    completionHandler: &*block
                ];
            }));
            if let Err(err) = invoke_res {
                if let Some(tx) = cb_tx_err.borrow_mut().take() {
                    let _ = tx.send(Err(objc_error("evaluateJavaScript", err)));
                }
            }
        })?;
        let clamped_ms = timeout_ms.clamp(200, 60_000);
        tokio::time::timeout(Duration::from_millis(clamped_ms), rx)
            .await
            .map_err(|_| format!("JavaScript evaluation timed out after {clamped_ms} ms"))?
            .map_err(|_| "webview disposed during evaluateJavaScript".to_owned())?
    }

    pub fn eval_js_fire_and_forget(app: &AppHandle, key: SubTabKey, script: &str) {
        let owned = script.to_owned();
        let _ = with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                return;
            };
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_script = NSString::from_str(&owned);
                let nil_handler: *const AnyObject = std::ptr::null();
                let _: () = msg_send![
                    wk,
                    evaluateJavaScript: &*ns_script,
                    completionHandler: nil_handler
                ];
            }));
        });
    }

    pub async fn current_url(app: &AppHandle, key: SubTabKey) -> Result<String, String> {
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let url_obj: *mut NSURL = msg_send![wk, URL];
                if url_obj.is_null() {
                    return String::new();
                }
                let abs: *mut NSString = msg_send![url_obj, absoluteString];
                nsstring_to_rust(abs).unwrap_or_default()
            }))
            .map_err(|e| objc_error("current_url", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during URL read".to_owned())?
    }

    pub async fn find_in_page(
        app: &AppHandle,
        key: SubTabKey,
        query: &str,
        forward: bool,
        match_case: bool,
    ) -> Result<BrowserFindResult, String> {
        if query.is_empty() {
            clear_find(app, key).await?;
            return Ok(BrowserFindResult::default());
        }

        let query_owned = query.to_owned();
        let (tx, rx) = oneshot::channel::<Option<bool>>();
        with_target_wk(app, key, move |wk_opt| {
            let tx_cell = RefCell::new(Some(tx));
            let Some(wk) = wk_opt else {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(None);
                }
                return;
            };
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let responds: bool = msg_send![
                    wk,
                    respondsToSelector: sel!(findString:withConfiguration:completionHandler:)
                ];
                let Some(cfg_cls) = AnyClass::get(c"WKFindConfiguration") else {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(None);
                    }
                    return;
                };
                if !responds {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(None);
                    }
                    return;
                }
                let alloc: Allocated<AnyObject> = msg_send![cfg_cls, alloc];
                let cfg: Retained<AnyObject> = msg_send![alloc, init];
                let _: () = msg_send![&*cfg, setBackwards: !forward];
                let _: () = msg_send![&*cfg, setCaseSensitive: match_case];
                let _: () = msg_send![&*cfg, setWraps: true];

                let ns_query = NSString::from_str(&query_owned);
                let cb_tx = Rc::new(tx_cell);
                let block = RcBlock::new(move |result: *mut AnyObject| {
                    let found = if result.is_null() {
                        false
                    } else {
                        objc2::exception::catch(AssertUnwindSafe(|| {
                            let m: bool = msg_send![result, matchFound];
                            m
                        }))
                        .unwrap_or(false)
                    };
                    if let Some(tx) = cb_tx.borrow_mut().take() {
                        let _ = tx.send(Some(found));
                    }
                });
                let _: () = msg_send![
                    wk,
                    findString: &*ns_query,
                    withConfiguration: &*cfg,
                    completionHandler: &*block
                ];
            }));
        })?;

        let native_found = tokio::time::timeout(Duration::from_millis(250), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();

        let encoded_query = serde_json::to_string(query).map_err(|e| e.to_string())?;
        let backwards = !forward;
        if native_found.is_none() {
            let fallback_script = format!(
                "(function(){{ if (typeof window.find === 'function') {{ window.find({encoded_query}, {match_case}, {backwards}, true, false, false, false); }} }})()"
            );
            eval_js_fire_and_forget(app, key, &fallback_script);
        }

        let count_script = format!(
            r#"(function(q, cs){{
              if (!q || !document.body) return 0;
              var txt = document.body.innerText || "";
              var hay = cs ? txt : txt.toLowerCase();
              var needle = cs ? q : q.toLowerCase();
              var count = 0;
              var pos = 0;
              var step = Math.max(1, needle.length);
              while (count < 9999) {{
                var idx = hay.indexOf(needle, pos);
                if (idx === -1) break;
                count++;
                pos = idx + step;
              }}
              return count;
            }})({encoded_query}, {match_case});"#
        );
        let total = eval_js_i64(app, key, count_script)
            .await
            .map_or(0, |n| n.max(0) as u32);
        let found = native_found.unwrap_or(total > 0);
        Ok(BrowserFindResult { found, total })
    }

    pub async fn clear_find(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            if let Some(wk) = wk_opt {
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let responds: bool = msg_send![
                        wk,
                        respondsToSelector: sel!(findString:withConfiguration:completionHandler:)
                    ];
                    if responds {
                        if let Some(cfg_cls) = AnyClass::get(c"WKFindConfiguration") {
                            let alloc: Allocated<AnyObject> = msg_send![cfg_cls, alloc];
                            let cfg: Retained<AnyObject> = msg_send![alloc, init];
                            let empty = NSString::from_str("");
                            let block = RcBlock::new(|_res: *mut AnyObject| {});
                            let _: () = msg_send![
                                wk,
                                findString: &*empty,
                                withConfiguration: &*cfg,
                                completionHandler: &*block
                            ];
                        }
                    }
                }));
            }
            let _ = tx.send(());
        })?;
        let _ = rx.await;
        eval_js(
            app,
            key,
            "var s = window.getSelection && window.getSelection(); if (s) s.removeAllRanges();",
        )
        .await
    }

    pub async fn detect_password_field(app: &AppHandle, key: SubTabKey) -> bool {
        let script = r#"(function(){
          var list = document.querySelectorAll('input[type="password"]');
          for (var i = 0; i < list.length; i++) {
            var el = list[i];
            if (!el.disabled && !el.readOnly) {
              var r = el.getBoundingClientRect();
              if (r.width > 0 && r.height > 0) return 1;
            }
          }
          return 0;
        })();"#;
        eval_js_i64(app, key, script.to_string())
            .await
            .is_some_and(|n| n > 0)
    }

    pub async fn load_file_url(
        app: &AppHandle,
        key: SubTabKey,
        file_path: &Path,
        read_root: &Path,
    ) -> Result<(), String> {
        let file = file_path.to_string_lossy().into_owned();
        let root = read_root.to_string_lossy().into_owned();
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let file_url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&file), false);
                let root_url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&root), true);
                let _nav: Option<Retained<AnyObject>> = msg_send![
                    wk,
                    loadFileURL: &*file_url,
                    allowingReadAccessToURL: &*root_url
                ];
            }))
            .map_err(|e| objc_error("loadFileURL", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed before loading file URL".to_owned())?
    }

    pub async fn go_back(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let can: bool = msg_send![wk, canGoBack];
                if can {
                    let _nav: Option<Retained<AnyObject>> = msg_send![wk, goBack];
                }
            }))
            .map_err(|e| objc_error("goBack", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during goBack".to_owned())?
    }

    pub async fn go_forward(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let can: bool = msg_send![wk, canGoForward];
                if can {
                    let _nav: Option<Retained<AnyObject>> = msg_send![wk, goForward];
                }
            }))
            .map_err(|e| objc_error("goForward", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during goForward".to_owned())?
    }

    pub async fn reload(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let _nav: Option<Retained<AnyObject>> = msg_send![wk, reload];
            }))
            .map_err(|e| objc_error("reload", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during reload".to_owned())?
    }

    pub async fn stop_loading(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let _: () = msg_send![wk, stopLoading];
            }))
            .map_err(|e| objc_error("stopLoading", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during stopLoading".to_owned())?
    }

    pub async fn toggle_devtools(app: &AppHandle, key: SubTabKey) -> Result<bool, String> {
        let (tx, rx) = oneshot::channel();
        with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(Err("webview was closed".to_owned()));
                return;
            };
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let responds: bool = msg_send![wk, respondsToSelector: sel!(_inspector)];
                if !responds {
                    return false;
                }
                let tool: *mut AnyObject = msg_send![wk, _inspector];
                if tool.is_null() {
                    return false;
                }
                let is_vis: bool = inspector_visible(wk);
                if is_vis {
                    let _: () = msg_send![tool, close];
                    false
                } else {
                    let _: () = msg_send![tool, show];
                    true
                }
            }))
            .map_err(|e| objc_error("toggle_devtools", e));
            let _ = tx.send(res);
        })?;
        rx.await
            .map_err(|_| "webview disposed during toggle_devtools".to_owned())?
    }

    unsafe fn attach_and_cache_rule_list(
        ucc: &AnyObject,
        rule_list: *mut AnyObject,
        cache_id: &str,
        rules_hash: u64,
    ) {
        if rule_list.is_null() {
            return;
        }
        let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
            let _: () = msg_send![ucc, addContentRuleList: rule_list];
            if MainThreadMarker::new().is_some() {
                if let Some(retained) =
                    NonNull::new(rule_list).and_then(|p| Retained::retain(p.as_ptr()))
                {
                    COMPILED_ADBLOCK_CACHE.with(|c| {
                        *c.borrow_mut() = Some((cache_id.to_owned(), rules_hash, retained));
                    });
                }
            }
        }));
    }

    pub fn apply_webkit_content_blocker(
        app: &AppHandle,
        key: SubTabKey,
        list_id: &str,
        enabled: bool,
        script_source: Option<&str>,
        rules_json: String,
    ) {
        let list_id_owned = list_id.to_owned();
        let script_owned = script_source.map(str::to_owned);
        let _ = with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                return;
            };
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let config: *mut AnyObject = msg_send![wk, configuration];
                let Some(config_ref) =
                    NonNull::new(config).and_then(|p| Retained::retain(p.as_ptr()))
                else {
                    return;
                };
                let ucc: *mut AnyObject = msg_send![&*config_ref, userContentController];
                let Some(ucc_ref) = NonNull::new(ucc).and_then(|p| Retained::retain(p.as_ptr()))
                else {
                    return;
                };

                let ucc_key = Retained::as_ptr(&ucc_ref) as usize;
                // Only removes WKContentRuleList instances; preserves attached user scripts.
                let _: () = msg_send![&*ucc_ref, removeAllContentRuleLists];

                if !enabled {
                    return;
                }

                if let Some(ref src) = script_owned {
                    let first_script = adblock_script_uccs()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(ucc_key);
                    if first_script {
                        if let Some(script_cls) = AnyClass::get(c"WKUserScript") {
                            let ns_src = NSString::from_str(src);
                            let alloc: Allocated<AnyObject> = msg_send![script_cls, alloc];
                            let script: Retained<AnyObject> = msg_send![
                                alloc,
                                initWithSource: &*ns_src,
                                injectionTime: 0_isize,
                                forMainFrameOnly: true
                            ];
                            let _: () = msg_send![&*ucc_ref, addUserScript: &*script];
                        }
                    }
                }

                let rules_hash = super::fnv1a_64(rules_json.as_bytes());
                let versioned_id = format!("{list_id_owned}-{rules_hash:016x}");
                let cached = COMPILED_ADBLOCK_CACHE.with(|c| {
                    c.borrow().as_ref().and_then(|(id, hash, list)| {
                        if *hash == rules_hash && id == &versioned_id {
                            Some(list.clone())
                        } else {
                            None
                        }
                    })
                });
                if let Some(cached_list) = cached {
                    let _: () = msg_send![&*ucc_ref, addContentRuleList: &*cached_list];
                    return;
                }

                let Some(store_cls) = AnyClass::get(c"WKContentRuleListStore") else {
                    return;
                };
                let responds: bool = msg_send![store_cls, respondsToSelector: sel!(defaultStore)];
                if !responds {
                    return;
                }
                let store: *mut AnyObject = msg_send![store_cls, defaultStore];
                let Some(store_ref) =
                    NonNull::new(store).and_then(|p| Retained::retain(p.as_ptr()))
                else {
                    return;
                };

                let ns_id = NSString::from_str(&versioned_id);
                let block_ucc = ucc_ref.clone();
                let responds_lookup: bool = msg_send![
                    &*store_ref,
                    respondsToSelector: sel!(lookUpContentRuleListForIdentifier:completionHandler:)
                ];
                if responds_lookup {
                    let store_for_compile = store_ref.clone();
                    let compile_id = versioned_id.clone();
                    let lookup_id = versioned_id;
                    let rules_for_compile = rules_json;
                    let lookup_block =
                        RcBlock::new(move |rule_list: *mut AnyObject, _err: *mut AnyObject| {
                            if !rule_list.is_null() {
                                attach_and_cache_rule_list(
                                    &block_ucc,
                                    rule_list,
                                    &lookup_id,
                                    rules_hash,
                                );
                                return;
                            }
                            let ns_compile_id = NSString::from_str(&compile_id);
                            let ns_rules = NSString::from_str(&rules_for_compile);
                            let compile_ucc = block_ucc.clone();
                            let cache_id = compile_id.clone();
                            let compile_block = RcBlock::new(
                                move |compiled: *mut AnyObject, _err: *mut AnyObject| {
                                    attach_and_cache_rule_list(
                                        &compile_ucc,
                                        compiled,
                                        &cache_id,
                                        rules_hash,
                                    );
                                },
                            );
                            let _: () = msg_send![
                                &*store_for_compile,
                                compileContentRuleListForIdentifier: &*ns_compile_id,
                                encodedContentRuleList: &*ns_rules,
                                completionHandler: &*compile_block
                            ];
                        });
                    let _: () = msg_send![
                        &*store_ref,
                        lookUpContentRuleListForIdentifier: &*ns_id,
                        completionHandler: &*lookup_block
                    ];
                } else {
                    let ns_rules = NSString::from_str(&rules_json);
                    let cache_id = versioned_id;
                    let block = RcBlock::new(move |rule_list: *mut AnyObject, _err: *mut AnyObject| {
                        attach_and_cache_rule_list(&block_ucc, rule_list, &cache_id, rules_hash);
                    });
                    let _: () = msg_send![
                        &*store_ref,
                        compileContentRuleListForIdentifier: &*ns_id,
                        encodedContentRuleList: &*ns_rules,
                        completionHandler: &*block
                    ];
                }
            }));
        });
    }

    pub async fn query_nav_state(app: &AppHandle, key: SubTabKey) -> NavState {
        let (tx, rx) = oneshot::channel();
        if with_target_wk(app, key, move |wk_opt| {
            let Some(wk) = wk_opt else {
                let _ = tx.send(NavState::default());
                return;
            };
            let state = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let can_go_back: bool = msg_send![wk, canGoBack];
                let can_go_forward: bool = msg_send![wk, canGoForward];
                let loading: bool = msg_send![wk, isLoading];
                NavState {
                    can_go_back,
                    can_go_forward,
                    loading,
                }
            }))
            .unwrap_or_default();
            let _ = tx.send(state);
        })
        .is_err()
        {
            return NavState::default();
        }
        tokio::time::timeout(Duration::from_millis(250), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::path::Path;

    use tauri::{AppHandle, Manager};

    use crate::modules::browser::lifecycle::{LiveMediaFlags, MemoryPressureLevel};
    use crate::modules::browser::policy::ValidatedTarget;
    use crate::modules::browser::{BrowserBounds, SubTabKey, webview_label};

    use super::{BrowserFindResult, NavState, clamp_zoom};

    fn child_webview(app: &AppHandle, key: SubTabKey) -> Result<tauri::Webview, String> {
        app.get_webview(&webview_label(key.0, key.1))
            .ok_or_else(|| format!("browser tab {} sub-tab {} has no active webview", key.0, key.1))
    }

    pub fn has_native_webview(_key: SubTabKey) -> bool {
        false
    }

    pub fn install_memory_pressure_monitor(
        _handler: impl Fn(MemoryPressureLevel) + Send + Sync + 'static,
    ) {
    }

    pub async fn create_native_webview(
        _app: &AppHandle,
        _key: SubTabKey,
        _target: &ValidatedTarget,
        _initial_zoom: f64,
        _bounds: BrowserBounds,
        _visible: bool,
        _restore_saved_state: bool,
    ) -> Result<(), String> {
        Err("native browser creation is macOS-only".to_owned())
    }

    pub fn close_native_webview(_app: &AppHandle, _key: SubTabKey) {}

    pub fn discard_sleeping_state(_app: &AppHandle, _key: SubTabKey) {}

    pub async fn sleep_native_webview(_app: &AppHandle, _key: SubTabKey) -> bool {
        false
    }

    pub async fn probe_live_media_flags(_app: &AppHandle, _key: SubTabKey) -> LiveMediaFlags {
        LiveMediaFlags::default()
    }

    pub async fn read_scroll_position(_app: &AppHandle, _key: SubTabKey) -> Option<(f64, f64)> {
        None
    }

    pub async fn capture_compact_sleep_thumbnail(
        _app: &AppHandle,
        _key: SubTabKey,
    ) -> Option<String> {
        None
    }

    pub fn set_native_bounds(
        _app: &AppHandle,
        _key: SubTabKey,
        _bounds: BrowserBounds,
        _visible: bool,
        _suspend_media: bool,
    ) -> Result<(), String> {
        Ok(())
    }

    pub async fn navigate_native(
        _app: &AppHandle,
        _key: SubTabKey,
        _target: &ValidatedTarget,
        _initial_zoom: f64,
        _bounds: BrowserBounds,
        _visible: bool,
    ) -> Result<(), String> {
        Ok(())
    }

    pub async fn load_file_url(
        app: &AppHandle,
        key: SubTabKey,
        file_path: &Path,
        _read_root: &Path,
    ) -> Result<(), String> {
        let webview = child_webview(app, key)?;
        let url = tauri::Url::from_file_path(file_path)
            .map_err(|()| "could not convert artifact path to file URL".to_owned())?;
        webview.navigate(url).map_err(|e| e.to_string())
    }

    pub async fn go_back(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        child_webview(app, key)?
            .eval("history.back()")
            .map_err(|e| e.to_string())
    }

    pub async fn go_forward(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        child_webview(app, key)?
            .eval("history.forward()")
            .map_err(|e| e.to_string())
    }

    pub async fn reload(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        child_webview(app, key)?
            .reload()
            .map_err(|e| e.to_string())
    }

    pub async fn stop_loading(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        child_webview(app, key)?
            .eval("window.stop()")
            .map_err(|e| e.to_string())
    }

    pub async fn query_nav_state(_app: &AppHandle, _key: SubTabKey) -> NavState {
        NavState::default()
    }

    pub async fn set_page_zoom(
        app: &AppHandle,
        key: SubTabKey,
        zoom: f64,
    ) -> Result<f64, String> {
        let clamped = clamp_zoom(zoom);
        let _ = child_webview(app, key)?.set_zoom(clamped);
        Ok(clamped)
    }

    pub async fn capture_snapshot_data_url(
        _app: &AppHandle,
        _key: SubTabKey,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    pub async fn capture_screenshot_bytes(
        _app: &AppHandle,
        _key: SubTabKey,
        _format: super::ScreenshotFormat,
        _max_width: Option<f64>,
        _timeout_ms: u64,
    ) -> Result<Vec<u8>, String> {
        Err("browser screenshot capture requires macOS WKWebView".to_owned())
    }

    pub async fn current_url(app: &AppHandle, key: SubTabKey) -> Result<String, String> {
        child_webview(app, key)?
            .url()
            .map(|u| u.to_string())
            .map_err(|e| e.to_string())
    }

    pub async fn eval_js(app: &AppHandle, key: SubTabKey, script: &str) -> Result<(), String> {
        child_webview(app, key)?
            .eval(script)
            .map_err(|e| e.to_string())
    }

    pub async fn eval_js_string(
        _app: &AppHandle,
        _key: SubTabKey,
        _script: &str,
        _timeout_ms: u64,
    ) -> Result<String, String> {
        Err("JavaScript evaluation with return value requires macOS WKWebView".to_owned())
    }

    pub async fn eval_js_string(
        app: &AppHandle,
        key: SubTabKey,
        script: &str,
        timeout_ms: u64,
    ) -> Result<String, String> {
        let owned = script.to_owned();
        let (tx, rx) = oneshot::channel::<Result<String, String>>();
        with_target_wk(app, key, move |wk_opt| {
            let cb_tx = Rc::new(RefCell::new(Some(tx)));
            let Some(wk) = wk_opt else {
                if let Some(tx) = cb_tx.borrow_mut().take() {
                    let _ = tx.send(Err("webview was closed".to_owned()));
                }
                return;
            };
            let cb_tx_err = Rc::clone(&cb_tx);
            let invoke_res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ns_script = NSString::from_str(&owned);
                let block = RcBlock::new(move |val: *mut AnyObject, err: *mut AnyObject| {
                    let outcome = if !err.is_null() {
                        let msg = objc2::exception::catch(AssertUnwindSafe(|| {
                            let desc: *mut NSString = msg_send![err, localizedDescription];
                            nsstring_to_rust(desc)
                        }))
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "JavaScript evaluation failed".to_owned());
                        Err(msg)
                    } else if val.is_null() {
                        Ok(String::new())
                    } else {
                        let text = objc2::exception::catch(AssertUnwindSafe(|| {
                            let is_str: bool = msg_send![val, respondsToSelector: sel!(UTF8String)];
                            if is_str {
                                return nsstring_to_rust(val.cast::<NSString>());
                            }
                            let has_sv: bool =
                                msg_send![val, respondsToSelector: sel!(stringValue)];
                            if has_sv {
                                let sv: *mut NSString = msg_send![val, stringValue];
                                return nsstring_to_rust(sv);
                            }
                            let desc: *mut NSString = msg_send![val, description];
                            nsstring_to_rust(desc)
                        }))
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        Ok(text)
                    };
                    if let Some(tx) = cb_tx.borrow_mut().take() {
                        let _ = tx.send(outcome);
                    }
                });
                let _: () = msg_send![
                    wk,
                    evaluateJavaScript: &*ns_script,
                    completionHandler: &*block
                ];
            }));
            if let Err(err) = invoke_res {
                if let Some(tx) = cb_tx_err.borrow_mut().take() {
                    let _ = tx.send(Err(objc_error("evaluateJavaScript", err)));
                }
            }
        })?;
        let clamped_ms = timeout_ms.clamp(200, 60_000);
        tokio::time::timeout(Duration::from_millis(clamped_ms), rx)
            .await
            .map_err(|_| format!("JavaScript evaluation timed out after {clamped_ms} ms"))?
            .map_err(|_| "webview disposed during evaluateJavaScript".to_owned())?
    }

    pub fn eval_js_fire_and_forget(app: &AppHandle, key: SubTabKey, script: &str) {
        if let Some(child) = app.get_webview(&webview_label(key.0, key.1)) {
            let _ = child.eval(script);
        }
    }

    pub async fn toggle_devtools(app: &AppHandle, key: SubTabKey) -> Result<bool, String> {
        let child = child_webview(app, key)?;
        if child.is_devtools_open() {
            child.close_devtools();
            Ok(false)
        } else {
            child.open_devtools();
            Ok(true)
        }
    }

    pub fn apply_webkit_content_blocker(
        _app: &AppHandle,
        _key: SubTabKey,
        _list_id: &str,
        _enabled: bool,
        _script_source: Option<&str>,
        _rules_json: String,
    ) {
    }

    pub async fn find_in_page(
        app: &AppHandle,
        key: SubTabKey,
        query: &str,
        forward: bool,
        match_case: bool,
    ) -> Result<BrowserFindResult, String> {
        if query.is_empty() {
            clear_find(app, key).await?;
            return Ok(BrowserFindResult::default());
        }
        let encoded_query = serde_json::to_string(query).map_err(|e| e.to_string())?;
        let backwards = !forward;
        let script = format!(
            "(function(){{ if (typeof window.find === 'function') {{ window.find({encoded_query}, {match_case}, {backwards}, true, false, false, false); }} }})()"
        );
        child_webview(app, key)?
            .eval(script)
            .map_err(|e| e.to_string())?;
        Ok(BrowserFindResult {
            found: true,
            total: 0,
        })
    }

    pub async fn clear_find(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
        child_webview(app, key)?
            .eval("var s = window.getSelection && window.getSelection(); if (s) s.removeAllRanges();")
            .map_err(|e| e.to_string())
    }

    pub async fn detect_password_field(_app: &AppHandle, _key: SubTabKey) -> bool {
        false
    }
}

pub use imp::{
    apply_webkit_content_blocker, capture_compact_sleep_thumbnail, capture_screenshot_bytes,
    capture_snapshot_data_url, clear_find, close_native_webview, create_native_webview,
    current_url, detect_password_field, discard_sleeping_state, eval_js, eval_js_fire_and_forget,
    eval_js_string, find_in_page, go_back, go_forward, has_native_webview,
    install_memory_pressure_monitor, navigate_native, probe_live_media_flags, query_nav_state,
    read_scroll_position, reload, set_native_bounds, set_page_zoom, sleep_native_webview,
    stop_loading, toggle_devtools,
};

pub async fn load_file_url(
    app: &AppHandle,
    key: super::SubTabKey,
    file_path: &Path,
    read_root: &Path,
) -> Result<(), String> {
    imp::load_file_url(app, key, file_path, read_root).await
}

#[cfg(test)]
mod tests {
    use super::{clamp_zoom, fnv1a_64, map_browser_shortcut};

    #[test]
    fn fnv1a_64_is_deterministic_and_sensitive_to_changes() {
        let a = fnv1a_64(br#"[{"action":{"type":"block"}}]"#);
        let b = fnv1a_64(br#"[{"action":{"type":"block"}}]"#);
        let c = fnv1a_64(br#"[{"action":{"type":"ignore-previous-rules"}}]"#);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
    }

    #[test]
    fn clamps_and_rounds_zoom_values() {
        assert_eq!(clamp_zoom(1.0), 1.0);
        assert_eq!(clamp_zoom(0.1), 0.5);
        assert_eq!(clamp_zoom(5.0), 3.0);
        assert_eq!(clamp_zoom(1.1 + 0.001), 1.1);
        assert_eq!(clamp_zoom(f64::NAN), 1.0);
    }

    #[test]
    fn maps_command_shortcuts_for_focused_browser_only() {
        assert_eq!(
            map_browser_shortcut("l", true, false, false, false),
            Some("focusAddress")
        );
        assert_eq!(
            map_browser_shortcut("L", true, false, false, false),
            Some("focusAddress")
        );
        assert_eq!(
            map_browser_shortcut("r", true, false, false, false),
            Some("reload")
        );
        assert_eq!(
            map_browser_shortcut("f", true, false, false, false),
            Some("find")
        );
        assert_eq!(
            map_browser_shortcut("t", true, false, false, false),
            Some("newSubTab")
        );
        assert_eq!(
            map_browser_shortcut("T", true, false, false, false),
            Some("newSubTab")
        );
        assert_eq!(
            map_browser_shortcut("[", true, false, false, false),
            Some("back")
        );
        assert_eq!(
            map_browser_shortcut("]", true, false, false, false),
            Some("forward")
        );
        assert_eq!(
            map_browser_shortcut("[", true, true, false, false),
            Some("prevSubTab")
        );
        assert_eq!(
            map_browser_shortcut("{", true, true, false, false),
            Some("prevSubTab")
        );
        assert_eq!(
            map_browser_shortcut("]", true, true, false, false),
            Some("nextSubTab")
        );
        assert_eq!(
            map_browser_shortcut("}", true, true, false, false),
            Some("nextSubTab")
        );
        assert_eq!(
            map_browser_shortcut("=", true, false, false, false),
            Some("zoomIn")
        );
        assert_eq!(
            map_browser_shortcut("+", true, true, false, false),
            Some("zoomIn")
        );
        assert_eq!(
            map_browser_shortcut("-", true, false, false, false),
            Some("zoomOut")
        );
        assert_eq!(
            map_browser_shortcut("0", true, false, false, false),
            Some("zoomReset")
        );
        assert_eq!(
            map_browser_shortcut("w", true, false, false, false),
            Some("closeTab")
        );

        assert_eq!(map_browser_shortcut("c", true, false, false, false), None);
        assert_eq!(map_browser_shortcut("r", true, true, false, false), None);
        assert_eq!(map_browser_shortcut("t", true, true, false, false), None);
        assert_eq!(map_browser_shortcut("l", false, false, false, false), None);
        assert_eq!(map_browser_shortcut("l", true, false, true, false), None);
    }
}
