use std::path::Path;

use serde::Serialize;
use terax_state::workspace::TabId;

pub const BROWSER_SHORTCUT_EVENT: &str = "terax:browser-shortcut";
pub const BROWSER_SAVE_LOGIN_EVENT: &str = "terax:browser-save-login-prompt";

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
    pub action: &'static str,
}

pub fn clamp_zoom(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return 1.0;
    }
    (zoom.clamp(0.5, 3.0) * 100.0).round() / 100.0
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
        "=" | "+" => Some("zoomIn"),
        "-" if !has_shift => Some("zoomOut"),
        "0" if !has_shift => Some("zoomReset"),
        "w" if !has_shift => Some("closeTab"),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::panic::AssertUnwindSafe;
    use std::path::Path;
    use std::ptr::NonNull;
    use std::slice;
    use std::sync::{Mutex, Once, OnceLock};
    use std::time::Duration;

    use base64::Engine as _;
    use block2::{Block, RcBlock};
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, NSObject, Sel};
    use objc2::{AnyThread, ClassType, MainThreadMarker, define_class, ffi, msg_send, sel};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};
    use serde::Deserialize;
    use tauri::{AppHandle, Emitter, Manager};
    use terax_state::workspace::TabId;
    use tokio::sync::oneshot;

    use super::{
        BROWSER_SHORTCUT_EVENT, BrowserFindResult, BrowserShortcutEvent, NavState, clamp_zoom,
        map_browser_shortcut,
    };

    const LOGIN_HANDLER_NAME: &str = "teruxLoginSubmit";
    const LOGIN_CAPTURE_SCRIPT: &str = r#"/*terux-login-capture*/
