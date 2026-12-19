//! Lightweight omnibox engine: recent searches & visited sites with Firefox-style
//! frecency ranking, inline open-tab/dev-port matches, and debounced Google Suggest
//! queries triggered only for natural-language search input.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str, chars};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime, State, Url, Webview};
use terax_state::workspace::TabId;

use super::BrowserStateSnapshot;

const MAX_HISTORY_ENTRIES: usize = 500;
const MAX_ZERO_SUGGEST_HISTORY: usize = 6;
const MAX_LOCAL_HISTORY_RESULTS: usize = 5;
const MAX_REMOTE_RESULTS: usize = 5;
const MAX_OPEN_TAB_RESULTS: usize = 2;
const MAX_PORT_RESULTS: usize = 2;
const DEDUP_WINDOW_SECS: i64 = 2;
const HISTORY_FLUSH_DELAY: Duration = Duration::from_millis(1000);
const MAX_SUGGEST_BYTES: usize = 64 * 1024;
const REMOTE_TIMEOUT: Duration = Duration::from_secs(2);

static HISTORY_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

const RESERVED_HOSTS: &[&str] = &[
    "asset.localhost",
    "tauri.localhost",
    "ipc.localhost",
    "terax-pty.localhost",
    "terax-state.localhost",
];

const PORT_PRESETS: &[(u16, &str)] = &[
    (5173, "Vite"),
    (5174, "Vite (alt)"),
    (3000, "Next.js"),
    (3001, "Next.js (alt)"),
    (4173, "Vite preview"),
    (4200, "Angular"),
    (4321, "Astro"),
    (5500, "Live Server"),
    (6006, "Storybook"),
    (8080, "Webpack"),
    (8081, "Metro"),
    (8000, "Django / FastAPI"),
    (8888, "Jupyter"),
    (5000, "Flask"),
    (7860, "Gradio"),
    (11434, "Ollama"),
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHistoryEntry {
    pub id: String,
    pub kind: String,
    pub query: String,
    pub url: String,
    pub title: String,
    pub visits: u32,
    pub last_visited_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOmniboxSuggestion {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub secondary: Option<String>,
    pub url: String,
    pub fill_text: String,
    pub tab_id: Option<TabId>,
    pub removable_id: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    entries: Vec<BrowserHistoryEntry>,
}

#[derive(Default)]
struct BrowserHistoryInner {
    entries: Mutex<Option<Vec<BrowserHistoryEntry>>>,
    client: OnceLock<Result<reqwest::Client, String>>,
    dirty: AtomicBool,
    flush_scheduled: AtomicBool,
    io_lock: Mutex<()>,
}

/// In-memory cache + HTTP client for omnibox history and live Google Suggest queries.
#[derive(Default)]
pub struct BrowserHistoryState {
    inner: Arc<BrowserHistoryInner>,
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_reserved_host(host: &str) -> bool {
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    RESERVED_HOSTS.iter().any(|item| *item == normalized)
}

fn looks_like_domain_without_scheme(token: &str) -> bool {
    if token.starts_with('.') || token.ends_with('.') {
        return false;
    }
    let Some((_, tld)) = token.rsplit_once('.') else {
        return false;
    };
    if tld.len() < 2 || !tld.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    token
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// Privacy-safe gate: only natural-language search terms ever trigger remote
/// Google Suggest queries; URLs, `:port`, `localhost`, and local paths do not.
pub fn should_fetch_remote_suggest(raw: &str) -> bool {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if !(2..=200).contains(&len) {
        return false;
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
        || trimmed.starts_with(':')
    {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
    {
        return false;
    }
    if trimmed.contains("://") {
        return false;
    }
    if let Some((scheme, _)) = trimmed.split_once(':') {
        if matches!(
            scheme.to_ascii_lowercase().as_str(),
            "javascript" | "data" | "file" | "about" | "blob" | "mailto" | "tel" | "view-source"
        ) {
            return false;
        }
    }
    if trimmed.chars().any(char::is_whitespace) {
        return true;
    }

    if trimmed.contains('/') || trimmed.contains('\\') {
        return false;
    }
    let before_fragment = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let host = if before_fragment.starts_with('[') {
        before_fragment
    } else {
        before_fragment
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(before_fragment)
    };
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    if normalized == "localhost"
        || normalized == "[::1]"
        || is_reserved_host(&normalized)
        || normalized.parse::<std::net::Ipv4Addr>().is_ok()
    {
        return false;
    }
    if before_fragment.contains(':') {
        return false;
    }
    !looks_like_domain_without_scheme(&normalized)
}

pub fn google_search_url(query: &str) -> String {
    let mut url =
        Url::parse("https://www.google.com/search").expect("static Google search base is valid");
    url.query_pairs_mut().append_pair("q", query.trim());
    url.into()
}

/// Extract the trimmed `q` query parameter when `raw_url` points to Google Search.
pub fn extract_google_search_query(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "www.google.com" && host != "google.com" {
        return None;
    }
    if parsed.path() != "/search" {
        return None;
    }
    for (k, v) in parsed.query_pairs() {
        if k == "q" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Simplified Firefox-style frecency combining visit count, time decay, and type weight.
pub fn frecency_score(entry: &BrowserHistoryEntry, now_unix: i64) -> f64 {
    let age_secs = now_unix.saturating_sub(entry.last_visited_at).max(0);
    let recency_weight = if age_secs < 4 * 3600 {
        4.0
    } else if age_secs < 24 * 3600 {
        3.0
    } else if age_secs < 7 * 24 * 3600 {
        2.0
    } else if age_secs < 30 * 24 * 3600 {
        1.2
    } else {
        0.6
    };
    let visit_weight = f64::from(entry.visits.clamp(1, 100));
    let kind_bonus = if entry.kind == "search" { 1.15 } else { 1.0 };
    visit_weight * recency_weight * kind_bonus
}

fn history_path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|err| format!("failed to resolve app_data_dir: {err}"))?;
    Ok(dir.join("browser-history.json"))
}

fn load_history_at(path: &Path) -> Result<Vec<BrowserHistoryEntry>, String> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            if raw.trim().is_empty() {
                return Ok(Vec::new());
            }
            let parsed: HistoryFile = serde_json::from_str(&raw)
                .map_err(|err| format!("corrupt browser history file: {err}"))?;
            Ok(parsed.entries)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

fn save_history_at(path: &Path, entries: &[BrowserHistoryEntry]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let payload = serde_json::to_vec_pretty(&HistoryFile {
        version: 1,
        entries: entries.to_vec(),
    })
    .map_err(|err| format!("failed to serialize browser history: {err}"))?;

    let seq = HISTORY_TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("browser-history"),
        std::process::id(),
        seq
    );
    let tmp_path = path.with_file_name(tmp_name);

    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|err| format!("failed to create temp history file: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("failed to set temp history permissions: {err}"))?;
    }
    file.write_all(&payload)
        .and_then(|()| file.sync_all())
        .map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            format!("failed to write browser history: {err}")
        })?;
    drop(file);

    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to finalize browser history: {err}")
    })
}

fn ensure_entries_loaded_blocking(path: &Path, inner: &BrowserHistoryInner) {
    if inner
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
    {
        return;
    }
    let loaded = {
        let _io_guard = inner.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        load_history_at(path).unwrap_or_default()
    };
    let mut guard = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(loaded);
    }
}

