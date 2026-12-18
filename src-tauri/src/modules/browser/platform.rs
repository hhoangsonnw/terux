use std::path::Path;

#[derive(Debug, Clone, Copy, Default)]
pub struct NavState {
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub loading: bool,
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::Path;
    use std::time::Duration;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{msg_send, sel};
    use objc2_foundation::{NSString, NSURL};
    use tokio::sync::oneshot;

    use super::NavState;

    fn objc_error(prefix: &str, exception: Option<Retained<objc2::exception::Exception>>) -> String {
        let detail = exception.map_or_else(|| "unknown exception".to_owned(), |e| format!("{e:?}"));
        format!("{prefix}: {detail}")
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
                let res = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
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
                let res = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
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
                let res = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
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
                let res = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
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
                let state = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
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

    pub fn enable_inspector(webview: &tauri::Webview) {
        let _ = webview.with_webview(move |platform| {
            let _ = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
                let wk = &*platform.inner().cast::<AnyObject>();
                let responds: bool = msg_send![wk, respondsToSelector: sel!(setInspectable:)];
                if responds {
                    let _: () = msg_send![wk, setInspectable: true];
                }
            }));
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::path::Path;

    use super::NavState;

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

    pub fn enable_inspector(_webview: &tauri::Webview) {}
}

pub use imp::{enable_inspector, go_back, go_forward, query_nav_state, stop_loading};

pub async fn load_file_url(
    webview: &tauri::Webview,
    file_path: &Path,
    read_root: &Path,
) -> Result<(), String> {
    imp::load_file_url(webview, file_path, read_root).await
}
