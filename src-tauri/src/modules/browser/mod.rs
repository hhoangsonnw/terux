pub mod adblock;
pub mod automation;
pub mod credentials;
pub mod lifecycle;
pub mod omnibox;
pub mod platform;
pub mod policy;

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};
#[cfg(not(target_os = "macos"))]
use tauri::webview::{
    DownloadEvent, NewWindowResponse, PageLoadEvent, PermissionResponse, WebviewBuilder,
};
#[cfg(not(target_os = "macos"))]
use tauri::{LogicalPosition, LogicalSize, Rect, WebviewUrl};
use tauri::{AppHandle, Emitter, Manager, Runtime, State, Webview};
use terax_state::workspace::TabId;

use crate::modules::workspace::WorkspaceRegistry;
#[cfg(not(target_os = "macos"))]
use policy::{PopupOpenDisposition, classify_new_window_request};
use policy::{ValidatedTarget, default_favicon_url, validate_artifact_path, validate_target};

pub type SubTabId = u32;
pub type SubTabKey = (TabId, SubTabId);

pub const FIRST_POPUP_SUB_TAB_ID: SubTabId = 1_000_000;
pub const BROWSER_STATE_EVENT: &str = "terax:browser-state";
pub const BROWSER_SUBTAB_OPENED_EVENT: &str = "terax:browser-subtab-opened";
pub const BROWSER_SUBTAB_CLOSED_EVENT: &str = "terax:browser-subtab-closed";
pub const BROWSER_SUBTAB_SLEEP_PREVIEW_EVENT: &str = "terax:browser-subtab-sleep-preview";
pub const BROWSER_DOWNLOAD_EVENT: &str = "terax:browser-download";

static PRESSURE_RECLAIM_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LIFECYCLE_MONITOR_ONCE: std::sync::Once = std::sync::Once::new();

pub fn webview_label(tab_id: TabId, sub_tab_id: SubTabId) -> String {
    format!("browser-{tab_id}-{sub_tab_id}")
}

#[derive(Debug, Clone, Copy, Default, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BrowserBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl BrowserBounds {
    pub(crate) fn sanitized(self) -> (f64, f64, f64, f64) {
        let finite = |value: f64| if value.is_finite() { value } else { 0.0 };
        let x = finite(self.x).max(0.0);
        let y = finite(self.y).max(0.0);
        let width = finite(self.width).max(1.0);
        let height = finite(self.height).max(1.0);
        (x, y, width, height)
    }

    pub(crate) fn is_non_empty(self) -> bool {
        self.width.is_finite()
            && self.height.is_finite()
            && self.width >= 1.0
            && self.height >= 1.0
    }

    #[cfg(not(target_os = "macos"))]
    fn into_rect(self) -> Rect {
        let (x, y, width, height) = self.sanitized();
        Rect {
            position: LogicalPosition::new(x, y).into(),
            size: LogicalSize::new(width, height).into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStateSnapshot {
    pub tab_id: TabId,
    pub sub_tab_id: SubTabId,
    pub url: String,
    pub title: String,
    pub favicon: Option<String>,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub devtools_open: bool,
    pub artifact_path: Option<String>,
    pub zoom: f64,
    pub has_password_field: bool,
    pub sleeping: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSubTabOpenedEvent {
    pub tab_id: TabId,
    pub sub_tab_id: SubTabId,
    pub opener_sub_tab_id: SubTabId,
    pub url: String,
    pub title: String,
    pub native_attached: bool,
    pub snapshot: Option<BrowserStateSnapshot>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSubTabClosedEvent {
    pub tab_id: TabId,
    pub sub_tab_id: SubTabId,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSubTabSleepPreviewEvent {
    pub tab_id: TabId,
    pub sub_tab_id: SubTabId,
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDownloadEvent {
    pub id: String,
    pub tab_id: TabId,
    pub sub_tab_id: SubTabId,
    pub filename: String,
    pub path: String,
    pub status: String,
}

#[derive(Default)]
pub struct BrowserZoomState {
    hosts: Mutex<Option<HashMap<String, f64>>>,
}

#[derive(Debug, Clone)]
struct DownloadRecord {
    id: String,
    filename: String,
    path: PathBuf,
}

#[derive(Default)]
pub struct BrowserDownloadsState {
    active: Mutex<HashMap<(SubTabKey, String), DownloadRecord>>,
    seq: AtomicU64,
}

fn zoom_config_path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|err| format!("failed to locate app_data_dir: {err}"))?;
    Ok(dir.join("browser-zoom.json"))
}

fn load_zoom_map_at(path: &Path) -> Result<HashMap<String, f64>, String> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            if raw.trim().is_empty() {
                return Ok(HashMap::new());
            }
            serde_json::from_str(&raw).map_err(|err| format!("corrupt browser zoom file: {err}"))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

fn save_zoom_map_at(path: &Path, map: &HashMap<String, f64>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let payload = serde_json::to_vec_pretty(map)
        .map_err(|err| format!("failed to serialize browser zoom map: {err}"))?;
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("browser-zoom"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|err| format!("failed to create temp zoom file: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("failed to set temp zoom permissions: {err}"))?;
    }
    file.write_all(&payload)
        .and_then(|()| file.sync_all())
        .map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            format!("failed to write zoom config: {err}")
        })?;
    drop(file);
    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to finalize zoom config: {err}")
    })
}

fn zoom_for_host_in_map(map: &HashMap<String, f64>, host: &str) -> f64 {
    map.get(host).copied().map(platform::clamp_zoom).unwrap_or(1.0)
}

fn set_zoom_for_host_in_map(map: &mut HashMap<String, f64>, host: &str, zoom: f64) -> f64 {
    let clamped = platform::clamp_zoom(zoom);
    if (clamped - 1.0).abs() < 0.005 {
        map.remove(host);
        1.0
    } else {
        map.insert(host.to_string(), clamped);
        clamped
    }
}

impl BrowserZoomState {
    fn with_map<R: Runtime, T>(
        &self,
        app: &AppHandle<R>,
        persist: bool,
        f: impl FnOnce(&mut HashMap<String, f64>) -> T,
    ) -> Result<T, String> {
        let path = zoom_config_path(app)?;
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(load_zoom_map_at(&path).unwrap_or_default());
        }
        let map = guard.as_mut().expect("zoom map initialized");
        let out = f(map);
        if persist {
            save_zoom_map_at(&path, map)?;
        }
        Ok(out)
    }

    pub fn zoom_for_url<R: Runtime>(&self, app: &AppHandle<R>, url: &str) -> f64 {
        let Some(host) = adblock::normalize_host(url) else {
            return 1.0;
        };
        self.with_map(app, false, |map| zoom_for_host_in_map(map, &host))
            .unwrap_or(1.0)
    }

    pub fn set_zoom_for_url<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        url: &str,
        zoom: f64,
    ) -> Result<f64, String> {
        let Some(host) = adblock::normalize_host(url) else {
            return Ok(platform::clamp_zoom(zoom));
        };
        self.with_map(app, true, |map| set_zoom_for_host_in_map(map, &host, zoom))
    }
}

