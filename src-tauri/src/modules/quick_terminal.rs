use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, Runtime, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

pub const QUICK_WINDOW_LABEL: &str = "quick-terminal";

pub fn resolve_mac_app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return None;
    }
    let bundle_dir = contents_dir.parent()?;
    (bundle_dir.extension().and_then(|s| s.to_str()) == Some("app"))
        .then(|| bundle_dir.to_path_buf())
}

pub fn spawn_new_window(cwd: Option<&str>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let dir = cwd.map(str::trim).filter(|value| !value.is_empty());

    #[cfg(target_os = "macos")]
    if let Some(bundle) = resolve_mac_app_bundle(&exe) {
        let mut cmd = Command::new("/usr/bin/open");
        cmd.arg("-n").arg("-a").arg(bundle);
        if let Some(dir) = dir {
            cmd.arg("--args").arg(dir);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("failed to launch new Tetra window: {error}"))?;
        return Ok(());
    }

    let mut cmd = Command::new(exe);
    if let Some(dir) = dir {
        cmd.arg(dir);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to spawn new Tetra window: {error}"))?;
    Ok(())
}

pub fn compute_dropdown_geometry(
    work_x: i32,
    work_y: i32,
    work_w: u32,
    work_h: u32,
) -> (i32, i32, u32, u32) {
    let width = ((work_w as f64) * 0.85)
        .round()
        .clamp(520.0, 1280.0)
        .min(work_w as f64) as u32;
    let height = ((work_h as f64) * 0.42)
        .round()
        .clamp(300.0, 620.0)
        .min(work_h as f64) as u32;
    let x = work_x + ((work_w.saturating_sub(width)) / 2) as i32;
    let y = work_y + 28;
    (x, y, width, height)
}

fn position_quick_window<R: Runtime>(app: &AppHandle<R>, window: &WebviewWindow<R>) {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        let (x, y, width, height) = compute_dropdown_geometry(
            area.position.x,
            area.position.y,
            area.size.width,
            area.size.height,
        );
        let _ = window.set_size(PhysicalSize::new(width, height));
        let _ = window.set_position(PhysicalPosition::new(x, y));
    } else {
        let _ = window.center();
    }
}

pub fn toggle_quick_terminal<R: Runtime>(
    app: &AppHandle<R>,
    cwd: Option<&str>,
) -> Result<bool, String> {
    if let Some(window) = app.get_webview_window(QUICK_WINDOW_LABEL) {
        if window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false) {
            let _ = window.hide();
            return Ok(false);
        }
        position_quick_window(app, &window);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit("tetra:quick-terminal-shown", ());
        return Ok(true);
    }

    let dir = cwd.map(str::trim).filter(|value| !value.is_empty());
    let url = match dir {
        Some(path) => format!(
            "index.html?mode=quick&cwd={}",
            percent_encoding::utf8_percent_encode(path, percent_encoding::NON_ALPHANUMERIC)
        ),
        None => "index.html?mode=quick".into(),
    };

    let window = WebviewWindowBuilder::new(app, QUICK_WINDOW_LABEL, WebviewUrl::App(url.into()))
        .title("Quick Terminal")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(true)
        .visible(false)
        .inner_size(960.0, 400.0)
        .min_inner_size(480.0, 240.0)
        .build()
        .map_err(|error| format!("failed to build Quick Terminal window: {error}"))?;

    let win_for_close = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = win_for_close.hide();
        }
    });

    position_quick_window(app, &window);
    let _ = window.show();
    let _ = window.set_focus();
    let _ = window.emit("tetra:quick-terminal-shown", ());
    Ok(true)
}

#[tauri::command]
#[specta::specta]
pub async fn window_new(cwd: Option<String>) -> Result<(), String> {
    spawn_new_window(cwd.as_deref())
}

#[tauri::command]
#[specta::specta]
pub async fn window_toggle_quick_terminal(
    app: AppHandle,
    cwd: Option<String>,
) -> Result<bool, String> {
    toggle_quick_terminal(&app, cwd.as_deref())
}

#[cfg(target_os = "macos")]
pub mod macos_hotkey {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::{Mutex, OnceLock};
    use tauri::AppHandle;

    #[repr(C)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    #[repr(C)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    type EventHandlerUPP = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

