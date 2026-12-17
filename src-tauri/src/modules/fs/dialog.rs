use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use super::{blocking, to_canon};
use crate::modules::workspace::{resolve_path, WorkspaceEnv};

static PICKER_OPEN: AtomicBool = AtomicBool::new(false);

struct PickerGuard(&'static AtomicBool);

impl PickerGuard {
    fn acquire(flag: &'static AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for PickerGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, specta::Type)]
#[serde(rename_all = "lowercase")]
pub enum PickMode {
    File,
    Folder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "lowercase")]
pub enum PathEntryKind {
    File,
    Dir,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, specta::Type)]
pub struct ClassifiedPath {
    pub path: String,
    pub kind: PathEntryKind,
}

fn classify_paths_sync(paths: &[String], workspace: &WorkspaceEnv) -> Vec<ClassifiedPath> {
    let mut seen = HashSet::new();
    let mut classified = Vec::new();
    for raw in paths {
        if raw.trim().is_empty() {
            continue;
        }
        let resolved = resolve_path(raw, workspace);
        let Ok(meta) = std::fs::metadata(&resolved) else {
            continue;
        };
        let kind = if meta.is_dir() {
            PathEntryKind::Dir
        } else if meta.is_file() {
            PathEntryKind::File
        } else {
            continue;
        };
        let normalized = if workspace.is_wsl() {
            raw.clone()
        } else {
            to_canon(std::fs::canonicalize(&resolved).unwrap_or(resolved))
        };
        if seen.insert(normalized.clone()) {
            classified.push(ClassifiedPath {
                path: normalized,
                kind,
            });
        }
    }
    classified
}

#[tauri::command]
#[specta::specta]
pub async fn fs_classify_paths(
    paths: Vec<String>,
    workspace: Option<WorkspaceEnv>,
) -> Result<Vec<ClassifiedPath>, String> {
    blocking(move || {
        Ok(classify_paths_sync(
            &paths,
            &WorkspaceEnv::from_option(workspace),
        ))
    })
    .await
}

fn sanitize_initial_dir(initial_dir: Option<String>) -> Option<String> {
    initial_dir
        .map(|dir| dir.trim().to_owned())
        .filter(|dir| !dir.is_empty() && Path::new(dir).is_dir())
}

#[tauri::command]
#[specta::specta]
pub async fn fs_pick_paths(
    app: AppHandle,
    window: tauri::WebviewWindow,
    mode: PickMode,
    initial_dir: Option<String>,
) -> Result<Vec<String>, String> {
    let Some(guard) = PickerGuard::acquire(&PICKER_OPEN) else {
        return Ok(Vec::new());
    };
    let initial_dir = sanitize_initial_dir(initial_dir);
    platform::pick_paths(app, window, mode, initial_dir, guard).await
}

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::RefCell;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel, NSWindow};
    use objc2_foundation::{NSString, NSURL};
    use tauri::AppHandle;
    use tokio::sync::oneshot;

    use super::{PickMode, PickerGuard};
    use crate::modules::fs::to_canon;

    pub async fn pick_paths(
        app: AppHandle,
        window: tauri::WebviewWindow,
        mode: PickMode,
        initial_dir: Option<String>,
        guard: PickerGuard,
    ) -> Result<Vec<String>, String> {
        let (tx, rx) = oneshot::channel::<Result<Vec<String>, String>>();
        let state = RefCell::new(Some((tx, guard)));
        app.run_on_main_thread(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                if let Some((tx, _guard)) = state.borrow_mut().take() {
                    let _ = tx.send(Err("file picker must open on the main thread".into()));
                }
                return;
            };
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(mode == PickMode::File);
            panel.setCanChooseDirectories(mode == PickMode::Folder);
            panel.setAllowsMultipleSelection(true);
            panel.setResolvesAliases(true);
            panel.setCanCreateDirectories(mode == PickMode::Folder);
            let title = if mode == PickMode::Folder {
                "Open Folder"
            } else {
                "Open File"
            };
            panel.setTitle(Some(&NSString::from_str(title)));
            panel.setPrompt(Some(&NSString::from_str("Open")));
            if let Some(dir) = initial_dir.as_deref() {
                let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(dir), true);
                panel.setDirectoryURL(Some(&url));
            }
            let panel_cb = panel.clone();
            let block = RcBlock::new(move |response: NSModalResponse| {
                let Some((tx, _guard)) = state.borrow_mut().take() else {
                    return;
                };
                if response != NSModalResponseOK {
                    let _ = tx.send(Ok(Vec::new()));
                    return;
                }
                let urls = panel_cb.URLs();
                let mut paths = Vec::new();
                for url in urls {
                    if let Some(path) = url.filePathURL().and_then(|u| u.path()) {
                        let raw = path.to_string();
                        if !raw.is_empty() {
                            paths.push(to_canon(raw));
                        }
                    }
                }
                let _ = tx.send(Ok(paths));
            });
            if let Ok(ptr) = window.ns_window() {
                if !ptr.is_null() {
                    // Tauri owns this NSWindow for the lifetime of the WebviewWindow on main thread.
                    let ns_window = unsafe { &*ptr.cast::<NSWindow>() };
                    panel.beginSheetModalForWindow_completionHandler(ns_window, &block);
                    return;
                }
            }
            panel.beginWithCompletionHandler(&block);
        })
        .map_err(|error| error.to_string())?;
        rx.await.unwrap_or_else(|_| Ok(Vec::new()))
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use gtk::prelude::*;
    use gtk::{FileChooserAction, FileChooserNative, ResponseType};
    use tauri::AppHandle;
    use tokio::sync::oneshot;

    use super::{PickMode, PickerGuard};
    use crate::modules::fs::to_canon;

    pub async fn pick_paths(
        app: AppHandle,
        _window: tauri::WebviewWindow,
        mode: PickMode,
        initial_dir: Option<String>,
        guard: PickerGuard,
    ) -> Result<Vec<String>, String> {
        let (tx, rx) = oneshot::channel::<Result<Vec<String>, String>>();
        app.run_on_main_thread(move || {
            let _guard = guard;
            let (title, action) = match mode {
                PickMode::Folder => ("Open Folder", FileChooserAction::SelectFolder),
                PickMode::File => ("Open File", FileChooserAction::Open),
            };
            let dialog = FileChooserNative::new(
                Some(title),
                gtk::Window::NONE,
                action,
                Some("Open"),
                Some("Cancel"),
            );
            dialog.set_select_multiple(true);
            if let Some(dir) = initial_dir.as_deref() {
                let _ = dialog.set_current_folder(dir);
            }
            let response = dialog.run();
            let paths = if response == ResponseType::Accept {
                dialog.filenames().into_iter().map(to_canon).collect()
            } else {
                Vec::new()
            };
            dialog.destroy();
            let _ = tx.send(Ok(paths));
        })
        .map_err(|error| error.to_string())?;
        rx.await.unwrap_or_else(|_| Ok(Vec::new()))
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use tauri::AppHandle;

    use super::{PickMode, PickerGuard};
    use crate::modules::fs::to_canon;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub async fn pick_paths(
        _app: AppHandle,
        _window: tauri::WebviewWindow,
        mode: PickMode,
        initial_dir: Option<String>,
        guard: PickerGuard,
    ) -> Result<Vec<String>, String> {
        crate::modules::fs::blocking(move || {
            let _guard = guard;
            let initial = initial_dir
                .map(|d| d.replace('\'', "''"))
                .unwrap_or_default();
            let script = match mode {
                PickMode::File => format!(
                    "Add-Type -AssemblyName System.Windows.Forms; \
                     $d = New-Object System.Windows.Forms.OpenFileDialog; \
                     $d.Multiselect = $true; \
                     $init = '{initial}'; \
                     if ($init -and (Test-Path -LiteralPath $init)) {{ $d.InitialDirectory = $init }}; \
                     if ($d.ShowDialog() -eq 'OK') {{ $d.FileNames | ForEach-Object {{ Write-Output $_ }} }}"
                ),
                PickMode::Folder => format!(
                    "Add-Type -AssemblyName System.Windows.Forms; \
                     $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
                     $init = '{initial}'; \
                     if ($init -and (Test-Path -LiteralPath $init)) {{ $d.SelectedPath = $init }}; \
                     if ($d.ShowDialog() -eq 'OK' -and $d.SelectedPath) {{ Write-Output $d.SelectedPath }}"
                ),
            };
            let output = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Ok(Vec::new());
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            Ok(stdout
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(to_canon)
                .collect())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_files_directories_symlinks_and_skips_missing() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join("folder");
        std::fs::create_dir(&subdir).unwrap();
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, b"hi").unwrap();
        let missing = dir.path().join("missing.txt");

        let mut inputs = vec![
            subdir.to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
            "   ".to_string(),
            file.to_string_lossy().into_owned(),
        ];

        #[cfg(unix)]
        {
            let link_dir = dir.path().join("dir-link");
            let link_file = dir.path().join("file-link");
            std::os::unix::fs::symlink(&subdir, &link_dir).unwrap();
            std::os::unix::fs::symlink(&file, &link_file).unwrap();
            inputs.push(link_dir.to_string_lossy().into_owned());
            inputs.push(link_file.to_string_lossy().into_owned());
        }

        let got = classify_paths_sync(&inputs, &WorkspaceEnv::Local);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].kind, PathEntryKind::Dir);
        assert_eq!(
            got[0].path,
            to_canon(std::fs::canonicalize(&subdir).unwrap())
        );
        assert_eq!(got[1].kind, PathEntryKind::File);
        assert_eq!(got[1].path, to_canon(std::fs::canonicalize(&file).unwrap()));
    }

    #[test]
    fn picker_guard_blocks_concurrent_acquisition_and_releases_on_drop() {
        static TEST_LOCK: AtomicBool = AtomicBool::new(false);
        let first = PickerGuard::acquire(&TEST_LOCK);
        assert!(first.is_some());
        assert!(PickerGuard::acquire(&TEST_LOCK).is_none());
        drop(first);
        assert!(PickerGuard::acquire(&TEST_LOCK).is_some());
    }
}