fn sanitize_download_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .collect::<String>();
    let trimmed = base.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "download".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn unique_download_path(dir: &Path, suggested_name: &str) -> PathBuf {
    let safe_name = sanitize_download_filename(suggested_name);
    let candidate = dir.join(&safe_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(&safe_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("download");
    let ext = path.extension().and_then(|e| e.to_str());

    for n in 1..1000_u32 {
        let next_name = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem} ({n}).{ext}"),
            _ => format!("{stem} ({n})"),
        };
        let next_path = dir.join(next_name);
        if !next_path.exists() {
            return next_path;
        }
    }
    dir.join(format!(
        "{stem}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    ))
}

fn default_downloads_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

impl BrowserDownloadsState {
    fn prepare_download_path(suggested_name: &str) -> (PathBuf, String) {
        let dir = default_downloads_dir();
        let _ = fs::create_dir_all(&dir);
        let target = unique_download_path(&dir, suggested_name);
        let filename = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download")
            .to_string();
        (target, filename)
    }

    pub(crate) fn has_active_for_subtab(&self, key: SubTabKey) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|(k, _)| *k == key)
    }

    pub(crate) fn begin_download_with_name(
        &self,
        key: SubTabKey,
        tracking_key: &str,
        _url: &str,
        suggested_name: &str,
    ) -> (PathBuf, BrowserDownloadEvent) {
        let (target, filename) = Self::prepare_download_path(suggested_name);
        let id = format!("dl-{}", self.seq.fetch_add(1, Ordering::Relaxed) + 1);
        let record = DownloadRecord {
            id: id.clone(),
            filename: filename.clone(),
            path: target.clone(),
        };
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((key, tracking_key.to_owned()), record);

        let event = BrowserDownloadEvent {
            id,
            tab_id: key.0,
            sub_tab_id: key.1,
            filename,
            path: target.to_string_lossy().into_owned(),
            status: "downloading".to_string(),
        };
        (target, event)
    }

    #[cfg(not(target_os = "macos"))]
    fn begin_download(
        &self,
        key: SubTabKey,
        url: &tauri::Url,
        destination: &mut PathBuf,
    ) -> BrowserDownloadEvent {
        let suggested = destination
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                url.path_segments()
                    .and_then(|mut segs| segs.next_back().filter(|s| !s.is_empty()))
            })
            .unwrap_or("download")
            .to_string();
        let tracking = url.to_string();
        let (target, event) = self.begin_download_with_name(key, &tracking, &tracking, &suggested);
        *destination = target;
        event
    }

    pub(crate) fn finish_download_by_key(
        &self,
        key: SubTabKey,
        tracking_key: &str,
        reported_path: Option<PathBuf>,
        success: bool,
    ) -> BrowserDownloadEvent {
        let existing = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(key, tracking_key.to_owned()));
        let (id, filename, path) = match existing {
            Some(rec) => (
                rec.id,
                rec.filename,
                rec.path.to_string_lossy().into_owned(),
            ),
            None => {
                let p = reported_path.unwrap_or_default();
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("download")
                    .to_string();
                (
                    format!("dl-{}", self.seq.fetch_add(1, Ordering::Relaxed) + 1),
                    name,
                    p.to_string_lossy().into_owned(),
                )
            }
        };
        BrowserDownloadEvent {
            id,
            tab_id: key.0,
            sub_tab_id: key.1,
            filename,
            path,
            status: if success {
                "completed".to_string()
            } else {
                "failed".to_string()
            },
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn finish_download(
        &self,
        key: SubTabKey,
        url: &tauri::Url,
        reported_path: Option<PathBuf>,
        success: bool,
    ) -> BrowserDownloadEvent {
        self.finish_download_by_key(key, &url.to_string(), reported_path, success)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BrowserEntry {
    pub(crate) snapshot: BrowserStateSnapshot,
    artifact_read_root: Option<PathBuf>,
    visible: bool,
    hidden_since: Option<Instant>,
    last_active_at: Instant,
    last_bounds: Option<BrowserBounds>,
    is_popup_related: bool,
    opener_sub_tab_id: Option<SubTabId>,
    saved_scroll: Option<(f64, f64)>,
}

pub struct BrowserState {
    entries: Mutex<HashMap<SubTabKey, BrowserEntry>>,
    next_popup_sub_tab_id: AtomicU32,
    transitioning: Mutex<HashSet<SubTabKey>>,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            next_popup_sub_tab_id: AtomicU32::new(FIRST_POPUP_SUB_TAB_ID),
            transitioning: Mutex::new(HashSet::new()),
        }
    }
}