    struct Registration {
        handler: *mut c_void,
        hotkey: *mut c_void,
    }

    unsafe impl Send for Registration {}

    static HOTKEY_APP: OnceLock<AppHandle> = OnceLock::new();
    static REGISTRATION: Mutex<Option<Registration>> = Mutex::new(None);

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> *mut c_void;
        fn InstallEventHandler(
            target: *mut c_void,
            handler: EventHandlerUPP,
            num_types: u32,
            list: *const EventTypeSpec,
            user_data: *mut c_void,
            out_ref: *mut *mut c_void,
        ) -> i32;
        fn RemoveEventHandler(handler_ref: *mut c_void) -> i32;
        fn RegisterEventHotKey(
            hotkey_code: u32,
            hotkey_modifiers: u32,
            hotkey_id: EventHotKeyID,
            target: *mut c_void,
            options: u32,
            out_ref: *mut *mut c_void,
        ) -> i32;
        fn UnregisterEventHotKey(hotkey_ref: *mut c_void) -> i32;
    }

    extern "C" fn hotkey_callback(
        _next: *mut c_void,
        _event: *mut c_void,
        _user_data: *mut c_void,
    ) -> i32 {
        if let Some(app) = HOTKEY_APP.get() {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Err(error) = super::toggle_quick_terminal(&handle, None) {
                    log::warn!("Quick Terminal hotkey toggle failed: {error}");
                }
            });
        }
        0
    }

    pub fn install(app: &AppHandle) {
        let _ = HOTKEY_APP.set(app.clone());
        let mut guard = REGISTRATION.lock().unwrap();
        if guard.is_some() {
            return;
        }
        let spec = EventTypeSpec {
            event_class: u32::from_be_bytes(*b"keyb"),
            event_kind: 5, // kEventHotKeyPressed
        };
        let hotkey_id = EventHotKeyID {
            signature: u32::from_be_bytes(*b"TTRA"),
            id: 1,
        };
        const KVK_ANSI_GRAVE: u32 = 0x32;
        const CONTROL_KEY: u32 = 0x1000;

        let mut handler: *mut c_void = null_mut();
        let mut hotkey: *mut c_void = null_mut();
        unsafe {
            let target = GetApplicationEventTarget();
            let status =
                InstallEventHandler(target, hotkey_callback, 1, &spec, null_mut(), &mut handler);
            if status != 0 {
                log::warn!("could not install Quick Terminal event handler (OSStatus {status})");
                return;
            }
            let reg_status = RegisterEventHotKey(
                KVK_ANSI_GRAVE,
                CONTROL_KEY,
                hotkey_id,
                target,
                0,
                &mut hotkey,
            );
            if reg_status != 0 {
                let _ = RemoveEventHandler(handler);
                let _ = null::<c_void>();
                log::warn!("could not register global Ctrl+` hotkey (OSStatus {reg_status})");
                return;
            }
        }
        *guard = Some(Registration { handler, hotkey });
    }

    pub fn uninstall() {
        let reg = REGISTRATION.lock().unwrap().take();
        if let Some(reg) = reg {
            unsafe {
                if !reg.hotkey.is_null() {
                    let _ = UnregisterEventHotKey(reg.hotkey);
                }
                if !reg.handler.is_null() {
                    let _ = RemoveEventHandler(reg.handler);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn resolve_mac_app_bundle_recognizes_bundle_and_ignores_dev_binaries() {
        assert_eq!(
            resolve_mac_app_bundle(Path::new("/Applications/Tetra.app/Contents/MacOS/terax")),
            Some(PathBuf::from("/Applications/Tetra.app"))
        );
        assert_eq!(
            resolve_mac_app_bundle(Path::new("/Users/dev/Terrust/src-tauri/target/debug/terax")),
            None
        );
    }

    #[test]
    fn compute_dropdown_geometry_centers_horizontally_and_clamps_sizes() {
        assert_eq!(
            compute_dropdown_geometry(0, 0, 1920, 1080),
            (320, 28, 1280, 454)
        );
        assert_eq!(
            compute_dropdown_geometry(100, 50, 800, 600),
            (160, 78, 680, 300)
        );
        assert_eq!(compute_dropdown_geometry(0, 0, 400, 240), (0, 28, 400, 240));
    }
}