async fn with_entries_async<T>(
    path: &Path,
    inner: &Arc<BrowserHistoryInner>,
    f: impl FnOnce(&mut Vec<BrowserHistoryEntry>) -> T,
) -> T {
    let need_load = inner
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_none();
    if need_load {
        let path_clone = path.to_path_buf();
        let inner_clone = Arc::clone(inner);
        let _ = tauri::async_runtime::spawn_blocking(move || {
            ensure_entries_loaded_blocking(&path_clone, &inner_clone);
        })
        .await;
    }
    let mut guard = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
    let vec = guard.get_or_insert_with(Vec::new);
    f(vec)
}

fn schedule_history_flush(path: PathBuf, inner: Arc<BrowserHistoryInner>) {
    inner.dirty.store(true, AtomicOrdering::SeqCst);
    if inner.flush_scheduled.swap(true, AtomicOrdering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(HISTORY_FLUSH_DELAY).await;
        loop {
            inner.dirty.store(false, AtomicOrdering::SeqCst);
            let snapshot = {
                let guard = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };
            if let Some(entries) = snapshot {
                let inner_io = Arc::clone(&inner);
                let path_io = path.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    let _io_guard = inner_io.io_lock.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = save_history_at(&path_io, &entries);
                })
                .await;
            }
            inner.flush_scheduled.store(false, AtomicOrdering::SeqCst);
            if !inner.dirty.load(AtomicOrdering::SeqCst) {
                break;
            }
            if inner.flush_scheduled.swap(true, AtomicOrdering::SeqCst) {
                break;
            }
            tokio::time::sleep(HISTORY_FLUSH_DELAY).await;
        }
    });
}