impl BrowserState {
    pub fn alloc_popup_sub_tab_id(&self) -> SubTabId {
        self.next_popup_sub_tab_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn upsert_popup_initial(
        &self,
        key: SubTabKey,
        opener_sub_tab_id: SubTabId,
        raw_url: &str,
        initial_zoom: f64,
        visible: bool,
    ) -> BrowserStateSnapshot {
        let (url, title, favicon) = match tauri::Url::parse(raw_url.trim()) {
            Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => {
                let title = parsed
                    .host_str()
                    .filter(|h| !h.is_empty())
                    .unwrap_or("Popup")
                    .to_owned();
                let favicon = default_favicon_url(&parsed);
                (parsed.to_string(), title, favicon)
            }
            _ => (String::new(), "Popup".to_owned(), None),
        };
        let clamped_zoom = platform::clamp_zoom(initial_zoom);
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(key).or_insert_with(|| BrowserEntry {
            snapshot: BrowserStateSnapshot {
                tab_id: key.0,
                sub_tab_id: key.1,
                url: url.clone(),
                title: title.clone(),
                favicon: favicon.clone(),
                loading: true,
                can_go_back: false,
                can_go_forward: false,
                devtools_open: false,
                artifact_path: None,
                zoom: clamped_zoom,
                has_password_field: false,
                sleeping: false,
            },
            artifact_read_root: None,
            visible,
            hidden_since: (!visible).then_some(now),
            last_active_at: now,
            last_bounds: None,
            is_popup_related: true,
            opener_sub_tab_id: Some(opener_sub_tab_id),
            saved_scroll: None,
        });
        entry.snapshot.url = url;
        entry.snapshot.title = title;
        entry.snapshot.favicon = favicon;
        entry.snapshot.loading = true;
        entry.snapshot.artifact_path = None;
        entry.snapshot.zoom = clamped_zoom;
        entry.snapshot.has_password_field = false;
        entry.snapshot.sleeping = false;
        entry.artifact_read_root = None;
        entry.visible = visible;
        entry.hidden_since = (!visible).then_some(now);
        entry.last_active_at = now;
        entry.is_popup_related = true;
        entry.opener_sub_tab_id = Some(opener_sub_tab_id);
        entry.saved_scroll = None;
        entry.snapshot.clone()
    }

    fn upsert_target(
        &self,
        key: SubTabKey,
        target: &ValidatedTarget,
        initial_zoom: f64,
        bounds: BrowserBounds,
        visible: bool,
    ) -> BrowserStateSnapshot {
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
        let clamped_zoom = platform::clamp_zoom(initial_zoom);
        let now = Instant::now();
        let show = visible && bounds.is_non_empty();
        let bounds_opt = bounds.is_non_empty().then_some(bounds);
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(key).or_insert_with(|| BrowserEntry {
            snapshot: BrowserStateSnapshot {
                tab_id: key.0,
                sub_tab_id: key.1,
                url: url.clone(),
                title: title.clone(),
                favicon: favicon.clone(),
                loading: true,
                can_go_back: false,
                can_go_forward: false,
                devtools_open: false,
                artifact_path: artifact_path.clone(),
                zoom: clamped_zoom,
                has_password_field: false,
                sleeping: false,
            },
            artifact_read_root: read_root.clone(),
            visible: show,
            hidden_since: (!show).then_some(now),
            last_active_at: now,
            last_bounds: bounds_opt,
            is_popup_related: false,
            opener_sub_tab_id: None,
            saved_scroll: None,
        });
        entry.snapshot.url = url;
        entry.snapshot.title = title;
        entry.snapshot.favicon = favicon;
        entry.snapshot.loading = true;
        entry.snapshot.artifact_path = artifact_path;
        entry.snapshot.zoom = clamped_zoom;
        entry.snapshot.has_password_field = false;
        entry.snapshot.sleeping = false;
        entry.artifact_read_root = read_root;
        entry.visible = show;
        entry.hidden_since = (!show).then_some(now);
        entry.last_active_at = now;
        if bounds_opt.is_some() {
            entry.last_bounds = bounds_opt;
        }
        entry.saved_scroll = None;
        entry.snapshot.clone()
    }

    pub fn read_root(&self, key: SubTabKey) -> Option<PathBuf> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&key)
            .and_then(|entry| entry.artifact_read_root.clone())
    }

    pub fn snapshot(&self, key: SubTabKey) -> Option<BrowserStateSnapshot> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key).map(|entry| entry.snapshot.clone())
    }

    pub fn list(&self) -> Vec<BrowserStateSnapshot> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<_> = guard.values().map(|e| e.snapshot.clone()).collect();
        out.sort_by_key(|s| (s.tab_id, s.sub_tab_id));
        out
    }

    pub(crate) fn resolve_target_subtab(
        &self,
        tab_id: Option<TabId>,
        sub_tab_id: Option<SubTabId>,
        active_browser_tab: Option<TabId>,
    ) -> Option<SubTabKey> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match (tab_id, sub_tab_id) {
            (Some(t), Some(s)) => guard.contains_key(&(t, s)).then_some((t, s)),
            (Some(t), None) => {
                if let Some((&k, _)) = guard
                    .iter()
                    .filter(|(k, e)| k.0 == t && e.visible)
                    .max_by(|(ka, ea), (kb, eb)| {
                        ea.last_active_at
                            .cmp(&eb.last_active_at)
                            .then_with(|| kb.1.cmp(&ka.1))
                    })
                {
                    return Some(k);
                }
                if guard.contains_key(&(t, 1)) {
                    return Some((t, 1));
                }
                guard.keys().copied().filter(|k| k.0 == t).min_by_key(|k| k.1)
            }
            (None, Some(s)) => {
                if let Some(t) = active_browser_tab {
                    if guard.contains_key(&(t, s)) {
                        return Some((t, s));
                    }
                }
                let matches: Vec<SubTabKey> = guard
                    .keys()
                    .copied()
                    .filter(|k| k.1 == s)
                    .collect();
                (matches.len() == 1).then(|| matches[0])
            }
            (None, None) => {
                if let Some((&k, _)) = guard
                    .iter()
                    .filter(|(_, e)| e.visible)
                    .max_by(|(ka, ea), (kb, eb)| {
                        let a_active = active_browser_tab == Some(ka.0);
                        let b_active = active_browser_tab == Some(kb.0);
                        a_active
                            .cmp(&b_active)
                            .then_with(|| ea.last_active_at.cmp(&eb.last_active_at))
                    })
                {
                    return Some(k);
                }
                if let Some(t) = active_browser_tab {
                    if guard.contains_key(&(t, 1)) {
                        return Some((t, 1));
                    }
                    if let Some(k) = guard.keys().copied().filter(|k| k.0 == t).min_by_key(|k| k.1)
                    {
                        return Some(k);
                    }
                }
                guard
                    .iter()
                    .max_by_key(|(_, e)| e.last_active_at)
                    .map(|(&k, _)| k)
            }
        }
    }

    pub fn is_sleeping(&self, key: SubTabKey) -> bool {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key).is_some_and(|e| e.snapshot.sleeping)
    }

    pub fn is_visible(&self, key: SubTabKey) -> bool {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key).is_some_and(|e| e.visible)
    }

    pub fn last_bounds(&self, key: SubTabKey) -> Option<BrowserBounds> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key).and_then(|e| e.last_bounds)
    }

    pub fn mark_hidden(&self, key: SubTabKey) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            if entry.visible || entry.hidden_since.is_none() {
                entry.hidden_since = Some(Instant::now());
            }
            entry.visible = false;
        }
    }

    pub fn set_visibility(&self, key: SubTabKey, visible: bool, bounds: BrowserBounds) {
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            if bounds.is_non_empty() {
                entry.last_bounds = Some(bounds);
            }
            if visible {
                entry.visible = true;
                entry.hidden_since = None;
                entry.last_active_at = now;
            } else {
                if entry.visible || entry.hidden_since.is_none() {
                    entry.hidden_since = Some(now);
                }
                entry.visible = false;
            }
        }
    }

    pub fn update_bounds_only(&self, key: SubTabKey, bounds: BrowserBounds) {
        if !bounds.is_non_empty() {
            return;
        }
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            entry.last_bounds = Some(bounds);
        }
    }

    pub(crate) fn take_saved_scroll(&self, key: SubTabKey) -> Option<(f64, f64)> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get_mut(&key).and_then(|e| e.saved_scroll.take())
    }

    pub(crate) fn begin_transition(&self, key: SubTabKey) -> bool {
        self.transitioning
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key)
    }

    pub(crate) fn end_transition(&self, key: SubTabKey) {
        self.transitioning
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    fn is_transitioning(&self, key: SubTabKey) -> bool {
        self.transitioning
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&key)
    }

    pub(crate) fn mark_sleeping(
        &self,
        key: SubTabKey,
        scroll: Option<(f64, f64)>,
    ) -> Option<BrowserStateSnapshot> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(&key)?;
        entry.snapshot.sleeping = true;
        entry.snapshot.loading = false;
        entry.visible = false;
        if entry.hidden_since.is_none() {
            entry.hidden_since = Some(Instant::now());
        }
        entry.saved_scroll = scroll;
        Some(entry.snapshot.clone())
    }

    fn mark_waking(
        &self,
        key: SubTabKey,
        visible: bool,
    ) -> Option<(BrowserStateSnapshot, Option<PathBuf>, Option<BrowserBounds>)> {
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(&key)?;
        entry.snapshot.sleeping = false;
        entry.snapshot.loading = true;
        entry.visible = visible;
        if visible {
            entry.hidden_since = None;
            entry.last_active_at = now;
        } else if entry.hidden_since.is_none() {
            entry.hidden_since = Some(now);
        }
        Some((
            entry.snapshot.clone(),
            entry.artifact_read_root.clone(),
            entry.last_bounds,
        ))
    }

    pub(crate) fn collect_sleep_candidates(
        &self,
        downloads: &BrowserDownloadsState,
        now: Instant,
    ) -> Vec<lifecycle::SleepCandidate> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let active_popup_openers: HashSet<SubTabKey> = guard
            .iter()
            .filter_map(|(&key, entry)| {
                (!entry.snapshot.sleeping)
                    .then_some(entry.opener_sub_tab_id)
                    .flatten()
                    .map(|opener| (key.0, opener))
            })
            .collect();

        guard
            .iter()
            .map(|(&key, entry)| {
                let has_restorable_url = !entry.snapshot.url.is_empty()
                    && entry.snapshot.url != "about:blank";
                lifecycle::SleepCandidate {
                    key,
                    visible: entry.visible,
                    sleeping: entry.snapshot.sleeping,
                    has_restorable_url,
                    devtools_open: entry.snapshot.devtools_open,
                    is_popup_related: entry.is_popup_related,
                    has_live_popup_child: active_popup_openers.contains(&key),
                    has_active_download: downloads.has_active_for_subtab(key),
                    hidden_for: entry
                        .hidden_since
                        .and_then(|since| now.checked_duration_since(since)),
                    last_active_at: entry.last_active_at,
                }
            })
            .collect()
    }

    pub(crate) fn update_and_emit(
        &self,
        app: &AppHandle,
        key: SubTabKey,
        update: impl FnOnce(&mut BrowserEntry),
    ) -> Option<BrowserStateSnapshot> {
        let (snapshot, changed) = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&key)?;
            let prev = entry.snapshot.clone();
            update(entry);
            let changed = entry.snapshot != prev;
            (entry.snapshot.clone(), changed)
        };
        if changed {
            emit_state(app, &snapshot);
        }
        Some(snapshot)
    }

    pub fn close_subtab(&self, app: &AppHandle, key: SubTabKey) {
        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(child) = app.get_webview(&webview_label(key.0, key.1)) {
            let _ = child.hide();
            let _ = child.close();
        }
        platform::close_native_webview(app, key);
        platform::discard_sleeping_state(app, key);
        if let Some(creds_state) = app.try_state::<credentials::BrowserCredentialsState>() {
            creds_state.clear_pending_for_subtab(key);
        }
        if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
            adblock_state.on_subtab_closed(key);
        }
    }

    pub fn close_tab(&self, app: &AppHandle, tab_id: TabId) {
        let keys: Vec<SubTabKey> = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .keys()
                .copied()
                .filter(|k| k.0 == tab_id)
                .collect()
        };
        for key in keys {
            self.close_subtab(app, key);
        }
    }

    pub fn retain_tabs(&self, app: &AppHandle, live_tab_ids: &HashSet<TabId>) {
        let stale: Vec<SubTabKey> = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .keys()
                .copied()
                .filter(|k| !live_tab_ids.contains(&k.0))
                .collect()
        };
        for key in stale {
            self.close_subtab(app, key);
        }
    }

    pub fn close_all(&self, app: &AppHandle) {
        let keys: Vec<SubTabKey> = {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.keys().copied().collect()
        };
        for key in keys {
            self.close_subtab(app, key);
        }
    }
}

