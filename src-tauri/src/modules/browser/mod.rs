pub mod adblock;
pub mod credentials;
pub mod omnibox;
pub mod platform;
pub mod policy;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::webview::{NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Rect, Webview, WebviewUrl};
use terax_state::workspace::TabId;

use crate::modules::workspace::WorkspaceRegistry;
use policy::{ValidatedTarget, default_favicon_url, validate_artifact_path, validate_target};

pub const BROWSER_STATE_EVENT: &str = "terax:browser-state";
pub const BROWSER_NEW_TAB_EVENT: &str = "terax:browser-new-tab";

pub fn webview_label(tab_id: TabId) -> String {
    format!("browser-{tab_id}")
}

#[derive(Debug, Clone, Copy, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BrowserBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl BrowserBounds {
    fn sanitized(self) -> (f64, f64, f64, f64) {
        let finite = |value: f64| if value.is_finite() { value } else { 0.0 };
        let x = finite(self.x).max(0.0);
        let y = finite(self.y).max(0.0);
        let width = finite(self.width).max(1.0);
        let height = finite(self.height).max(1.0);
        (x, y, width, height)
    }

    fn is_non_empty(self) -> bool {
        self.width.is_finite()
            && self.height.is_finite()
            && self.width >= 1.0
            && self.height >= 1.0
    }

    fn into_rect(self) -> Rect {
        let (x, y, width, height) = self.sanitized();
        Rect {
            position: LogicalPosition::new(x, y).into(),
            size: LogicalSize::new(width, height).into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStateSnapshot {
    pub tab_id: TabId,
    pub url: String,
    pub title: String,
    pub favicon: Option<String>,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub devtools_open: bool,
    pub artifact_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BrowserNewTabEvent {
    url: String,
}

#[derive(Debug, Clone)]
struct BrowserEntry {
    snapshot: BrowserStateSnapshot,
    artifact_read_root: Option<PathBuf>,
}

#[derive(Default)]
pub struct BrowserState {
    entries: Mutex<HashMap<TabId, BrowserEntry>>,
}

impl BrowserState {
    fn upsert_target(&self, tab_id: TabId, target: &ValidatedTarget) -> BrowserStateSnapshot {
        let (url, title, favicon, artifact_path, read_root) = match target {
            ValidatedTarget::Web(url) => (
                url.to_string(),
                url.host_str().unwrap_or("Browser").to_owned(),
                default_favicon_url(url),
                None,
                None,
            ),
            ValidatedTarget::Artifact {
                url,
                file_path,
                read_root,
            } => {
                let name = file_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("File")
                    .to_owned();
                (
                    url.to_string(),
                    name,
                    None,
                    Some(file_path.to_string_lossy().into_owned()),
                    Some(read_root.clone()),
                )
            }
        };
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(tab_id).or_insert_with(|| BrowserEntry {
            snapshot: BrowserStateSnapshot {
                tab_id,
                url: url.clone(),
                title: title.clone(),
                favicon: favicon.clone(),
                loading: true,
                can_go_back: false,
                can_go_forward: false,
                devtools_open: false,
                artifact_path: artifact_path.clone(),
            },
            artifact_read_root: read_root.clone(),
        });
        entry.snapshot.url = url;
        entry.snapshot.title = title;
        entry.snapshot.favicon = favicon;
        entry.snapshot.loading = true;
        entry.snapshot.artifact_path = artifact_path;
        entry.artifact_read_root = read_root;
        entry.snapshot.clone()
    }

    pub fn read_root(&self, tab_id: TabId) -> Option<PathBuf> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&tab_id)
            .and_then(|entry| entry.artifact_read_root.clone())
    }

    pub fn snapshot(&self, tab_id: TabId) -> Option<BrowserStateSnapshot> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&tab_id).map(|entry| entry.snapshot.clone())
    }

    pub fn list(&self) -> Vec<BrowserStateSnapshot> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<_> = guard.values().map(|e| e.snapshot.clone()).collect();
        out.sort_by_key(|s| s.tab_id);
        out
    }

    fn update_and_emit(
        &self,
        app: &AppHandle,
        tab_id: TabId,
        update: impl FnOnce(&mut BrowserEntry),
    ) -> Option<BrowserStateSnapshot> {
        let snapshot = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&tab_id)?;
            update(entry);
            entry.snapshot.clone()
        };
        emit_state(app, &snapshot);
        Some(snapshot)
    }

    pub fn close_tab(&self, app: &AppHandle, tab_id: TabId) {
        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&tab_id);
        }
        if let Some(child) = app.get_webview(&webview_label(tab_id)) {
            let _ = child.hide();
            let _ = child.close();
        }
        if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
            adblock_state.on_tab_closed(tab_id);
        }
    }

    pub fn retain_tabs(&self, app: &AppHandle, live_tab_ids: &HashSet<TabId>) {
        let stale: Vec<TabId> = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .keys()
                .copied()
                .filter(|id| !live_tab_ids.contains(id))
                .collect()
        };
        for id in stale {
            self.close_tab(app, id);
        }
    }

    pub fn close_all(&self, app: &AppHandle) {
        let ids: Vec<TabId> = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.keys().copied().collect()
        };
        for id in ids {
            self.close_tab(app, id);
        }
    }
}