/// Preload omnibox history off the UI thread at startup so navigation/KVO callbacks never block.
pub fn preload_history<R: Runtime>(app: &AppHandle<R>) {
    let Some(state) = app.try_state::<BrowserHistoryState>() else {
        return;
    };
    let Ok(path) = history_path(app) else {
        return;
    };
    if state
        .inner
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
    {
        return;
    }
    let inner = Arc::clone(&state.inner);
    tauri::async_runtime::spawn_blocking(move || {
        ensure_entries_loaded_blocking(&path, &inner);
    });
}

fn prune_entries(entries: &mut Vec<BrowserHistoryEntry>, now_unix: i64) {
    entries.sort_by(|a, b| {
        frecency_score(b, now_unix)
            .partial_cmp(&frecency_score(a, now_unix))
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.last_visited_at.cmp(&a.last_visited_at))
    });
    if entries.len() > MAX_HISTORY_ENTRIES {
        entries.truncate(MAX_HISTORY_ENTRIES);
    }
}

fn record_entry_in_vec(
    entries: &mut Vec<BrowserHistoryEntry>,
    raw_url: &str,
    title: Option<&str>,
    now_unix: i64,
) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .map(ToOwned::to_owned)
    else {
        return false;
    };
    if is_reserved_host(&host) {
        return false;
    }

    let normalized_url: String = parsed.into();
    if let Some(search_q) = extract_google_search_query(&normalized_url) {
        let id = format!("s:{}", search_q.to_ascii_lowercase());
        if let Some(existing) = entries.iter_mut().find(|e| e.id == id) {
            if now_unix.saturating_sub(existing.last_visited_at) > DEDUP_WINDOW_SECS {
                existing.visits = existing.visits.saturating_add(1);
            }
            existing.query = search_q.clone();
            existing.url = normalized_url;
            existing.title = search_q;
            existing.last_visited_at = now_unix;
        } else {
            entries.push(BrowserHistoryEntry {
                id,
                kind: "search".to_string(),
                query: search_q.clone(),
                url: normalized_url,
                title: search_q,
                visits: 1,
                last_visited_at: now_unix,
            });
        }
        prune_entries(entries, now_unix);
        return true;
    }

    let clean_title = title
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "Browser")
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| host.to_string());
    let id = format!("u:{normalized_url}");

    if let Some(existing) = entries.iter_mut().find(|e| e.id == id) {
        if now_unix.saturating_sub(existing.last_visited_at) > DEDUP_WINDOW_SECS {
            existing.visits = existing.visits.saturating_add(1);
        }
        if existing.title.is_empty() || existing.title == host || clean_title != host {
            existing.title = clean_title;
        }
        existing.last_visited_at = now_unix;
    } else {
        entries.push(BrowserHistoryEntry {
            id,
            kind: "visit".to_string(),
            query: normalized_url.clone(),
            url: normalized_url,
            title: clean_title,
            visits: 1,
            last_visited_at: now_unix,
        });
    }
    prune_entries(entries, now_unix);
    true
}

fn update_title_in_vec(entries: &mut [BrowserHistoryEntry], raw_url: &str, trimmed_title: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if extract_google_search_query(parsed.as_str()).is_some() {
        return false;
    }
    let target_id = format!("u:{parsed}");
    if let Some(entry) = entries.iter_mut().find(|e| e.id == target_id) {
        if entry.title != trimmed_title {
            entry.title = trimmed_title.to_string();
            return true;
        }
    }
    false
}