pub(crate) fn emit_state(app: &AppHandle, snapshot: &BrowserStateSnapshot) {
    let _ = app.emit_to("main", BROWSER_STATE_EVENT, snapshot);
}

fn require_main(webview: &Webview) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("browser control belongs to the main webview".into());
    }
    Ok(())
}

struct TransitionGuard<'a>(&'a AppHandle, SubTabKey);

impl Drop for TransitionGuard<'_> {
    fn drop(&mut self) {
        self.0.state::<BrowserState>().end_transition(self.1);
    }
}

#[cfg(not(target_os = "macos"))]
fn apply_bounds(child: &Webview, bounds: BrowserBounds, visible: bool) -> Result<(), String> {
    child.set_bounds(bounds.into_rect()).map_err(|e| e.to_string())?;
    if visible && bounds.is_non_empty() {
        child.show().map_err(|e| e.to_string())
    } else {
        child.hide().map_err(|e| e.to_string())
    }
}

async fn sleep_subtab_if_eligible(app: &AppHandle, key: SubTabKey) -> bool {
    let browser_state = app.state::<BrowserState>();
    if !browser_state.begin_transition(key) {
        return false;
    }
    let _guard = TransitionGuard(app, key);

    let Some(downloads) = app.try_state::<BrowserDownloadsState>() else {
        return false;
    };
    let still_eligible = browser_state
        .collect_sleep_candidates(&downloads, Instant::now())
        .into_iter()
        .find(|c| c.key == key)
        .is_some_and(|c| lifecycle::is_base_sleep_eligible(&c));
    if !still_eligible {
        return false;
    }

    let media = platform::probe_live_media_flags(app, key).await;
    if !lifecycle::is_live_media_sleep_safe(media) {
        return false;
    }

    let scroll = platform::read_scroll_position(app, key).await;
    let preview = platform::capture_compact_sleep_thumbnail(app, key).await;

    if browser_state.is_visible(key) || browser_state.is_sleeping(key) {
        return false;
    }
    if !platform::sleep_native_webview(app, key).await {
        return false;
    }
    if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
        adblock_state.on_subtab_closed(key);
    }

    if let Some(snapshot) = browser_state.mark_sleeping(key, scroll) {
        let _ = app.emit_to(
            "main",
            BROWSER_SUBTAB_SLEEP_PREVIEW_EVENT,
            BrowserSubTabSleepPreviewEvent {
                tab_id: key.0,
                sub_tab_id: key.1,
                preview,
            },
        );
        emit_state(app, &snapshot);
        true
    } else {
        false
    }
}