(function(){
  if (window.__teruxLoginCaptureInstalled) return;
  window.__teruxLoginCaptureInstalled = true;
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
        && window.webkit.messageHandlers.teruxLoginSubmit;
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

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CapturedLoginPayload {
        origin: String,
        action_url: String,
        username: String,
        password: String,
    }

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static WEBVIEW_REGISTRY: OnceLock<Mutex<HashMap<usize, TabId>>> = OnceLock::new();
    static DIALOG_HOOK_ONCE: Once = Once::new();
    static KEY_MONITOR_ONCE: Once = Once::new();
    static LOGIN_PROTOCOL_ONCE: Once = Once::new();

    fn registry() -> &'static Mutex<HashMap<usize, TabId>> {
        WEBVIEW_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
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

    unsafe extern "C-unwind" fn js_alert_panel(
        _this: *mut AnyObject,
        _cmd: Sel,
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

    unsafe extern "C-unwind" fn js_confirm_panel(
        _this: *mut AnyObject,
        _cmd: Sel,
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

    unsafe extern "C-unwind" fn js_prompt_panel(
        _this: *mut AnyObject,
        _cmd: Sel,
        _webview: *mut AnyObject,
        prompt: *mut NSString,
        default_text: *mut NSString,
        frame: *mut AnyObject,
        completion_handler: *mut AnyObject,
    ) {
        let entered: Option<Retained<NSString>> = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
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

    unsafe fn install_js_dialog_handlers(wk: &AnyObject) {
        DIALOG_HOOK_ONCE.call_once(|| unsafe {
            let delegate: *mut AnyObject = msg_send![wk, UIDelegate];
            let Some(delegate_ref) = delegate.as_ref() else {
                return;
            };
            let cls_ptr = delegate_ref.class() as *const AnyClass as *mut AnyClass;
            let alert_sel =
                sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:);
            let alert_already: bool =
                msg_send![delegate_ref.class(), instancesRespondToSelector: alert_sel];
            if !alert_already {
                let imp: objc2::runtime::Imp = std::mem::transmute(js_alert_panel as *const c_void);
                let _ = ffi::class_addMethod(cls_ptr, alert_sel, imp, c"v@:@@@@".as_ptr());
            }

            let confirm_sel =
                sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:);
            let confirm_already: bool =
                msg_send![delegate_ref.class(), instancesRespondToSelector: confirm_sel];
            if !confirm_already {
                let imp: objc2::runtime::Imp =
                    std::mem::transmute(js_confirm_panel as *const c_void);
                let _ = ffi::class_addMethod(cls_ptr, confirm_sel, imp, c"v@:@@@@".as_ptr());
            }

            let prompt_sel = sel!(webView:runJavaScriptTextInputPanelWithMessage:defaultText:initiatedByFrame:completionHandler:);
            let prompt_already: bool =
                msg_send![delegate_ref.class(), instancesRespondToSelector: prompt_sel];
            if !prompt_already {
                let imp: objc2::runtime::Imp =
                    std::mem::transmute(js_prompt_panel as *const c_void);
                let _ = ffi::class_addMethod(cls_ptr, prompt_sel, imp, c"v@:@@@@@".as_ptr());
            }
        });
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[ivars = ()]
        struct TeruxBrowserLoginMessageHandler;

        unsafe impl NSObjectProtocol for TeruxBrowserLoginMessageHandler {}

        impl TeruxBrowserLoginMessageHandler {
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
                    let tab_id = {
                        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
                        guard.get(&(msg_wk as usize)).copied()
                    };
                    let Some(tab_id) = tab_id else {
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
                        tab_id,
                        parsed.origin,
                        parsed.action_url,
                        parsed.username,
                        parsed.password,
                    );
                }));
            }
        }
    );

    impl TeruxBrowserLoginMessageHandler {
        fn new() -> Retained<Self> {
            LOGIN_PROTOCOL_ONCE.call_once(|| unsafe {
                if let Some(proto) = AnyProtocol::get(c"WKScriptMessageHandler") {
                    let cls_ptr =
                        Self::class() as *const AnyClass as *mut AnyClass;
                    let _ = ffi::class_addProtocol(cls_ptr, proto);
                }
            });
            let alloc = Self::alloc().set_ivars(());
            unsafe { msg_send![super(alloc), init] }
        }
    }

    unsafe fn attach_login_capture(wk: &AnyObject) {
        let Some(world_cls) = AnyClass::get(c"WKContentWorld") else {
            return;
        };
        let Some(script_cls) = AnyClass::get(c"WKUserScript") else {
            return;
        };
        let world_responds: bool =
            msg_send![world_cls, respondsToSelector: sel!(defaultClientWorld)];
        if !world_responds {
            return;
        }
        let world: *mut AnyObject = msg_send![world_cls, defaultClientWorld];
        let Some(world_ref) = NonNull::new(world).and_then(|p| Retained::retain(p.as_ptr()))
        else {
            return;
        };

        let config: *mut AnyObject = msg_send![wk, configuration];
        let Some(config_ref) = NonNull::new(config).and_then(|p| Retained::retain(p.as_ptr()))
        else {
            return;
        };
        let ucc: *mut AnyObject = msg_send![&*config_ref, userContentController];
        let Some(ucc_ref) = NonNull::new(ucc).and_then(|p| Retained::retain(p.as_ptr())) else {
            return;
        };

        let ns_name = NSString::from_str(LOGIN_HANDLER_NAME);
        let responds_add: bool = msg_send![
            &*ucc_ref,
            respondsToSelector: sel!(addScriptMessageHandler:contentWorld:name:)
        ];
        let responds_init: bool = msg_send![
            script_cls,
            instancesRespondToSelector: sel!(initWithSource:injectionTime:forMainFrameOnly:inContentWorld:)
        ];
        if !responds_add || !responds_init {
            return;
        }

        let handler = TeruxBrowserLoginMessageHandler::new();
        let _: () = msg_send![
            &*ucc_ref,
            addScriptMessageHandler: &*handler,
            contentWorld: &*world_ref,
            name: &*ns_name
        ];

        let ns_src = NSString::from_str(LOGIN_CAPTURE_SCRIPT);
        let alloc: Allocated<AnyObject> = msg_send![script_cls, alloc];
        // injectionTime: 1 = WKUserScriptInjectionTimeAtDocumentEnd
        let script: Retained<AnyObject> = msg_send![
            alloc,
            initWithSource: &*ns_src,
            injectionTime: 1_isize,
            forMainFrameOnly: false,
            inContentWorld: &*world_ref
        ];
        let _: () = msg_send![&*ucc_ref, addUserScript: &*script];
    }

    fn active_browser_tab_id(mtm: MainThreadMarker) -> Option<TabId> {
        let app = NSApplication::sharedApplication(mtm);
        let key_win = app.keyWindow()?;
        let responder = key_win.firstResponder()?;
        let mut cur: *mut AnyObject = Retained::as_ptr(&responder) as *mut AnyObject;
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        while !cur.is_null() {
            if let Some(&tab_id) = guard.get(&(cur as usize)) {
                return Some(tab_id);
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
                    let Some(mtm) = MainThreadMarker::new() else {
                        return false;
                    };
                    let Some(tab_id) = active_browser_tab_id(mtm) else {
                        return false;
                    };
                    let flags: usize = msg_send![ev_ptr, modifierFlags];
                    let has_cmd = (flags & (1_usize << 20)) != 0;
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
                    if matches!(action, "focusAddress" | "find") {
                        if let Some(main_wv) = app.get_webview("main") {
                            let _ = main_wv.set_focus();
                        }
                    }
                    let _ = app.emit_to(
                        "main",
                        BROWSER_SHORTCUT_EVENT,
                        BrowserShortcutEvent { tab_id, action },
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
                if let Some(retained) = NonNull::new(monitor).and_then(|p| Retained::retain(p.as_ptr()))
                {
                    std::mem::forget(retained);
                }
                std::mem::forget(block);
            }
        });
    }

    pub fn register_webview(
        app: &AppHandle,
        child: &tauri::Webview,
        tab_id: TabId,
        initial_zoom: f64,
    ) {
        let _ = APP_HANDLE.set(app.clone());
        let clamped_zoom = clamp_zoom(initial_zoom);

        let _ = child.with_webview(move |platform| {
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let wk_ptr = platform.inner().cast::<AnyObject>();
                {
                    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
                    guard.insert(wk_ptr as usize, tab_id);
                }

                let wk = &*wk_ptr;
                let responds_insp: bool = msg_send![wk, respondsToSelector: sel!(setInspectable:)];
                if responds_insp {
                    let _: () = msg_send![wk, setInspectable: true];
                }
                let responds_nav_gest: bool =
                    msg_send![wk, respondsToSelector: sel!(setAllowsBackForwardNavigationGestures:)];
                if responds_nav_gest {
                    let _: () = msg_send![wk, setAllowsBackForwardNavigationGestures: true];
                }
                let responds_mag: bool =
                    msg_send![wk, respondsToSelector: sel!(setAllowsMagnification:)];
                if responds_mag {
                    let _: () = msg_send![wk, setAllowsMagnification: true];
                }
                let responds_zoom: bool = msg_send![wk, respondsToSelector: sel!(setPageZoom:)];
                if responds_zoom {
                    let _: () = msg_send![wk, setPageZoom: clamped_zoom];
                }

                install_js_dialog_handlers(wk);
                attach_login_capture(wk);
                install_keyboard_monitor();
            }));
        });
    }

    pub fn unregister_webview(child: &tauri::Webview) {
        let _ = child.with_webview(move |platform| {
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let wk_ptr = platform.inner().cast::<AnyObject>();
                {
                    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&(wk_ptr as usize));
                }
                let wk = &*wk_ptr;
                let config: *mut AnyObject = msg_send![wk, configuration];
                if let Some(cfg_ref) = NonNull::new(config).and_then(|p| Retained::retain(p.as_ptr()))
                {
                    let ucc: *mut AnyObject = msg_send![&*cfg_ref, userContentController];
                    if let Some(ucc_ref) =
                        NonNull::new(ucc).and_then(|p| Retained::retain(p.as_ptr()))
                    {
                        let ns_name = NSString::from_str(LOGIN_HANDLER_NAME);
                        let responds_world: bool = msg_send![
                            &*ucc_ref,
                            respondsToSelector: sel!(removeScriptMessageHandlerForName:contentWorld:)
                        ];
                        if responds_world {
                            if let Some(world_cls) = AnyClass::get(c"WKContentWorld") {
                                let world: *mut AnyObject = msg_send![world_cls, defaultClientWorld];
                                if !world.is_null() {
                                    let _: () = msg_send![
                                        &*ucc_ref,
                                        removeScriptMessageHandlerForName: &*ns_name,
                                        contentWorld: world
                                    ];
                                    return;
                                }
                            }
                        }
                        let _: () = msg_send![&*ucc_ref, removeScriptMessageHandlerForName: &*ns_name];
                    }
                }
            }));
        });
    }

    pub async fn set_page_zoom(webview: &tauri::Webview, zoom: f64) -> Result<f64, String> {
        let clamped = clamp_zoom(zoom);
        let (tx, rx) = oneshot::channel();
        webview
            .with_webview(move |platform| {
                let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
                    let responds: bool = msg_send![wk, respondsToSelector: sel!(setPageZoom:)];
                    if responds {
                        let _: () = msg_send![wk, setPageZoom: clamped];
                    }
                    clamped
                }))
                .map_err(|e| objc_error("setPageZoom", e));
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
        rx.await
            .map_err(|_| "webview disposed during setPageZoom".to_owned())?
    }

    pub async fn capture_snapshot_data_url(
        webview: &tauri::Webview,
    ) -> Result<Option<String>, String> {
        let (tx, rx) = oneshot::channel::<Option<String>>();
        let tx_cell = std::cell::RefCell::new(Some(tx));
        webview
            .with_webview(move |platform| {
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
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
                    let shared_tx = std::rc::Rc::new(tx_cell);
                    let cb_tx = std::rc::Rc::clone(&shared_tx);
                    let block = RcBlock::new(move |image: *mut AnyObject, _err: *mut AnyObject| {
                        let data_url = if image.is_null() {
                            None
                        } else {
                            objc2::exception::catch(AssertUnwindSafe(|| {
                                let tiff: *mut AnyObject = msg_send![image, TIFFRepresentation];
                                if tiff.is_null() {
                                    return None;
                                }
                                let rep_cls = AnyClass::get(c"NSBitmapImageRep")?;
                                let rep: *mut AnyObject =
                                    msg_send![rep_cls, imageRepWithData: tiff];
                                if rep.is_null() {
                                    return None;
                                }
                                let dict_cls = AnyClass::get(c"NSDictionary")?;
                                let empty_dict: *mut AnyObject = msg_send![dict_cls, dictionary];
                                // NSBitmapImageFileType::JPEG = 3
                                let jpeg: *mut AnyObject = msg_send![
                                    rep,
                                    representationUsingType: 3_usize,
                                    properties: empty_dict
                                ];
                                if jpeg.is_null() {
                                    return None;
                                }
                                let bytes: *const u8 = msg_send![jpeg, bytes];
                                let len: usize = msg_send![jpeg, length];
                                if bytes.is_null() || len == 0 {
                                    return None;
                                }
                                let slice = slice::from_raw_parts(bytes, len);
                                let b64 = base64::engine::general_purpose::STANDARD.encode(slice);
                                Some(format!("data:image/jpeg;base64,{b64}"))
                            }))
                            .ok()
                            .flatten()
                        };
                        if let Some(tx) = cb_tx.borrow_mut().take() {
                            let _ = tx.send(data_url);
                        }
                    });
                    let nil_cfg: *const AnyObject = std::ptr::null();
                    let _: () = msg_send![
                        wk,
                        takeSnapshotWithConfiguration: nil_cfg,
                        completionHandler: &*block
                    ];
                }));
            })
            .map_err(|e| e.to_string())?;

        Ok(tokio::time::timeout(Duration::from_millis(250), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten())
    }

    async fn eval_js_i64(webview: &tauri::Webview, script: String) -> Option<i64> {
        let (tx, rx) = oneshot::channel::<Option<i64>>();
        if webview
            .with_webview(move |platform| {
                let tx_cell = std::cell::RefCell::new(Some(tx));
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
                    let ns_script = NSString::from_str(&script);
                    let cb_tx = std::rc::Rc::new(tx_cell);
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

    pub async fn find_in_page(
        webview: &tauri::Webview,
        query: &str,
        forward: bool,
        match_case: bool,
    ) -> Result<BrowserFindResult, String> {
        if query.is_empty() {
            clear_find(webview).await?;
            return Ok(BrowserFindResult::default());
        }

        let query_owned = query.to_owned();
        let (tx, rx) = oneshot::channel::<Option<bool>>();
        webview
            .with_webview(move |platform| {
                let tx_cell = std::cell::RefCell::new(Some(tx));
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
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
                    let cb_tx = std::rc::Rc::new(tx_cell);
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
            })
            .map_err(|e| e.to_string())?;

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
            let _ = webview.eval(fallback_script);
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
        let total = eval_js_i64(webview, count_script)
            .await
            .map_or(0, |n| n.max(0) as u32);
        let found = native_found.unwrap_or(total > 0);
        Ok(BrowserFindResult { found, total })
    }

    pub async fn clear_find(webview: &tauri::Webview) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        webview
            .with_webview(move |platform| {
                let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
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
                let _ = tx.send(());
            })
            .map_err(|e| e.to_string())?;
        let _ = rx.await;
        webview
            .eval("var s = window.getSelection && window.getSelection(); if (s) s.removeAllRanges();")
            .map_err(|e| e.to_string())
    }

    pub async fn detect_password_field(webview: &tauri::Webview) -> bool {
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
        eval_js_i64(webview, script.to_string())
            .await
            .is_some_and(|n| n > 0)
    }

    pub async fn load_file_url(
        webview: &tauri::Webview,
        file_path: &Path,
        read_root: &Path,
    ) -> Result<(), String> {
        let file = file_path.to_string_lossy().into_owned();
        let root = read_root.to_string_lossy().into_owned();
        let (tx, rx) = oneshot::channel();
        webview
            .with_webview(move |platform| {
                let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
                    let file_url =
                        NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&file), false);
                    let root_url =
                        NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&root), true);
                    let _nav: Option<Retained<AnyObject>> = msg_send![
                        wk,
                        loadFileURL: &*file_url,
                        allowingReadAccessToURL: &*root_url
                    ];
                }))
                .map_err(|e| objc_error("loadFileURL", e));
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
        rx.await
            .map_err(|_| "webview disposed before loading file URL".to_owned())?
    }

    pub async fn go_back(webview: &tauri::Webview) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        webview
            .with_webview(move |platform| {
                let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
                    let can: bool = msg_send![wk, canGoBack];
                    if can {
                        let _nav: Option<Retained<AnyObject>> = msg_send![wk, goBack];
                    }
                }))
                .map_err(|e| objc_error("goBack", e));
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
        rx.await
            .map_err(|_| "webview disposed during goBack".to_owned())?
    }

    pub async fn go_forward(webview: &tauri::Webview) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        webview
            .with_webview(move |platform| {
                let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
                    let can: bool = msg_send![wk, canGoForward];
                    if can {
                        let _nav: Option<Retained<AnyObject>> = msg_send![wk, goForward];
                    }
                }))
                .map_err(|e| objc_error("goForward", e));
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
        rx.await
            .map_err(|_| "webview disposed during goForward".to_owned())?
    }

    pub async fn stop_loading(webview: &tauri::Webview) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        webview
            .with_webview(move |platform| {
                let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
                    let _: () = msg_send![wk, stopLoading];
                }))
                .map_err(|e| objc_error("stopLoading", e));
                let _ = tx.send(res);
            })
            .map_err(|e| e.to_string())?;
        rx.await
            .map_err(|_| "webview disposed during stopLoading".to_owned())?
    }

    pub async fn query_nav_state(webview: &tauri::Webview) -> NavState {
        let (tx, rx) = oneshot::channel();
        if webview
            .with_webview(move |platform| {
                let state = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let wk = &*platform.inner().cast::<AnyObject>();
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

    use tauri::AppHandle;
    use terax_state::workspace::TabId;

    use super::{BrowserFindResult, NavState, clamp_zoom};

    pub async fn load_file_url(
        webview: &tauri::Webview,
        file_path: &Path,
        _read_root: &Path,
    ) -> Result<(), String> {
        let url = tauri::Url::from_file_path(file_path)
            .map_err(|()| "could not convert artifact path to file URL".to_owned())?;
        webview.navigate(url).map_err(|e| e.to_string())
    }

    pub async fn go_back(webview: &tauri::Webview) -> Result<(), String> {
        webview.eval("history.back()").map_err(|e| e.to_string())
    }

    pub async fn go_forward(webview: &tauri::Webview) -> Result<(), String> {
        webview.eval("history.forward()").map_err(|e| e.to_string())
    }

    pub async fn stop_loading(webview: &tauri::Webview) -> Result<(), String> {
        webview.eval("window.stop()").map_err(|e| e.to_string())
    }

    pub async fn query_nav_state(_webview: &tauri::Webview) -> NavState {
        NavState::default()
    }

    pub fn register_webview(
        _app: &AppHandle,
        _child: &tauri::Webview,
        _tab_id: TabId,
        _initial_zoom: f64,
    ) {
    }

    pub fn unregister_webview(_child: &tauri::Webview) {}

    pub async fn set_page_zoom(webview: &tauri::Webview, zoom: f64) -> Result<f64, String> {
        let clamped = clamp_zoom(zoom);
        let _ = webview.set_zoom(clamped);
        Ok(clamped)
    }

    pub async fn capture_snapshot_data_url(
        _webview: &tauri::Webview,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    pub async fn find_in_page(
        webview: &tauri::Webview,
        query: &str,
        forward: bool,
        match_case: bool,
    ) -> Result<BrowserFindResult, String> {
        if query.is_empty() {
            clear_find(webview).await?;
            return Ok(BrowserFindResult::default());
        }
        let encoded_query = serde_json::to_string(query).map_err(|e| e.to_string())?;
        let backwards = !forward;
        let script = format!(
            "(function(){{ if (typeof window.find === 'function') {{ window.find({encoded_query}, {match_case}, {backwards}, true, false, false, false); }} }})()"
        );
        webview.eval(script).map_err(|e| e.to_string())?;
        Ok(BrowserFindResult {
            found: true,
            total: 0,
        })
    }

    pub async fn clear_find(webview: &tauri::Webview) -> Result<(), String> {
        webview
            .eval("var s = window.getSelection && window.getSelection(); if (s) s.removeAllRanges();")
            .map_err(|e| e.to_string())
    }

    pub async fn detect_password_field(_webview: &tauri::Webview) -> bool {
        false
    }
}

pub use imp::{
    capture_snapshot_data_url, clear_find, detect_password_field, find_in_page, go_back,
    go_forward, query_nav_state, register_webview, set_page_zoom, stop_loading, unregister_webview,
};

pub async fn load_file_url(
    webview: &tauri::Webview,
    file_path: &Path,
    read_root: &Path,
) -> Result<(), String> {
    imp::load_file_url(webview, file_path, read_root).await
}

#[cfg(test)]
mod tests {
    use super::{clamp_zoom, map_browser_shortcut};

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
        assert_eq!(map_browser_shortcut("l", true, false, false, false), Some("focusAddress"));
        assert_eq!(map_browser_shortcut("L", true, false, false, false), Some("focusAddress"));
        assert_eq!(map_browser_shortcut("r", true, false, false, false), Some("reload"));
        assert_eq!(map_browser_shortcut("f", true, false, false, false), Some("find"));
        assert_eq!(map_browser_shortcut("[", true, false, false, false), Some("back"));
        assert_eq!(map_browser_shortcut("]", true, false, false, false), Some("forward"));
        assert_eq!(map_browser_shortcut("=", true, false, false, false), Some("zoomIn"));
        assert_eq!(map_browser_shortcut("+", true, true, false, false), Some("zoomIn"));
        assert_eq!(map_browser_shortcut("-", true, false, false, false), Some("zoomOut"));
        assert_eq!(map_browser_shortcut("0", true, false, false, false), Some("zoomReset"));
        assert_eq!(map_browser_shortcut("w", true, false, false, false), Some("closeTab"));

        assert_eq!(map_browser_shortcut("c", true, false, false, false), None);
        assert_eq!(map_browser_shortcut("r", true, true, false, false), None);
        assert_eq!(map_browser_shortcut("l", false, false, false, false), None);
        assert_eq!(map_browser_shortcut("l", true, false, true, false), None);
    }
}