/// Record a navigated or loaded HTTP(S) URL or Google Search query into history.
pub fn record_navigation<R: Runtime>(
    app: &AppHandle<R>,
    state: &BrowserHistoryState,
    raw_url: &str,
    title: Option<&str>,
) {
    let Ok(path) = history_path(app) else {
        return;
    };
    let now = now_unix_secs();
    let mutated = {
        let mut guard = state.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_mut()
            .map(|entries| record_entry_in_vec(entries, raw_url, title, now))
    };
    match mutated {
        Some(true) => schedule_history_flush(path, Arc::clone(&state.inner)),
        Some(false) => {}
        None => {
            let inner = Arc::clone(&state.inner);
            let url_owned = raw_url.to_owned();
            let title_owned = title.map(str::to_owned);
            tauri::async_runtime::spawn(async move {
                let path_load = path.clone();
                let inner_load = Arc::clone(&inner);
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    ensure_entries_loaded_blocking(&path_load, &inner_load);
                })
                .await;
                let dirty = {
                    let mut guard = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
                    let entries = guard.get_or_insert_with(Vec::new);
                    record_entry_in_vec(entries, &url_owned, title_owned.as_deref(), now)
                };
                if dirty {
                    schedule_history_flush(path, inner);
                }
            });
        }
    }
}

/// Update the display title for a previously visited URL when the document title resolves.
pub fn update_visit_title<R: Runtime>(
    app: &AppHandle<R>,
    state: &BrowserHistoryState,
    raw_url: &str,
    title: &str,
) {
    let trimmed = title.trim();
    if trimmed.is_empty() || trimmed == "Browser" {
        return;
    }
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return;
    }
    if extract_google_search_query(parsed.as_str()).is_some() {
        return;
    }
    let Ok(path) = history_path(app) else {
        return;
    };
    let updated = {
        let mut guard = state.inner.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_mut()
            .map(|entries| update_title_in_vec(entries, parsed.as_str(), trimmed))
    };
    match updated {
        Some(true) => schedule_history_flush(path, Arc::clone(&state.inner)),
        Some(false) => {}
        None => {
            let inner = Arc::clone(&state.inner);
            let url_owned: String = parsed.into();
            let title_owned = trimmed.to_owned();
            tauri::async_runtime::spawn(async move {
                let path_load = path.clone();
                let inner_load = Arc::clone(&inner);
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    ensure_entries_loaded_blocking(&path_load, &inner_load);
                })
                .await;
                let dirty = {
                    let mut guard = inner.entries.lock().unwrap_or_else(|e| e.into_inner());
                    let entries = guard.get_or_insert_with(Vec::new);
                    update_title_in_vec(entries, &url_owned, &title_owned)
                };
                if dirty {
                    schedule_history_flush(path, inner);
                }
            });
        }
    }
}

fn nucleo_haystack<'a>(text: &'a str, buf: &'a mut Vec<char>) -> Utf32Str<'a> {
    if text.is_ascii() {
        Utf32Str::Ascii(text.as_bytes())
    } else {
        buf.clear();
        buf.extend(chars::graphemes(text));
        Utf32Str::Unicode(buf)
    }
}

fn history_entry_to_suggestion(entry: &BrowserHistoryEntry) -> BrowserOmniboxSuggestion {
    if entry.kind == "search" {
        BrowserOmniboxSuggestion {
            id: entry.id.clone(),
            kind: "recent_search".to_string(),
            label: entry.query.clone(),
            secondary: Some("Recent search".to_string()),
            url: entry.url.clone(),
            fill_text: entry.query.clone(),
            tab_id: None,
            removable_id: Some(entry.id.clone()),
        }
    } else {
        BrowserOmniboxSuggestion {
            id: entry.id.clone(),
            kind: "recent_visit".to_string(),
            label: entry.title.clone(),
            secondary: Some(entry.url.clone()),
            url: entry.url.clone(),
            fill_text: entry.url.clone(),
            tab_id: None,
            removable_id: Some(entry.id.clone()),
        }
    }
}