async fn wake_sleeping_subtab(
    app: &AppHandle,
    key: SubTabKey,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<(), String> {
    let browser_state = app.state::<BrowserState>();
    for _ in 0..20 {
        if !browser_state.is_transitioning(key) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    if !browser_state.begin_transition(key) {
        return Ok(());
    }
    let _guard = TransitionGuard(app, key);

    if platform::has_native_webview(key) {
        browser_state.update_and_emit(app, key, |entry| {
            entry.snapshot.sleeping = false;
        });
        return platform::set_native_bounds(app, key, bounds, visible, true);
    }
    let Some((snap, _read_root, last_bounds)) = browser_state.mark_waking(key, visible) else {
        return Ok(());
    };
    let effective_bounds = if bounds.is_non_empty() {
        bounds
    } else {
        last_bounds.unwrap_or_default()
    };
    let target = if let Some(ref artifact) = snap.artifact_path {
        validate_artifact_path(artifact, &app.state::<WorkspaceRegistry>())?
    } else {
        validate_target(&snap.url, &app.state::<WorkspaceRegistry>())?
    };

    emit_state(app, &snap);

    #[cfg(target_os = "macos")]
    {
        if let Err(err) = platform::create_native_webview(
            app,
            key,
            &target,
            snap.zoom,
            effective_bounds,
            visible,
            true,
        )
        .await
        {
            browser_state.update_and_emit(app, key, |entry| {
                entry.snapshot.loading = false;
                entry.snapshot.sleeping = false;
            });
            return Err(err);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (&target, effective_bounds);
    }
    Ok(())
}

async fn ensure_awake_if_sleeping(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
    let browser_state = app.state::<BrowserState>();
    if browser_state.is_sleeping(key) {
        let bounds = browser_state.last_bounds(key).unwrap_or_default();
        wake_sleeping_subtab(app, key, bounds, true).await?;
    }
    Ok(())
}

pub(crate) async fn ensure_awake_control(app: &AppHandle, key: SubTabKey) -> Result<(), String> {
    ensure_awake_if_sleeping(app, key).await
}

pub(crate) async fn navigate_control(
    app: &AppHandle,
    key: SubTabKey,
    target: ValidatedTarget,
) -> Result<BrowserStateSnapshot, String> {
    let browser_state = app.state::<BrowserState>();
    if browser_state.snapshot(key).is_none() {
        return Err(format!(
            "browser tab {} sub-tab {} not found",
            key.0, key.1
        ));
    }
    credentials::wk_cookies::sanitize_cookie_store_once(app).await;
    let target_url_str = match &target {
        ValidatedTarget::Web(url) => url.as_str(),
        ValidatedTarget::Artifact { url, .. } => url.as_str(),
    };
    let initial_zoom = app
        .try_state::<BrowserZoomState>()
        .map_or(1.0, |zs| zs.zoom_for_url(app, target_url_str));
    let bounds = browser_state.last_bounds(key).unwrap_or_default();
    let visible = browser_state.is_visible(key);
    let snapshot = browser_state.upsert_target(key, &target, initial_zoom, bounds, visible);
    emit_state(app, &snapshot);

    #[cfg(target_os = "macos")]
    {
        platform::discard_sleeping_state(app, key);
        if platform::has_native_webview(key) {
            platform::navigate_native(app, key, &target, initial_zoom, bounds, visible).await?;
        } else {
            platform::create_native_webview(app, key, &target, initial_zoom, bounds, visible, false)
                .await?;
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(existing) = app.get_webview(&webview_label(key.0, key.1)) {
            match &target {
                ValidatedTarget::Web(url) => {
                    existing.navigate(url.clone()).map_err(|e| e.to_string())?;
                }
                ValidatedTarget::Artifact {
                    file_path,
                    read_root,
                    ..
                } => platform::load_file_url(app, key, file_path, read_root).await?,
            }
            let _ = platform::set_page_zoom(app, key, initial_zoom).await;
        }
    }

    if snapshot.artifact_path.is_none() {
        if let Some(history) = app.try_state::<omnibox::BrowserHistoryState>() {
            omnibox::record_navigation(app, &history, &snapshot.url, Some(&snapshot.title));
        }
    }
    Ok(snapshot)
}

pub(crate) async fn nav_action_control(
    app: &AppHandle,
    key: SubTabKey,
    action: &str,
) -> Result<(), String> {
    match action {
        "back" => {
            ensure_awake_if_sleeping(app, key).await?;
            platform::go_back(app, key).await
        }
        "forward" => {
            ensure_awake_if_sleeping(app, key).await?;
            platform::go_forward(app, key).await
        }
        "reload" => {
            if app.state::<BrowserState>().is_sleeping(key) {
                let bounds = app
                    .state::<BrowserState>()
                    .last_bounds(key)
                    .unwrap_or_default();
                return wake_sleeping_subtab(app, key, bounds, true).await;
            }
            if let Some(snapshot) = app.state::<BrowserState>().snapshot(key) {
                if let Some(artifact) = snapshot.artifact_path {
                    if let Ok(ValidatedTarget::Artifact {
                        file_path,
                        read_root,
                        ..
                    }) = validate_artifact_path(&artifact, &app.state::<WorkspaceRegistry>())
                    {
                        return platform::load_file_url(app, key, &file_path, &read_root).await;
                    }
                }
            }
            platform::reload(app, key).await
        }
        "stop" => {
            platform::stop_loading(app, key).await?;
            app.state::<BrowserState>()
                .update_and_emit(app, key, |entry| {
                    entry.snapshot.loading = false;
                });
            Ok(())
        }
        _ => Err(format!("unsupported browser navigation action '{action}'")),
    }
}

pub(crate) async fn handle_terminated_hidden_subtab(app: &AppHandle, key: SubTabKey) {
    let browser_state = app.state::<BrowserState>();
    if !browser_state.begin_transition(key) {
        return;
    }
    let _guard = TransitionGuard(app, key);
    platform::close_native_webview(app, key);
    if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
        adblock_state.on_subtab_closed(key);
    }
    platform::discard_sleeping_state(app, key);
    if let Some(snap) = browser_state.mark_sleeping(key, None) {
        emit_state(app, &snap);
    }
}

async fn reclaim_idle_tabs(app: &AppHandle, idle_after: std::time::Duration) {
    let Some(browser_state) = app.try_state::<BrowserState>() else {
        return;
    };
    let Some(downloads) = app.try_state::<BrowserDownloadsState>() else {
        return;
    };
    let candidates = browser_state.collect_sleep_candidates(&downloads, Instant::now());
    let keys = lifecycle::select_idle_sleep_keys(&candidates, idle_after);
    for key in keys {
        let _ = sleep_subtab_if_eligible(app, key).await;
    }
}

async fn reclaim_under_pressure(app: &AppHandle, level: lifecycle::MemoryPressureLevel) {
    let Some(browser_state) = app.try_state::<BrowserState>() else {
        return;
    };
    let Some(downloads) = app.try_state::<BrowserDownloadsState>() else {
        return;
    };
    let candidates = browser_state.collect_sleep_candidates(&downloads, Instant::now());
    let keys = lifecycle::select_pressure_sleep_keys(
        &candidates,
        level,
        lifecycle::WARN_PRESSURE_MIN_HIDDEN,
    );
    for key in keys {
        let _ = sleep_subtab_if_eligible(app, key).await;
    }
}

/// Start periodic idle-tab reaper (10m default) and macOS GCD memory-pressure reclamation.
pub fn start_lifecycle_monitor(app: AppHandle) {
    LIFECYCLE_MONITOR_ONCE.call_once(|| {
        omnibox::preload_history(&app);
        let idle_after = lifecycle::configured_idle_sleep_after();
        let poll_interval = lifecycle::resolve_reaper_poll_interval(idle_after);
        let reaper_app = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(poll_interval).await;
                reclaim_idle_tabs(&reaper_app, idle_after).await;
            }
        });

        let pressure_app = app;
        platform::install_memory_pressure_monitor(move |level| {
            if PRESSURE_RECLAIM_IN_FLIGHT.swap(true, Ordering::AcqRel) {
                return;
            }
            let app_clone = pressure_app.clone();
            tauri::async_runtime::spawn(async move {
                reclaim_under_pressure(&app_clone, level).await;
                PRESSURE_RECLAIM_IN_FLIGHT.store(false, Ordering::Release);
            });
        });
    });
}