fn emit_state(app: &AppHandle, snapshot: &BrowserStateSnapshot) {
    let _ = app.emit_to("main", BROWSER_STATE_EVENT, snapshot);
}

fn require_main(webview: &Webview) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("browser control belongs to the main webview".into());
    }
    Ok(())
}

fn child_webview(app: &AppHandle, tab_id: TabId) -> Result<Webview, String> {
    app.get_webview(&webview_label(tab_id))
        .ok_or_else(|| format!("browser tab {tab_id} has no active webview"))
}

fn apply_bounds(child: &Webview, bounds: BrowserBounds, visible: bool) -> Result<(), String> {
    child.set_bounds(bounds.into_rect()).map_err(|e| e.to_string())?;
    if visible && bounds.is_non_empty() {
        child.show().map_err(|e| e.to_string())
    } else {
        child.hide().map_err(|e| e.to_string())
    }
}

async fn open_validated_target(
    webview: Webview,
    tab_id: TabId,
    target: ValidatedTarget,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<BrowserStateSnapshot, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let label = webview_label(tab_id);
    let snapshot = app.state::<BrowserState>().upsert_target(tab_id, &target);
    emit_state(&app, &snapshot);

    if let Some(existing) = app.get_webview(&label) {
        match &target {
            ValidatedTarget::Web(url) => existing.navigate(url.clone()).map_err(|e| e.to_string())?,
            ValidatedTarget::Artifact {
                file_path,
                read_root,
                ..
            } => platform::load_file_url(&existing, file_path, read_root).await?,
        }
        apply_bounds(&existing, bounds, visible)?;
        return Ok(snapshot);
    }

    let main_window = app
        .get_window("main")
        .ok_or_else(|| "main window is unavailable".to_owned())?;
    let blank = tauri::Url::parse("about:blank").map_err(|e| e.to_string())?;
    let initial_url = match &target {
        ValidatedTarget::Web(url) => WebviewUrl::External(url.clone()),
        ValidatedTarget::Artifact { .. } => WebviewUrl::External(blank),
    };

    let nav_app = app.clone();
    let title_app = app.clone();
    let load_app = app.clone();
    let new_win_app = app.clone();

    let mut builder = WebviewBuilder::new(&label, initial_url).devtools(true);
    if adblock::is_enabled_for_app(&app) {
        builder = builder.initialization_script(adblock::YOUTUBE_ADBLOCK_SCRIPT);
        if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
            adblock_state.mark_yt_script_attached(tab_id);
        }
    }
    #[cfg(target_os = "macos")]
    let builder = builder.data_store_identifier(policy::browser_data_store_id(&app.config().identifier));
    #[cfg(not(target_os = "macos"))]
    let builder = if let Ok(app_data) = app.path().app_data_dir() {
        builder.data_directory(app_data.join("browser-profile"))
    } else {
        builder
    };

    let builder = builder
        .on_navigation(move |url| {
            let root = nav_app.state::<BrowserState>().read_root(tab_id);
            policy::is_navigation_allowed(url, root.as_deref())
        })
        .on_document_title_changed(move |_child, title| {
            let trimmed = title.trim().to_owned();
            if trimmed.is_empty() {
                return;
            }
            if let Some(snapshot) = title_app
                .state::<BrowserState>()
                .update_and_emit(&title_app, tab_id, |entry| {
                    entry.snapshot.title = trimmed.clone();
                })
            {
                if let Some(history) = title_app.try_state::<omnibox::BrowserHistoryState>() {
                    omnibox::update_visit_title(&title_app, &history, &snapshot.url, &trimmed);
                }
            }
        })
        .on_page_load(move |child, payload| {
            let url = payload.url().clone();
            let event = payload.event();
            // Avoid overwriting the artifact target URL with the initial blank bootstrap load.
            if url.as_str() == "about:blank" {
                return;
            }
            if url.scheme() == "http" || url.scheme() == "https" {
                adblock::sync_page_flag(&child, adblock::is_effective_for_app(&load_app, url.as_str()));
            }
            let loading = matches!(event, PageLoadEvent::Started);
            let favicon = default_favicon_url(&url);
            let updated_url = url.to_string();
            let next_title = (url.scheme() == "file")
                .then(|| {
                    url.to_file_path()
                        .ok()
                        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                })
                .flatten();
            let updated_snapshot = load_app
                .state::<BrowserState>()
                .update_and_emit(&load_app, tab_id, |entry| {
                    entry.snapshot.url = updated_url;
                    entry.snapshot.loading = loading;
                    entry.snapshot.favicon = favicon;
                    if let Some(name) = next_title {
                        if entry.snapshot.title.is_empty() || entry.snapshot.title == "Browser" {
                            entry.snapshot.title = name;
                        }
                    }
                });
            if matches!(event, PageLoadEvent::Finished) {
                if let Some(snapshot) = updated_snapshot {
                    if snapshot.artifact_path.is_none() {
                        if let Some(history) = load_app.try_state::<omnibox::BrowserHistoryState>()
                        {
                            omnibox::record_navigation(
                                &load_app,
                                &history,
                                &snapshot.url,
                                Some(&snapshot.title),
                            );
                        }
                    }
                }
                let app_handle = load_app.clone();
                let child_handle = child.clone();
                tauri::async_runtime::spawn(async move {
                    let nav = platform::query_nav_state(&child_handle).await;
                    let devtools_open = child_handle.is_devtools_open();
                    app_handle
                        .state::<BrowserState>()
                        .update_and_emit(&app_handle, tab_id, |entry| {
                            entry.snapshot.can_go_back = nav.can_go_back;
                            entry.snapshot.can_go_forward = nav.can_go_forward;
                            entry.snapshot.loading = nav.loading;
                            entry.snapshot.devtools_open = devtools_open;
                        });
                });
            }
        })
        .on_new_window(move |url, _features| {
            if policy::validate_web_url(url.as_str()).is_ok() {
                let _ = new_win_app.emit_to(
                    "main",
                    BROWSER_NEW_TAB_EVENT,
                    BrowserNewTabEvent {
                        url: url.to_string(),
                    },
                );
            }
            NewWindowResponse::Deny
        });

    let (x, y, width, height) = bounds.sanitized();
    let child = main_window
        .add_child(
            builder,
            LogicalPosition::new(x, y),
            LogicalSize::new(width, height),
        )
        .map_err(|e| e.to_string())?;

    platform::enable_inspector(&child);
    if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
        adblock::apply_to_webview(
            &app,
            &child,
            tab_id,
            &adblock_state,
            Some(snapshot.url.as_str()),
        );
    }
    if !visible || !bounds.is_non_empty() {
        let _ = child.hide();
    }

    if let ValidatedTarget::Artifact {
        file_path,
        read_root,
        ..
    } = &target
    {
        if let Err(err) = platform::load_file_url(&child, file_path, read_root).await {
            app.state::<BrowserState>().close_tab(&app, tab_id);
            return Err(err);
        }
    }

    Ok(snapshot)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_navigate(
    webview: Webview,
    tab_id: TabId,
    url: String,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<BrowserStateSnapshot, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let target = validate_target(&url, &app.state::<WorkspaceRegistry>())?;
    let snapshot = open_validated_target(webview, tab_id, target, bounds, visible).await?;
    if snapshot.artifact_path.is_none() {
        if let Some(history) = app.try_state::<omnibox::BrowserHistoryState>() {
            omnibox::record_navigation(&app, &history, &snapshot.url, Some(&snapshot.title));
        }
    }
    Ok(snapshot)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_open_artifact(
    webview: Webview,
    tab_id: TabId,
    path: String,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<BrowserStateSnapshot, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let target = validate_artifact_path(&path, &app.state::<WorkspaceRegistry>())?;
    open_validated_target(webview, tab_id, target, bounds, visible).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_set_bounds(
    webview: Webview,
    tab_id: TabId,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<(), String> {
    require_main(&webview)?;
    let Some(child) = webview.app_handle().get_webview(&webview_label(tab_id)) else {
        return Ok(());
    };
    apply_bounds(&child, bounds, visible)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_back(webview: Webview, tab_id: TabId) -> Result<(), String> {
    require_main(&webview)?;
    let child = child_webview(webview.app_handle(), tab_id)?;
    platform::go_back(&child).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_forward(webview: Webview, tab_id: TabId) -> Result<(), String> {
    require_main(&webview)?;
    let child = child_webview(webview.app_handle(), tab_id)?;
    platform::go_forward(&child).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_reload(webview: Webview, tab_id: TabId) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let child = child_webview(&app, tab_id)?;
    // Re-load local HTML/SVG/PDF files cleanly so external disk changes always re-read from disk.
    if let Some(snapshot) = app.state::<BrowserState>().snapshot(tab_id) {
        if let Some(artifact) = snapshot.artifact_path {
            if let Ok(ValidatedTarget::Artifact {
                file_path,
                read_root,
                ..
            }) = validate_artifact_path(&artifact, &app.state::<WorkspaceRegistry>())
            {
                return platform::load_file_url(&child, &file_path, &read_root).await;
            }
        }
    }
    child.reload().map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_stop(webview: Webview, tab_id: TabId) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let child = child_webview(&app, tab_id)?;
    platform::stop_loading(&child).await?;
    app.state::<BrowserState>()
        .update_and_emit(&app, tab_id, |entry| {
            entry.snapshot.loading = false;
        });
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_find(
    webview: Webview,
    tab_id: TabId,
    query: String,
    forward: bool,
    match_case: bool,
) -> Result<(), String> {
    require_main(&webview)?;
    let child = child_webview(webview.app_handle(), tab_id)?;
    if query.is_empty() {
        return child
            .eval("var s = window.getSelection && window.getSelection(); if (s) s.removeAllRanges();")
            .map_err(|e| e.to_string());
    }
    let encoded_query = serde_json::to_string(&query).map_err(|e| e.to_string())?;
    let backwards = !forward;
    let script = format!(
        "(function(){{ if (typeof window.find === 'function') {{ window.find({encoded_query}, {match_case}, {backwards}, true, false, false, false); }} }})()"
    );
    child.eval(script).map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_find_clear(webview: Webview, tab_id: TabId) -> Result<(), String> {
    require_main(&webview)?;
    let Some(child) = webview.app_handle().get_webview(&webview_label(tab_id)) else {
        return Ok(());
    };
    child
        .eval("var s = window.getSelection && window.getSelection(); if (s) s.removeAllRanges();")
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_toggle_devtools(webview: Webview, tab_id: TabId) -> Result<bool, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let child = child_webview(&app, tab_id)?;
    let next_open = if child.is_devtools_open() {
        child.close_devtools();
        false
    } else {
        child.open_devtools();
        true
    };
    app.state::<BrowserState>()
        .update_and_emit(&app, tab_id, |entry| {
            entry.snapshot.devtools_open = next_open;
        });
    Ok(next_open)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_close(webview: Webview, tab_id: TabId) -> Result<(), String> {
    require_main(&webview)?;
    webview
        .app_handle()
        .state::<BrowserState>()
        .close_tab(webview.app_handle(), tab_id);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_state(
    webview: Webview,
    tab_id: TabId,
) -> Result<Option<BrowserStateSnapshot>, String> {
    require_main(&webview)?;
    Ok(webview
        .app_handle()
        .state::<BrowserState>()
        .snapshot(tab_id))
}