/// Rank open tabs, frecency-sorted local history, and matching dev-server ports.
pub fn build_local_suggestions(
    query: &str,
    current_tab_id: TabId,
    open_tabs: &[BrowserStateSnapshot],
    history: &[BrowserHistoryEntry],
    now_unix: i64,
) -> Vec<BrowserOmniboxSuggestion> {
    let trimmed = query.trim();
    let mut out = Vec::new();

    if trimmed.is_empty() {
        for tab in open_tabs
            .iter()
            .filter(|t| t.tab_id != current_tab_id && !t.url.trim().is_empty())
            .take(MAX_OPEN_TAB_RESULTS)
        {
            let title = if tab.title.trim().is_empty() {
                tab.url.clone()
            } else {
                tab.title.clone()
            };
            out.push(BrowserOmniboxSuggestion {
                id: format!("tab:{}:{}", tab.tab_id, tab.sub_tab_id),
                kind: "open_tab".to_string(),
                label: title,
                secondary: Some(tab.url.clone()),
                url: tab.url.clone(),
                fill_text: tab.url.clone(),
                tab_id: Some(tab.tab_id),
                removable_id: None,
            });
        }

        let mut recent: Vec<&BrowserHistoryEntry> = history.iter().collect();
        recent.sort_by(|a, b| {
            b.last_visited_at
                .cmp(&a.last_visited_at)
                .then_with(|| {
                    frecency_score(b, now_unix)
                        .partial_cmp(&frecency_score(a, now_unix))
                        .unwrap_or(Ordering::Equal)
                })
        });
        for entry in recent.into_iter().take(MAX_ZERO_SUGGEST_HISTORY) {
            out.push(history_entry_to_suggestion(entry));
        }
        return out;
    }

    let q_lower = trimmed.to_ascii_lowercase();
    let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();

    // 1. Open tabs (excluding the currently active tab).
    let mut tab_hits: Vec<(u32, &BrowserStateSnapshot)> = open_tabs
        .iter()
        .filter(|t| t.tab_id != current_tab_id && !t.url.trim().is_empty())
        .filter_map(|t| {
            let haystack = format!("{} {}", t.title, t.url);
            let score = pattern.score(nucleo_haystack(&haystack, &mut buf), &mut matcher)?;
            let prefix_bonus = if t.title.to_ascii_lowercase().starts_with(&q_lower)
                || t.url.to_ascii_lowercase().contains(&q_lower)
            {
                200
            } else {
                0
            };
            Some((score + prefix_bonus, t))
        })
        .collect();
    tab_hits.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, tab) in tab_hits.into_iter().take(MAX_OPEN_TAB_RESULTS) {
        let title = if tab.title.trim().is_empty() {
            tab.url.clone()
        } else {
            tab.title.clone()
        };
        out.push(BrowserOmniboxSuggestion {
            id: format!("tab:{}:{}", tab.tab_id, tab.sub_tab_id),
            kind: "open_tab".to_string(),
            label: title,
            secondary: Some(tab.url.clone()),
            url: tab.url.clone(),
            fill_text: tab.url.clone(),
            tab_id: Some(tab.tab_id),
            removable_id: None,
        });
    }

    // 2. Local history ranked by match quality + Firefox-style frecency.
    let mut history_hits: Vec<(f64, &BrowserHistoryEntry)> = history
        .iter()
        .filter_map(|entry| {
            let haystack = if entry.kind == "search" {
                entry.query.clone()
            } else {
                format!("{} {}", entry.title, entry.url)
            };
            let match_score =
                f64::from(pattern.score(nucleo_haystack(&haystack, &mut buf), &mut matcher)?);
            let prefix_bonus = if entry.query.to_ascii_lowercase().starts_with(&q_lower)
                || entry.title.to_ascii_lowercase().starts_with(&q_lower)
            {
                400.0
            } else {
                0.0
            };
            let combined = match_score + prefix_bonus + frecency_score(entry, now_unix) * 20.0;
            Some((combined, entry))
        })
        .collect();
    history_hits.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
    for (_, entry) in history_hits.into_iter().take(MAX_LOCAL_HISTORY_RESULTS) {
        out.push(history_entry_to_suggestion(entry));
    }

    // 3. Curated localhost dev ports when query resembles a port or dev tool name.
    let port_needle = q_lower
        .strip_prefix("http://localhost:")
        .or_else(|| q_lower.strip_prefix("localhost:"))
        .or_else(|| q_lower.strip_prefix(':'))
        .unwrap_or(&q_lower);
    let port_intent = q_lower.starts_with(':')
        || q_lower.starts_with("localhost")
        || port_needle.chars().all(|c| c.is_ascii_digit())
        || PORT_PRESETS
            .iter()
            .any(|(_, label)| label.to_ascii_lowercase().contains(&q_lower));
    if port_intent {
        let mut port_count = 0;
        for (port, label) in PORT_PRESETS {
            let port_str = port.to_string();
            let label_lower = label.to_ascii_lowercase();
            let matches = port_needle.is_empty()
                || port_str.starts_with(port_needle)
                || label_lower.contains(&q_lower);
            if !matches {
                continue;
            }
            let url = format!("http://localhost:{port}");
            out.push(BrowserOmniboxSuggestion {
                id: format!("port:{port}"),
                kind: "port".to_string(),
                label: format!(":{port} ({label})"),
                secondary: Some(url.clone()),
                url,
                fill_text: format!(":{port}"),
                tab_id: None,
                removable_id: None,
            });
            port_count += 1;
            if port_count >= MAX_PORT_RESULTS {
                break;
            }
        }
    }

    out
}