async fn open_validated_target(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
    target: ValidatedTarget,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<BrowserStateSnapshot, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let key = (tab_id, sub_tab_id);
    // Auto-heal any legacy leading-dot host cookie collisions once before loading pages.
    credentials::wk_cookies::sanitize_cookie_store_once(&app).await;
    let target_url_str = match &target {
        ValidatedTarget::Web(url) => url.as_str(),
        ValidatedTarget::Artifact { url, .. } => url.as_str(),
    };
    let initial_zoom = app
        .try_state::<BrowserZoomState>()
        .map_or(1.0, |zs| zs.zoom_for_url(&app, target_url_str));
    let snapshot = app
        .state::<BrowserState>()
        .upsert_target(key, &target, initial_zoom, bounds, visible);
    emit_state(&app, &snapshot);

    #[cfg(target_os = "macos")]
    {
        if platform::has_native_webview(key) {
            platform::navigate_native(&app, key, &target, initial_zoom, bounds, visible).await?;
            return Ok(snapshot);
        }
        platform::discard_sleeping_state(&app, key);
        platform::create_native_webview(&app, key, &target, initial_zoom, bounds, visible, false)
            .await?;
        Ok(snapshot)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let label = webview_label(tab_id, sub_tab_id);
        if let Some(existing) = app.get_webview(&label) {
            match &target {
                ValidatedTarget::Web(url) => {
                    existing.navigate(url.clone()).map_err(|e| e.to_string())?
                }
                ValidatedTarget::Artifact {
                    file_path,
                    read_root,
                    ..
                } => platform::load_file_url(&app, key, file_path, read_root).await?,
            }
            let _ = platform::set_page_zoom(&app, key, initial_zoom).await;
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
        let dl_app = app.clone();

        let mut builder = WebviewBuilder::new(&label, initial_url)
            .devtools(true)
            .user_agent(policy::SAFARI_MACOS_USER_AGENT);
        if adblock::is_enabled_for_app(&app) {
            builder = builder.initialization_script(adblock::YOUTUBE_ADBLOCK_SCRIPT);
            if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
                adblock_state.mark_yt_script_attached(key);
            }
        }
        let builder = if let Ok(app_data) = app.path().app_data_dir() {
            builder.data_directory(app_data.join("browser-profile"))
        } else {
            builder
        };

        let builder = builder
            .on_navigation(move |url| {
                let root = nav_app.state::<BrowserState>().read_root(key);
                policy::is_navigation_allowed(url, root.as_deref())
            })
            .on_document_title_changed(move |_child, title| {
                let trimmed = title.trim().to_owned();
                if trimmed.is_empty() {
                    return;
                }
                if let Some(snapshot) = title_app
                    .state::<BrowserState>()
                    .update_and_emit(&title_app, key, |entry| {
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
                    adblock::sync_page_flag_for_subtab(
                        &load_app,
                        key,
                        adblock::is_effective_for_app(&load_app, url.as_str()),
                    );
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
                let host_zoom = load_app
                    .try_state::<BrowserZoomState>()
                    .map_or(1.0, |zs| zs.zoom_for_url(&load_app, &updated_url));
                let updated_snapshot = load_app
                    .state::<BrowserState>()
                    .update_and_emit(&load_app, key, |entry| {
                        entry.snapshot.url = updated_url;
                        entry.snapshot.loading = loading;
                        entry.snapshot.favicon = favicon;
                        entry.snapshot.zoom = host_zoom;
                        if loading {
                            entry.snapshot.has_password_field = false;
                        }
                        if let Some(name) = next_title {
                            if entry.snapshot.title.is_empty() || entry.snapshot.title == "Browser"
                            {
                                entry.snapshot.title = name;
                            }
                        }
                    });
                if matches!(event, PageLoadEvent::Finished) {
                    if let Some(snapshot) = updated_snapshot {
                        if snapshot.artifact_path.is_none() {
                            if let Some(history) =
                                load_app.try_state::<omnibox::BrowserHistoryState>()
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
                        let _ = platform::set_page_zoom(&app_handle, key, host_zoom).await;
                        let nav = platform::query_nav_state(&app_handle, key).await;
                        let has_password_field =
                            platform::detect_password_field(&app_handle, key).await;
                        let devtools_open = child_handle.is_devtools_open();
                        app_handle
                            .state::<BrowserState>()
                            .update_and_emit(&app_handle, key, |entry| {
                                entry.snapshot.can_go_back = nav.can_go_back;
                                entry.snapshot.can_go_forward = nav.can_go_forward;
                                entry.snapshot.loading = nav.loading;
                                entry.snapshot.devtools_open = devtools_open;
                                entry.snapshot.zoom = host_zoom;
                                entry.snapshot.has_password_field = has_password_field;
                            });
                    });
                }
            })
            .on_permission_request(|_wv, _kind| PermissionResponse::Default)
            .on_new_window(move |url, features| {
                let has_size = features.size().is_some();
                let nav_type = if has_size { -1 } else { 0 };
                let target_url =
                    match classify_new_window_request(url.as_str(), nav_type, has_size) {
                        PopupOpenDisposition::Deny => return NewWindowResponse::Deny,
                        PopupOpenDisposition::RelatedSubTab => url.to_string(),
                        PopupOpenDisposition::StandaloneSubTab(parsed) => parsed.to_string(),
                    };
                let new_sub_tab_id = new_win_app
                    .state::<BrowserState>()
                    .alloc_popup_sub_tab_id();
                let title = url
                    .host_str()
                    .filter(|h| !h.is_empty())
                    .unwrap_or("New Tab")
                    .to_owned();
                let _ = new_win_app.emit_to(
                    "main",
                    BROWSER_SUBTAB_OPENED_EVENT,
                    BrowserSubTabOpenedEvent {
                        tab_id: key.0,
                        sub_tab_id: new_sub_tab_id,
                        opener_sub_tab_id: key.1,
                        url: target_url,
                        title,
                        native_attached: false,
                        snapshot: None,
                    },
                );
                NewWindowResponse::Deny
            })
            .on_download(move |_child, event| {
                let Some(dl_state) = dl_app.try_state::<BrowserDownloadsState>() else {
                    return false;
                };
                match event {
                    DownloadEvent::Requested { url, destination } => {
                        let payload = dl_state.begin_download(key, &url, destination);
                        let _ = dl_app.emit_to("main", BROWSER_DOWNLOAD_EVENT, payload);
                        true
                    }
                    DownloadEvent::Finished { url, path, success } => {
                        let payload = dl_state.finish_download(key, &url, path, success);
                        let _ = dl_app.emit_to("main", BROWSER_DOWNLOAD_EVENT, payload);
                        true
                    }
                    _ => true,
                }
            });

        let (x, y, width, height) = bounds.sanitized();
        let child = main_window
            .add_child(
                builder,
                LogicalPosition::new(x, y),
                LogicalSize::new(width, height),
            )
            .map_err(|e| e.to_string())?;

        if let Some(adblock_state) = app.try_state::<adblock::BrowserAdblockState>() {
            adblock::apply_to_subtab(&app, key, &adblock_state, Some(snapshot.url.as_str()));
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
            if let Err(err) = platform::load_file_url(&app, key, file_path, read_root).await {
                app.state::<BrowserState>().close_subtab(&app, key);
                return Err(err);
            }
        }

        Ok(snapshot)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn browser_navigate(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
    url: String,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<BrowserStateSnapshot, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let target = validate_target(&url, &app.state::<WorkspaceRegistry>())?;
    let snapshot =
        open_validated_target(webview, tab_id, sub_tab_id, target, bounds, visible).await?;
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
    sub_tab_id: SubTabId,
    path: String,
    bounds: BrowserBounds,
    visible: bool,
) -> Result<BrowserStateSnapshot, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let target = validate_artifact_path(&path, &app.state::<WorkspaceRegistry>())?;
    open_validated_target(webview, tab_id, sub_tab_id, target, bounds, visible).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_set_bounds(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
    bounds: BrowserBounds,
    visible: bool,
    occluded: Option<bool>,
) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle();
    let key = (tab_id, sub_tab_id);
    let show = visible && bounds.is_non_empty();
    let is_occluded = !show && occluded.unwrap_or(false);
    let browser_state = app.state::<BrowserState>();
    if show {
        browser_state.set_visibility(key, true, bounds);
        if browser_state.is_sleeping(key) {
            return wake_sleeping_subtab(app, key, bounds, true).await;
        }
    } else if is_occluded {
        browser_state.update_bounds_only(key, bounds);
    } else {
        browser_state.set_visibility(key, false, bounds);
    }
    if platform::has_native_webview(key) {
        return platform::set_native_bounds(app, key, bounds, show, !is_occluded);
    }
    #[cfg(not(target_os = "macos"))]
    if let Some(child) = app.get_webview(&webview_label(tab_id, sub_tab_id)) {
        return apply_bounds(&child, bounds, visible);
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_back(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let key = (tab_id, sub_tab_id);
    ensure_awake_if_sleeping(&app, key).await?;
    platform::go_back(&app, key).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_forward(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let key = (tab_id, sub_tab_id);
    ensure_awake_if_sleeping(&app, key).await?;
    platform::go_forward(&app, key).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_reload(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let key = (tab_id, sub_tab_id);
    if app.state::<BrowserState>().is_sleeping(key) {
        let bounds = app
            .state::<BrowserState>()
            .last_bounds(key)
            .unwrap_or_default();
        return wake_sleeping_subtab(&app, key, bounds, true).await;
    }
    // Re-load local HTML/SVG/PDF files cleanly so external disk changes always re-read from disk.
    if let Some(snapshot) = app.state::<BrowserState>().snapshot(key) {
        if let Some(artifact) = snapshot.artifact_path {
            if let Ok(ValidatedTarget::Artifact {
                file_path,
                read_root,
                ..
            }) = validate_artifact_path(&artifact, &app.state::<WorkspaceRegistry>())
            {
                return platform::load_file_url(&app, key, &file_path, &read_root).await;
            }
        }
    }
    platform::reload(&app, key).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_stop(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let key = (tab_id, sub_tab_id);
    platform::stop_loading(&app, key).await?;
    app.state::<BrowserState>()
        .update_and_emit(&app, key, |entry| {
            entry.snapshot.loading = false;
        });
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_find(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
    query: String,
    forward: bool,
    match_case: bool,
) -> Result<platform::BrowserFindResult, String> {
    require_main(&webview)?;
    platform::find_in_page(
        webview.app_handle(),
        (tab_id, sub_tab_id),
        &query,
        forward,
        match_case,
    )
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_find_clear(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<(), String> {
    require_main(&webview)?;
    let app = webview.app_handle();
    let key = (tab_id, sub_tab_id);
    if !platform::has_native_webview(key)
        && app.get_webview(&webview_label(tab_id, sub_tab_id)).is_none()
    {
        return Ok(());
    }
    platform::clear_find(app, key).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_set_zoom(
    webview: Webview,
    browser_state: State<'_, BrowserState>,
    zoom_state: State<'_, BrowserZoomState>,
    tab_id: TabId,
    sub_tab_id: SubTabId,
    zoom: f64,
) -> Result<f64, String> {
    require_main(&webview)?;
    let app = webview.app_handle();
    let key = (tab_id, sub_tab_id);
    let applied = platform::set_page_zoom(app, key, zoom).await?;
    if let Some(snap) = browser_state.snapshot(key) {
        let _ = zoom_state.set_zoom_for_url(app, &snap.url, applied);
    }
    browser_state.update_and_emit(app, key, |entry| {
        entry.snapshot.zoom = applied;
    });
    Ok(applied)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_capture_snapshot(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<Option<String>, String> {
    require_main(&webview)?;
    let app = webview.app_handle();
    let key = (tab_id, sub_tab_id);
    if app.state::<BrowserState>().is_sleeping(key) {
        return Ok(None);
    }
    if !platform::has_native_webview(key)
        && app.get_webview(&webview_label(tab_id, sub_tab_id)).is_none()
    {
        return Ok(None);
    }
    platform::capture_snapshot_data_url(app, key).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_toggle_devtools(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<bool, String> {
    require_main(&webview)?;
    let app = webview.app_handle().clone();
    let key = (tab_id, sub_tab_id);
    ensure_awake_if_sleeping(&app, key).await?;
    let next_open = platform::toggle_devtools(&app, key).await?;
    app.state::<BrowserState>()
        .update_and_emit(&app, key, |entry| {
            entry.snapshot.devtools_open = next_open;
        });
    Ok(next_open)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_close_subtab(
    webview: Webview,
    tab_id: TabId,
    sub_tab_id: SubTabId,
) -> Result<(), String> {
    require_main(&webview)?;
    webview
        .app_handle()
        .state::<BrowserState>()
        .close_subtab(webview.app_handle(), (tab_id, sub_tab_id));
    Ok(())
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
    sub_tab_id: SubTabId,
) -> Result<Option<BrowserStateSnapshot>, String> {
    require_main(&webview)?;
    Ok(webview
        .app_handle()
        .state::<BrowserState>()
        .snapshot((tab_id, sub_tab_id)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::{
        BrowserBounds, BrowserDownloadsState, BrowserState, FIRST_POPUP_SUB_TAB_ID,
        ValidatedTarget, lifecycle, load_zoom_map_at, save_zoom_map_at,
        set_zoom_for_host_in_map, unique_download_path, zoom_for_host_in_map,
    };

    #[test]
    fn persists_host_zoom_levels_and_prunes_default_zoom() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("browser-zoom.json");
        let mut map = HashMap::new();

        assert_eq!(set_zoom_for_host_in_map(&mut map, "docs.rs", 1.25), 1.25);
        assert_eq!(set_zoom_for_host_in_map(&mut map, "big.test", 9.0), 3.0);
        assert_eq!(set_zoom_for_host_in_map(&mut map, "small.test", 0.1), 0.5);
        assert_eq!(set_zoom_for_host_in_map(&mut map, "reset.test", 1.5), 1.5);
        assert_eq!(set_zoom_for_host_in_map(&mut map, "reset.test", 1.0), 1.0);
        assert!(!map.contains_key("reset.test"));

        save_zoom_map_at(&path, &map).expect("save zoom");
        let loaded = load_zoom_map_at(&path).expect("load zoom");
        assert_eq!(zoom_for_host_in_map(&loaded, "docs.rs"), 1.25);
        assert_eq!(zoom_for_host_in_map(&loaded, "big.test"), 3.0);
        assert_eq!(zoom_for_host_in_map(&loaded, "small.test"), 0.5);
        assert_eq!(zoom_for_host_in_map(&loaded, "unknown.test"), 1.0);
    }

    #[test]
    fn resolves_unique_download_paths_safely() {
        let tmp = TempDir::new().expect("tempdir");
        let first = unique_download_path(tmp.path(), "../../etc/report.pdf");
        assert_eq!(first, tmp.path().join("report.pdf"));

        fs::write(&first, b"one").expect("write first");
        let second = unique_download_path(tmp.path(), "report.pdf");
        assert_eq!(second, tmp.path().join("report (1).pdf"));

        fs::write(&second, b"two").expect("write second");
        let third = unique_download_path(tmp.path(), "report.pdf");
        assert_eq!(third, tmp.path().join("report (2).pdf"));

        let fallback = unique_download_path(tmp.path(), "");
        assert_eq!(fallback, tmp.path().join("download"));
    }

    #[test]
    fn tracks_and_isolates_multiple_subtabs_per_browser_window() {
        let state = BrowserState::default();
        let popup_one = state.alloc_popup_sub_tab_id();
        let popup_two = state.alloc_popup_sub_tab_id();
        assert_eq!(popup_one, FIRST_POPUP_SUB_TAB_ID);
        assert_eq!(popup_two, FIRST_POPUP_SUB_TAB_ID + 1);

        let docs_target = ValidatedTarget::Web(tauri::Url::parse("https://docs.rs/").unwrap());
        let git_target = ValidatedTarget::Web(tauri::Url::parse("https://github.com/").unwrap());
        let other_window =
            ValidatedTarget::Web(tauri::Url::parse("https://example.org/").unwrap());

        let full_bounds = BrowserBounds {
            x: 0.0,
            y: 60.0,
            width: 800.0,
            height: 600.0,
        };
        let s1 = state.upsert_target((42, 1), &docs_target, 1.0, full_bounds, true);
        let s2 = state.upsert_target((42, 2), &git_target, 1.25, full_bounds, true);
        let s_popup = state.upsert_popup_initial(
            (42, popup_one),
            1,
            "https://www.messenger.com/groupcall/room-1",
            1.0,
            true,
        );
        let s_blank = state.upsert_popup_initial((42, popup_two), 1, "about:blank", 1.1, true);
        let s_other = state.upsert_target((99, 1), &other_window, 1.0, full_bounds, true);

        assert_eq!(s1.sub_tab_id, 1);
        assert!(!s1.sleeping);
        assert_eq!(s2.sub_tab_id, 2);
        assert_eq!(s2.zoom, 1.25);
        assert_eq!(s_popup.title, "www.messenger.com");
        assert_eq!(s_blank.url, "");
        assert_eq!(s_blank.title, "Popup");
        assert_eq!(s_other.tab_id, 99);

        assert_eq!(
            state.snapshot((42, 1)).expect("subtab 1").url,
            "https://docs.rs/"
        );
        assert_eq!(
            state.snapshot((42, 2)).expect("subtab 2").url,
            "https://github.com/"
        );

        let keys: Vec<(u32, u32)> = state
            .list()
            .into_iter()
            .map(|s| (s.tab_id, s.sub_tab_id))
            .collect();
        assert_eq!(
            keys,
            vec![
                (42, 1),
                (42, 2),
                (42, FIRST_POPUP_SUB_TAB_ID),
                (42, FIRST_POPUP_SUB_TAB_ID + 1),
                (99, 1),
            ]
        );
    }

    #[test]
    fn tracks_visibility_downloads_and_sleep_candidates() {
        let state = BrowserState::default();
        let downloads = BrowserDownloadsState::default();
        let bounds = BrowserBounds {
            x: 10.0,
            y: 70.0,
            width: 900.0,
            height: 600.0,
        };
        let docs = ValidatedTarget::Web(tauri::Url::parse("https://docs.rs/").unwrap());
        let github = ValidatedTarget::Web(tauri::Url::parse("https://github.com/").unwrap());

        state.upsert_target((10, 1), &docs, 1.0, bounds, true);
        state.upsert_target((10, 2), &github, 1.0, bounds, false);
        state.upsert_popup_initial(
            (10, FIRST_POPUP_SUB_TAB_ID),
            1,
            "https://accounts.google.com/",
            1.0,
            false,
        );

        state.set_visibility((10, 1), false, bounds);
        let candidates = state.collect_sleep_candidates(&downloads, Instant::now() + Duration::from_secs(700));
        let opener = candidates.iter().find(|c| c.key == (10, 1)).expect("opener");
        let second = candidates.iter().find(|c| c.key == (10, 2)).expect("second");
        let popup = candidates
            .iter()
            .find(|c| c.key == (10, FIRST_POPUP_SUB_TAB_ID))
            .expect("popup");
        assert!(opener.has_live_popup_child);
        assert!(!lifecycle::is_base_sleep_eligible(opener));
        assert!(lifecycle::is_base_sleep_eligible(second));
        assert!(popup.is_popup_related);
        assert!(!lifecycle::is_base_sleep_eligible(popup));

        let (_path, _ev) =
            downloads.begin_download_with_name((10, 2), "dl#1", "https://github.com/a.zip", "a.zip");
        let candidates_with_dl =
            state.collect_sleep_candidates(&downloads, Instant::now() + Duration::from_secs(700));
        let second_dl = candidates_with_dl
            .iter()
            .find(|c| c.key == (10, 2))
            .expect("second with dl");
        assert!(second_dl.has_active_download);
        assert!(!lifecycle::is_base_sleep_eligible(second_dl));

        let slept = state.mark_sleeping((10, 2), Some((12.0, 340.0))).expect("sleeping");
        assert!(slept.sleeping);
        assert!(!slept.loading);
        assert!(state.is_sleeping((10, 2)));

        let (waking, _root, saved_bounds) = state.mark_waking((10, 2), true).expect("waking");
        assert!(!waking.sleeping);
        assert!(waking.loading);
        assert_eq!(saved_bounds.map(|b| b.width), Some(900.0));
        assert_eq!(state.take_saved_scroll((10, 2)), Some((12.0, 340.0)));
        assert_eq!(state.take_saved_scroll((10, 2)), None);
    }

    #[test]
    fn occlusion_bounds_update_does_not_mark_tab_hidden_or_sleep_eligible() {
        let state = BrowserState::default();
        let downloads = BrowserDownloadsState::default();
        let bounds = BrowserBounds {
            x: 10.0,
            y: 70.0,
            width: 900.0,
            height: 600.0,
        };
        let target = ValidatedTarget::Web(tauri::Url::parse("https://example.com/").unwrap());
        let snap1 = state.upsert_target((50, 1), &target, 1.0, bounds, true);
        let mut snap2 = snap1.clone();
        assert_eq!(snap1, snap2);
        snap2.title = "Updated".to_owned();
        assert_ne!(snap1, snap2);

        let resized = BrowserBounds {
            x: 10.0,
            y: 70.0,
            width: 1020.0,
            height: 640.0,
        };
        state.update_bounds_only((50, 1), resized);
        assert!(state.is_visible((50, 1)));
        assert_eq!(state.last_bounds((50, 1)).map(|b| b.width), Some(1020.0));
        let future = Instant::now() + Duration::from_secs(700);
        let candidates = state.collect_sleep_candidates(&downloads, future);
        let tab = candidates.iter().find(|c| c.key == (50, 1)).expect("tab");
        assert!(!lifecycle::is_base_sleep_eligible(tab));

        state.set_visibility((50, 1), false, resized);
        let candidates_hidden =
            state.collect_sleep_candidates(&downloads, Instant::now() + Duration::from_secs(700));
        let tab_hidden = candidates_hidden
            .iter()
            .find(|c| c.key == (50, 1))
            .expect("hidden tab");
        assert!(lifecycle::is_base_sleep_eligible(tab_hidden));
    }

    #[test]
    fn resolves_target_subtab_across_explicit_visible_active_and_recent_fallbacks() {
        let state = BrowserState::default();
        assert_eq!(state.resolve_target_subtab(None, None, None), None);

        let bounds = BrowserBounds {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let a = ValidatedTarget::Web(tauri::Url::parse("https://a.example/").unwrap());
        let b = ValidatedTarget::Web(tauri::Url::parse("https://b.example/").unwrap());
        let c = ValidatedTarget::Web(tauri::Url::parse("https://c.example/").unwrap());

        state.upsert_target((10, 1), &a, 1.0, bounds, false);
        state.upsert_target((10, 2), &b, 1.0, bounds, true);
        state.upsert_target((20, 1), &c, 1.0, bounds, false);

        // Explicit pair
        assert_eq!(state.resolve_target_subtab(Some(10), Some(1), None), Some((10, 1)));
        assert_eq!(state.resolve_target_subtab(Some(10), Some(99), None), None);

        // Explicit tab only prefers visible subtab, else 1 or lowest
        assert_eq!(state.resolve_target_subtab(Some(10), None, None), Some((10, 2)));
        assert_eq!(state.resolve_target_subtab(Some(20), None, None), Some((20, 1)));

        // Explicit subtab only uses active tab if matching, else unique match across tabs
        assert_eq!(
            state.resolve_target_subtab(None, Some(1), Some(20)),
            Some((20, 1))
        );
        assert_eq!(state.resolve_target_subtab(None, Some(1), None), None);
        assert_eq!(state.resolve_target_subtab(None, Some(2), None), Some((10, 2)));

        // No explicit ids prefers visible subtab
        assert_eq!(state.resolve_target_subtab(None, None, Some(20)), Some((10, 2)));

        // When none visible, prefers active browser tab, else most recently active
        state.set_visibility((10, 2), false, bounds);
        assert_eq!(state.resolve_target_subtab(None, None, Some(20)), Some((20, 1)));
        assert_eq!(state.resolve_target_subtab(None, None, None), Some((20, 1)));
    }
}