/// Parse Google Suggest `client=firefox` JSON `[echo, [suggestions...], ...]`.
pub fn parse_google_suggest_json(body: &str, original_query: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array().and_then(|root| root.get(1)).and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let orig_lower = original_query.trim().to_ascii_lowercase();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(MAX_REMOTE_RESULTS);
    for item in arr {
        let Some(text) = item.as_str() else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower == orig_lower || !seen.insert(lower) {
            continue;
        }
        out.push(trimmed.to_string());
        if out.len() >= MAX_REMOTE_RESULTS {
            break;
        }
    }
    out
}

fn suggest_client(state: &BrowserHistoryState) -> Result<reqwest::Client, String> {
    state
        .inner
        .client
        .get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder()
                .user_agent("Tetra/0.9")
                .connect_timeout(REMOTE_TIMEOUT)
                .timeout(REMOTE_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| e.to_string())
        })
        .clone()
}

pub async fn fetch_remote_suggestions(
    state: &BrowserHistoryState,
    query: &str,
) -> Vec<BrowserOmniboxSuggestion> {
    if !should_fetch_remote_suggest(query) {
        return Vec::new();
    }
    let Ok(client) = suggest_client(state) else {
        return Vec::new();
    };
    let Ok(mut url) = Url::parse("https://suggestqueries.google.com/complete/search") else {
        return Vec::new();
    };
    url.query_pairs_mut()
        .append_pair("client", "firefox")
        .append_pair("q", query.trim());

    let Ok(resp) = client.get(url).send().await else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(bytes) = resp.bytes().await else {
        return Vec::new();
    };
    if bytes.len() > MAX_SUGGEST_BYTES {
        return Vec::new();
    }
    let body = String::from_utf8_lossy(&bytes);
    parse_google_suggest_json(&body, query)
        .into_iter()
        .map(|text| BrowserOmniboxSuggestion {
            id: format!("remote:{}", text.to_ascii_lowercase()),
            kind: "remote_search".to_string(),
            url: google_search_url(&text),
            fill_text: text.clone(),
            label: text,
            secondary: Some("Google Search".to_string()),
            tab_id: None,
            removable_id: None,
        })
        .collect()
}

#[tauri::command]
#[specta::specta]
pub async fn browser_omnibox_local(
    webview: Webview,
    browser_state: State<'_, super::BrowserState>,
    history_state: State<'_, BrowserHistoryState>,
    tab_id: TabId,
    query: String,
) -> Result<Vec<BrowserOmniboxSuggestion>, String> {
    super::require_main(&webview)?;
    let open_tabs = browser_state.list();
    let path = history_path(webview.app_handle())?;
    let now = now_unix_secs();
    Ok(with_entries_async(&path, &history_state.inner, |entries| {
        build_local_suggestions(&query, tab_id, &open_tabs, entries, now)
    })
    .await)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_omnibox_remote(
    webview: Webview,
    history_state: State<'_, BrowserHistoryState>,
    query: String,
) -> Result<Vec<BrowserOmniboxSuggestion>, String> {
    super::require_main(&webview)?;
    Ok(fetch_remote_suggestions(&history_state, &query).await)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_history_remove(
    webview: Webview,
    history_state: State<'_, BrowserHistoryState>,
    id: String,
) -> Result<(), String> {
    super::require_main(&webview)?;
    let path = history_path(webview.app_handle())?;
    let inner = Arc::clone(&history_state.inner);
    let snapshot = with_entries_async(&path, &inner, |entries| {
        let before = entries.len();
        entries.retain(|item| item.id != id);
        if entries.len() != before {
            inner.dirty.store(false, AtomicOrdering::SeqCst);
            Some(entries.clone())
        } else {
            None
        }
    })
    .await;
    if let Some(entries) = snapshot {
        tauri::async_runtime::spawn_blocking(move || {
            let _io_guard = inner.io_lock.lock().unwrap_or_else(|e| e.into_inner());
            save_history_at(&path, &entries)
        })
        .await
        .map_err(|e| format!("failed to join history save task: {e}"))??;
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_history_clear(
    webview: Webview,
    history_state: State<'_, BrowserHistoryState>,
) -> Result<(), String> {
    super::require_main(&webview)?;
    let path = history_path(webview.app_handle())?;
    let inner = Arc::clone(&history_state.inner);
    let snapshot = with_entries_async(&path, &inner, |entries| {
        entries.clear();
        inner.dirty.store(false, AtomicOrdering::SeqCst);
        entries.clone()
    })
    .await;
    tauri::async_runtime::spawn_blocking(move || {
        let _io_guard = inner.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        save_history_at(&path, &snapshot)
    })
    .await
    .map_err(|e| format!("failed to join history clear task: {e}"))??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::{
        BrowserHistoryEntry, MAX_HISTORY_ENTRIES, build_local_suggestions,
        extract_google_search_query, frecency_score, load_history_at, parse_google_suggest_json,
        prune_entries, record_entry_in_vec, save_history_at, should_fetch_remote_suggest,
        update_title_in_vec,
    };
    use crate::modules::browser::BrowserStateSnapshot;

    fn sample_tab(tab_id: u32, title: &str, url: &str) -> BrowserStateSnapshot {
        BrowserStateSnapshot {
            tab_id,
            sub_tab_id: 1,
            url: url.into(),
            title: title.into(),
            favicon: None,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            devtools_open: false,
            artifact_path: None,
            zoom: 1.0,
            has_password_field: false,
            sleeping: false,
        }
    }

    #[test]
    fn remote_suggest_gate_blocks_urls_ports_localhost_and_paths() {
        assert!(!should_fetch_remote_suggest(""));
        assert!(!should_fetch_remote_suggest("a"));
        assert!(!should_fetch_remote_suggest("https://github.com/login"));
        assert!(!should_fetch_remote_suggest("http://localhost:3000"));
        assert!(!should_fetch_remote_suggest("github.com"));
        assert!(!should_fetch_remote_suggest("docs.rs/tokio"));
        assert!(!should_fetch_remote_suggest("localhost"));
        assert!(!should_fetch_remote_suggest("localhost:5173"));
        assert!(!should_fetch_remote_suggest(":5173"));
        assert!(!should_fetch_remote_suggest("127.0.0.1:8080"));
        assert!(!should_fetch_remote_suggest("/Users/alice/secret.html"));
        assert!(!should_fetch_remote_suggest("~/Desktop/index.html"));
        assert!(!should_fetch_remote_suggest("C:\\Users\\demo\\a.html"));
        assert!(!should_fetch_remote_suggest("javascript:alert(1)"));
        assert!(!should_fetch_remote_suggest("tauri.localhost"));

        assert!(should_fetch_remote_suggest("ru"));
        assert!(should_fetch_remote_suggest("rust tokio tutorial"));
        assert!(should_fetch_remote_suggest("solidjs createEffect vs react 19.1"));
    }

    #[test]
    fn extracts_google_search_queries_accurately() {
        assert_eq!(
            extract_google_search_query("https://www.google.com/search?q=rust+tokio+tutorial"),
            Some("rust tokio tutorial".to_string())
        );
        assert_eq!(
            extract_google_search_query("https://google.com/search?hl=en&q=solidjs"),
            Some("solidjs".to_string())
        );
        assert_eq!(
            extract_google_search_query("https://www.google.com/maps?q=tokyo"),
            None
        );
        assert_eq!(
            extract_google_search_query("https://github.com/search?q=terax"),
            None
        );
    }

    #[test]
    fn parses_and_dedups_google_suggest_firefox_json() {
        let payload = r#"["rust tokio",["rust tokio","rust tokio tutorial","Rust Tokio Tutorial","rust tokio spawn","rust tokio select","rust tokio channels","extra fifth","extra sixth"]]"#;
        let parsed = parse_google_suggest_json(payload, "rust tokio");
        assert_eq!(
            parsed,
            vec![
                "rust tokio tutorial",
                "rust tokio spawn",
                "rust tokio select",
                "rust tokio channels",
                "extra fifth",
            ]
        );
        assert!(parse_google_suggest_json("invalid json", "rust").is_empty());
    }

    #[test]
    fn ranks_local_suggestions_with_frecency_open_tabs_and_ports() {
        let now = 1_700_000_000;
        let old_popular = BrowserHistoryEntry {
            id: "u:https://old.example/".into(),
            kind: "visit".into(),
            query: "https://old.example/".into(),
            url: "https://old.example/".into(),
            title: "Rust Old Docs".into(),
            visits: 3,
            last_visited_at: now - 40 * 24 * 3600,
        };
        let fresh_frequent = BrowserHistoryEntry {
            id: "s:rust tokio".into(),
            kind: "search".into(),
            query: "rust tokio".into(),
            url: "https://www.google.com/search?q=rust+tokio".into(),
            title: "rust tokio".into(),
            visits: 5,
            last_visited_at: now - 600,
        };
        assert!(frecency_score(&fresh_frequent, now) > frecency_score(&old_popular, now));

        let open_tabs = vec![
            sample_tab(1, "Current", "https://example.com"),
            sample_tab(2, "Rust Book", "https://doc.rust-lang.org/book/"),
        ];
        let history = vec![old_popular, fresh_frequent];

        // Zero-suggest excludes active tab 1 and lists open tab 2 + recent history.
        let zero = build_local_suggestions("", 1, &open_tabs, &history, now);
        assert_eq!(zero[0].kind, "open_tab");
        assert_eq!(zero[0].tab_id, Some(2));
        assert_eq!(zero[1].kind, "recent_search");
        assert_eq!(zero[1].label, "rust tokio");

        // Query matching finds fresh search above older visit + open tab.
        let typed = build_local_suggestions("rust", 1, &open_tabs, &history, now);
        assert!(typed.iter().any(|s| s.kind == "open_tab" && s.tab_id == Some(2)));
        let search_idx = typed
            .iter()
            .position(|s| s.id == "s:rust tokio")
            .expect("search match");
        let old_idx = typed
            .iter()
            .position(|s| s.id == "u:https://old.example/")
            .expect("old match");
        assert!(search_idx < old_idx);

        // Dev-server port prefix matches inline.
        let ports = build_local_suggestions(":517", 1, &open_tabs, &history, now);
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[0].kind, "port");
        assert_eq!(ports[0].url, "http://localhost:5173");
    }

    #[test]
    fn records_dedups_caps_and_persists_history_atomically() {
        let now = 1_700_000_000;
        let mut entries = Vec::new();
        assert!(record_entry_in_vec(
            &mut entries,
            "https://www.google.com/search?q=rust+async",
            None,
            now
        ));
        // Within 2s dedup window: still 1 visit.
        assert!(record_entry_in_vec(
            &mut entries,
            "https://www.google.com/search?q=rust+async",
            Some("Google Search"),
            now + 1
        ));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].visits, 1);

        // Later visit increments count.
        assert!(record_entry_in_vec(
            &mut entries,
            "https://www.google.com/search?q=rust+async",
            None,
            now + 10
        ));
        assert_eq!(entries[0].visits, 2);

        // Reserved hosts and file URLs are never saved.
        assert!(!record_entry_in_vec(
            &mut entries,
            "http://tauri.localhost/index.html",
            None,
            now
        ));
        assert!(!record_entry_in_vec(
            &mut entries,
            "file:///tmp/demo.html",
            None,
            now
        ));

        // Capping preserves at most MAX_HISTORY_ENTRIES items.
        for i in 0..(MAX_HISTORY_ENTRIES + 25) {
            record_entry_in_vec(
                &mut entries,
                &format!("https://site{i}.example/"),
                Some(&format!("Site {i}")),
                now + 20 + i as i64,
            );
        }
        prune_entries(&mut entries, now + 1000);
        assert_eq!(entries.len(), MAX_HISTORY_ENTRIES);

        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("browser-history.json");
        save_history_at(&path, &entries).expect("save");
        let loaded = load_history_at(&path).expect("load");
        assert_eq!(loaded.len(), MAX_HISTORY_ENTRIES);

        let mut single = vec![BrowserHistoryEntry {
            id: "u:https://example.org/".into(),
            kind: "visit".into(),
            query: "https://example.org/".into(),
            url: "https://example.org/".into(),
            title: "example.org".into(),
            visits: 1,
            last_visited_at: now,
        }];
        assert!(update_title_in_vec(
            &mut single,
            "https://example.org/",
            "Example Org Docs"
        ));
        assert!(!update_title_in_vec(
            &mut single,
            "https://example.org/",
            "Example Org Docs"
        ));
        assert_eq!(single[0].title, "Example Org Docs");
    }
}
