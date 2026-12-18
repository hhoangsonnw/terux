//! Lightweight native WebKit Content Blocker + zero-polling YouTube ad blocker.

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime, State, Url, Webview};
use terax_state::workspace::TabId;

const ADBLOCK_LIST_ID: &str = "terux-adblock-v1";

const AD_DOMAINS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "adservice.google.com",
    "google-analytics.com",
    "amazon-adsystem.com",
    "adnxs.com",
    "adsrvr.org",
    "criteo.com",
    "criteo.net",
    "outbrain.com",
    "taboola.com",
    "pubmatic.com",
    "rubiconproject.com",
    "openx.net",
    "casalemedia.com",
    "sharethrough.com",
    "indexww.com",
    "advertising.com",
    "adroll.com",
    "scorecardresearch.com",
    "quantserve.com",
    "hotjar.com",
    "mixpanel.com",
    "segment.io",
    "amplitude.com",
    "clarity.ms",
    "static.ads-twitter.com",
    "ads-twitter.com",
    "pixel.facebook.com",
    "bat.bing.com",
    "ads.linkedin.com",
    "ads.reddit.com",
    "alb.reddit.com",
    "analytics.tiktok.com",
    "popads.net",
    "propellerads.com",
    "mgid.com",
    "revcontent.com",
];

const YOUTUBE_AD_PATHS: &[&str] = &[
    "youtube\\.com/api/stats/ads",
    "youtube\\.com/pagead/",
    "youtube\\.com/ptracking",
    "youtube\\.com/get_midroll_info",
    "youtube\\.com/youtubei/v1/log_event",
    "googlevideo\\.com/.*[&?](?:oad|ctier)=",
];

const GENERAL_COSMETIC_SELECTOR: &str = "ins.adsbygoogle, iframe[id^=\"google_ads_iframe\"], div[id^=\"div-gpt-ad\"], [data-google-query-id]";

const YOUTUBE_COSMETIC_SELECTOR: &str = "ytd-ad-slot-renderer, ytd-promoted-sparkles-web-renderer, ytd-promoted-sparkles-text-search-renderer, ytd-promoted-video-renderer, ytd-compact-promoted-video-renderer, ytd-display-ad-renderer, ytd-banner-promo-renderer, ytd-statement-banner-renderer, ytd-in-feed-ad-layout-renderer, ytd-video-masthead-ad-v3-renderer, ytd-primetime-promo-renderer, #player-ads, #masthead-ad, .ytp-ad-overlay-container, .ytp-ad-message-container, .ytp-ad-text-overlay, tp-yt-paper-dialog:has(ytd-enforcement-message-view-model)";

/// Lightweight `document_start` script: exits immediately on non-YouTube origins or
/// when paused via `sessionStorage.__terux_ab = "0"`.
pub const YOUTUBE_ADBLOCK_SCRIPT: &str = r#"/*terux-yt-adblock*/
(function(){
  if (!/(^|\.)youtube\.com$|^youtu\.be$/i.test(location.hostname)) return;
  try {
    if (window.sessionStorage && window.sessionStorage.getItem("__terux_ab") === "0") return;
  } catch (_) {}

  var PRUNE_KEYS = ["adPlacements", "playerAds", "adSlots", "adBreakHeartbeatParams"];
  function prunePayload(obj) {
    if (!obj || typeof obj !== "object") return obj;
    for (var i = 0; i < PRUNE_KEYS.length; i++) {
      var k = PRUNE_KEYS[i];
      if (k in obj) {
        obj[k] = Array.isArray(obj[k]) ? [] : undefined;
      }
    }
    if (obj.playerResponse && typeof obj.playerResponse === "object") {
      prunePayload(obj.playerResponse);
    }
    return obj;
  }

  try {
    var initVal = window.ytInitialPlayerResponse;
    if (initVal) prunePayload(initVal);
    Object.defineProperty(window, "ytInitialPlayerResponse", {
      configurable: true,
      get: function() { return initVal; },
      set: function(v) { initVal = prunePayload(v); }
    });
  } catch (_) {}

  if (typeof window.fetch === "function") {
    var origFetch = window.fetch;
    window.fetch = async function() {
      var resp = await origFetch.apply(this, arguments);
      try {
        var reqUrl = typeof arguments[0] === "string"
          ? arguments[0]
          : (arguments[0] && arguments[0].url) || resp.url || "";
        if (reqUrl.indexOf("/youtubei/v1/player") !== -1 || reqUrl.indexOf("/youtubei/v1/next") !== -1) {
          var cloned = resp.clone();
          var data = await cloned.json();
          prunePayload(data);
          return new Response(JSON.stringify(data), {
            status: resp.status,
            statusText: resp.statusText,
            headers: resp.headers
          });
        }
      } catch (_) {}
      return resp;
    };
  }

  var prevMuted = null;
  var observedPlayer = null;
  var playerObserver = null;

  function dismissEnforcement() {
    var msg = document.querySelector("ytd-enforcement-message-view-model");
    if (!msg) return;
    var dlg = msg.closest("tp-yt-paper-dialog");
    if (dlg) dlg.remove();
  }

  function handleAdState(player) {
    dismissEnforcement();
    var inAd = player.classList.contains("ad-showing") || player.classList.contains("ad-interrupting");
    var video = player.querySelector("video.html5-main-video") || player.querySelector("video");
    if (!inAd) {
      if (video && prevMuted !== null) {
        video.muted = prevMuted;
        prevMuted = null;
      }
      return;
    }
    var skip = player.querySelector(".ytp-skip-ad-button, .ytp-ad-skip-button, .ytp-ad-skip-button-modern");
    if (skip && typeof skip.click === "function") {
      skip.click();
    }
    if (video) {
      if (prevMuted === null) prevMuted = video.muted;
      video.muted = true;
      if (isFinite(video.duration) && video.duration > 0 && video.currentTime < video.duration - 0.1) {
        video.currentTime = video.duration;
      }
    }
  }

  function attachObserver() {
    var player = document.querySelector(".html5-video-player");
    if (!player || player === observedPlayer) return;
    if (playerObserver) playerObserver.disconnect();
    observedPlayer = player;
    playerObserver = new MutationObserver(function() { handleAdState(player); });
    playerObserver.observe(player, { attributes: true, attributeFilter: ["class"] });
    handleAdState(player);
  }

  document.addEventListener("DOMContentLoaded", attachObserver, { once: true });
  window.addEventListener("yt-navigate-finish", function() {
    observedPlayer = null;
    attachObserver();
  });
})();
"#;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdblockConfig {
    pub version: u32,
    pub enabled: bool,
    pub allowlisted_hosts: BTreeSet<String>,
}

impl Default for AdblockConfig {
    fn default() -> Self {
        Self {
            version: 1,
            enabled: true,
            allowlisted_hosts: BTreeSet::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAdblockStatus {
    pub enabled: bool,
    pub site_paused: bool,
    pub site_host: Option<String>,
    pub rule_count: u32,
}

/// Manages persisted ad-blocker settings and per-tab YouTube script attachment.
#[derive(Default)]
pub struct BrowserAdblockState {
    config: Mutex<Option<AdblockConfig>>,
    yt_script_tabs: Mutex<HashSet<TabId>>,
}

impl BrowserAdblockState {
    pub fn mark_yt_script_attached(&self, tab_id: TabId) {
        self.yt_script_tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tab_id);
    }

    pub fn on_tab_closed(&self, tab_id: TabId) {
        self.yt_script_tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tab_id);
    }
}

pub fn normalize_host(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

fn config_path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|err| format!("failed to locate app_data_dir: {err}"))?;
    Ok(dir.join("browser-adblock.json"))
}

fn load_config_at(path: &Path) -> Result<AdblockConfig, String> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            if raw.trim().is_empty() {
                return Ok(AdblockConfig::default());
            }
            serde_json::from_str(&raw)
                .map_err(|err| format!("corrupt adblock config file: {err}"))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AdblockConfig::default()),
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

fn save_config_at(path: &Path, config: &AdblockConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let payload = serde_json::to_vec_pretty(config)
        .map_err(|err| format!("failed to serialize adblock config: {err}"))?;

    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("browser-adblock"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|err| format!("failed to create temp adblock file: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("failed to set temp adblock permissions: {err}"))?;
    }
    file.write_all(&payload)
        .and_then(|()| file.sync_all())
        .map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            format!("failed to write adblock config: {err}")
        })?;
    drop(file);

    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to finalize adblock config: {err}")
    })
}

fn with_config<R: Runtime, T>(
    app: &AppHandle<R>,
    state: &BrowserAdblockState,
    persist: bool,
    f: impl FnOnce(&mut AdblockConfig) -> T,
) -> Result<T, String> {
    let path = config_path(app)?;
    let mut guard = state.config.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(load_config_at(&path).unwrap_or_default());
    }
    let cfg = guard.as_mut().expect("config initialized");
    let res = f(cfg);
    if persist {
        save_config_at(&path, cfg)?;
    }
    Ok(res)
}

fn escape_webkit_host_regex(host: &str) -> String {
    let mut out = String::with_capacity(host.len() + 8);
    for ch in host.chars() {
        match ch {
            '.' | '-' | '+' | '*' | '?' | '[' | ']' | '(' | ')' | '{' | '}' | '^' | '$'
            | '\\' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    out
}

/// Generate WebKit Content Blocker JSON array and total blocking/cosmetic rule count.
pub fn content_blocker_rules_json(allowlisted_hosts: &BTreeSet<String>) -> (String, u32) {
    let mut rules: Vec<serde_json::Value> = Vec::with_capacity(
        AD_DOMAINS.len() + YOUTUBE_AD_PATHS.len() + 3,
    );

    for domain in AD_DOMAINS {
        let escaped = escape_webkit_host_regex(domain);
        rules.push(serde_json::json!({
            "trigger": {
                "url-filter": format!("^https?://([^/]+\\.)?{escaped}/"),
                "load-type": ["third-party"],
                // Omit "document" so intentional top-level clicks on Google sponsored/shopping
                // redirects can complete while ad scripts/trackers/frames stay blocked.
                "resource-type": [
                    "script",
                    "image",
                    "style-sheet",
                    "raw",
                    "font",
                    "media",
                    "svg-document",
                    "popup",
                ],
            },
            "action": { "type": "block" },
        }));
    }

    for pattern in YOUTUBE_AD_PATHS {
        rules.push(serde_json::json!({
            "trigger": {
                "url-filter": pattern,
                "if-domain": ["*youtube.com", "*youtu.be"],
            },
            "action": { "type": "block" },
        }));
    }

    rules.push(serde_json::json!({
        "trigger": { "url-filter": ".*" },
        "action": {
            "type": "css-display-none",
            "selector": GENERAL_COSMETIC_SELECTOR,
        },
    }));

    rules.push(serde_json::json!({
        "trigger": {
            "url-filter": ".*",
            "if-domain": ["*youtube.com", "*youtu.be"],
        },
        "action": {
            "type": "css-display-none",
            "selector": YOUTUBE_COSMETIC_SELECTOR,
        },
    }));

    let active_rule_count = rules.len() as u32;

    if !allowlisted_hosts.is_empty() {
        let top_urls: Vec<String> = allowlisted_hosts
            .iter()
            .map(|host| {
                format!(
                    "https?://([^/]+\\.)?{}(:[0-9]+)?/.*",
                    escape_webkit_host_regex(host)
                )
            })
            .collect();
        rules.push(serde_json::json!({
            "trigger": {
                "url-filter": ".*",
                "if-top-url": top_urls,
            },
            "action": { "type": "ignore-previous-rules" },
        }));
    }

    let json = serde_json::to_string(&rules).unwrap_or_else(|_| "[]".to_string());
    (json, active_rule_count)
}

fn config_snapshot<R: Runtime>(
    app: &AppHandle<R>,
    state: &BrowserAdblockState,
) -> AdblockConfig {
    with_config(app, state, false, |cfg| cfg.clone()).unwrap_or_default()
}

pub fn is_enabled_for_app<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Some(state) = app.try_state::<BrowserAdblockState>() else {
        return true;
    };
    config_snapshot(app, &state).enabled
}

pub fn is_effective_for_app<R: Runtime>(app: &AppHandle<R>, url: &str) -> bool {
    let Some(state) = app.try_state::<BrowserAdblockState>() else {
        return true;
    };
    let cfg = config_snapshot(app, &state);
    if !cfg.enabled {
        return false;
    }
    let host_paused = normalize_host(url).is_some_and(|h| cfg.allowlisted_hosts.contains(&h));
    !host_paused
}

pub fn status_for_config(cfg: &AdblockConfig, url: Option<&str>) -> BrowserAdblockStatus {
    let site_host = url.and_then(normalize_host);
    let site_paused = site_host
        .as_ref()
        .is_some_and(|h| cfg.allowlisted_hosts.contains(h));
    let (_, rule_count) = content_blocker_rules_json(&cfg.allowlisted_hosts);
    BrowserAdblockStatus {
        enabled: cfg.enabled,
        site_paused,
        site_host,
        rule_count,
    }
}

/// Update `sessionStorage.__terux_ab` for YouTube runtime script gating.
pub fn sync_page_flag(child: &Webview, active: bool) {
    let script = if active {
        "try{if(window.sessionStorage)window.sessionStorage.removeItem('__terux_ab');}catch(_){}"
    } else {
        "try{if(window.sessionStorage)window.sessionStorage.setItem('__terux_ab','0');}catch(_){}"
    };
    let _ = child.eval(script);
}

#[cfg(target_os = "macos")]
mod imp {
    use std::panic::AssertUnwindSafe;
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, sel};
    use objc2_foundation::NSString;
    use tauri::Webview;

    use super::{ADBLOCK_LIST_ID, BrowserAdblockState, YOUTUBE_ADBLOCK_SCRIPT};
    use terax_state::workspace::TabId;

    pub fn apply_webkit_rules(
        child: &Webview,
        tab_id: TabId,
        state: &BrowserAdblockState,
        enabled: bool,
        rules_json: String,
    ) {
        let should_attach_script = enabled
            && state
                .yt_script_tabs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(tab_id);

        let _ = child.with_webview(move |platform| {
            let _ = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let wk = &*platform.inner().cast::<AnyObject>();
                let config: *mut AnyObject = msg_send![wk, configuration];
                let Some(config_ref) =
                    NonNull::new(config).and_then(|p| Retained::retain(p.as_ptr()))
                else {
                    return;
                };
                let ucc: *mut AnyObject = msg_send![&*config_ref, userContentController];
                let Some(ucc_ref) =
                    NonNull::new(ucc).and_then(|p| Retained::retain(p.as_ptr()))
                else {
                    return;
                };

                // Only removes WKContentRuleList instances; preserves wry's internal user scripts.
                let _: () = msg_send![&*ucc_ref, removeAllContentRuleLists];

                if !enabled {
                    return;
                }

                if should_attach_script {
                    if let Some(script_cls) = AnyClass::get(c"WKUserScript") {
                        let ns_src = NSString::from_str(YOUTUBE_ADBLOCK_SCRIPT);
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

                let ns_id = NSString::from_str(ADBLOCK_LIST_ID);
                let ns_rules = NSString::from_str(&rules_json);
                let block_ucc = ucc_ref.clone();
                let block = RcBlock::new(move |rule_list: *mut AnyObject, _err: *mut AnyObject| {
                    if !rule_list.is_null() {
                        let _ = objc2::exception::catch(AssertUnwindSafe(|| {
                            let _: () = msg_send![&*block_ucc, addContentRuleList: rule_list];
                        }));
                    }
                });
                let _: () = msg_send![
                    &*store_ref,
                    compileContentRuleListForIdentifier: &*ns_id,
                    encodedContentRuleList: &*ns_rules,
                    completionHandler: &*block
                ];
            }));
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use tauri::Webview;
    use terax_state::workspace::TabId;

    use super::BrowserAdblockState;

    pub fn apply_webkit_rules(
        _child: &Webview,
        _tab_id: TabId,
        _state: &BrowserAdblockState,
        _enabled: bool,
        _rules_json: String,
    ) {
    }
}

/// Apply current ad-blocker rules and YouTube script flag to one browser child webview.
pub fn apply_to_webview(
    app: &AppHandle,
    child: &Webview,
    tab_id: TabId,
    state: &BrowserAdblockState,
    current_url: Option<&str>,
) {
    let cfg = config_snapshot(app, state);
    let active_for_site = if !cfg.enabled {
        false
    } else if let Some(url) = current_url {
        !normalize_host(url).is_some_and(|h| cfg.allowlisted_hosts.contains(&h))
    } else {
        true
    };
    sync_page_flag(child, active_for_site);
    let (rules_json, _) = content_blocker_rules_json(&cfg.allowlisted_hosts);
    imp::apply_webkit_rules(child, tab_id, state, cfg.enabled, rules_json);
}

fn apply_to_all_tabs(
    app: &AppHandle,
    browser_state: &super::BrowserState,
    adblock_state: &BrowserAdblockState,
) {
    for snap in browser_state.list() {
        if let Some(child) = app.get_webview(&super::webview_label(snap.tab_id)) {
            apply_to_webview(
                app,
                &child,
                snap.tab_id,
                adblock_state,
                Some(snap.url.as_str()),
            );
        }
    }
}

#[tauri::command]
#[specta::specta]
pub async fn browser_adblock_status(
    webview: Webview,
    adblock_state: State<'_, BrowserAdblockState>,
    url: Option<String>,
) -> Result<BrowserAdblockStatus, String> {
    super::require_main(&webview)?;
    let cfg = config_snapshot(webview.app_handle(), &adblock_state);
    Ok(status_for_config(&cfg, url.as_deref()))
}

#[tauri::command]
#[specta::specta]
pub async fn browser_adblock_set_enabled(
    webview: Webview,
    browser_state: State<'_, super::BrowserState>,
    adblock_state: State<'_, BrowserAdblockState>,
    enabled: bool,
    active_url: Option<String>,
) -> Result<BrowserAdblockStatus, String> {
    super::require_main(&webview)?;
    let app = webview.app_handle();
    let cfg = with_config(app, &adblock_state, true, |c| {
        c.enabled = enabled;
        c.clone()
    })?;
    apply_to_all_tabs(app, &browser_state, &adblock_state);
    Ok(status_for_config(&cfg, active_url.as_deref()))
}

#[tauri::command]
#[specta::specta]
pub async fn browser_adblock_toggle_site(
    webview: Webview,
    browser_state: State<'_, super::BrowserState>,
    adblock_state: State<'_, BrowserAdblockState>,
    url: String,
) -> Result<BrowserAdblockStatus, String> {
    super::require_main(&webview)?;
    let host = normalize_host(&url)
        .ok_or_else(|| "per-site pause requires an HTTP or HTTPS page".to_string())?;
    let app = webview.app_handle();
    let cfg = with_config(app, &adblock_state, true, |c| {
        if c.allowlisted_hosts.contains(&host) {
            c.allowlisted_hosts.remove(&host);
        } else {
            c.allowlisted_hosts.insert(host.clone());
        }
        c.clone()
    })?;
    apply_to_all_tabs(app, &browser_state, &adblock_state);
    Ok(status_for_config(&cfg, Some(&url)))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use tempfile::TempDir;

    use super::{
        AdblockConfig, YOUTUBE_ADBLOCK_SCRIPT, content_blocker_rules_json, load_config_at,
        normalize_host, save_config_at, status_for_config,
    };

    #[test]
    fn generates_valid_webkit_content_blocker_rules_and_allowlist_override() {
        let empty = BTreeSet::new();
        let (json, count) = content_blocker_rules_json(&empty);
        assert!(count >= 40);
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        let arr = parsed.as_array().expect("rule array");
        assert_eq!(arr.len(), count as usize);
        for rule in arr {
            assert!(rule["trigger"]["url-filter"].is_string());
            assert!(rule["action"]["type"].is_string());
            if rule["trigger"]["load-type"].is_array() {
                let rtypes = rule["trigger"]["resource-type"]
                    .as_array()
                    .expect("ad domain rule specifies resource-type");
                assert!(
                    !rtypes.iter().any(|v| v.as_str() == Some("document")),
                    "top-level document navigations must not be blocked: {rule}"
                );
            }
        }

        let mut allowlisted = BTreeSet::new();
        allowlisted.insert("docs.rs".to_string());
        let (json_with_allow, count_with_allow) = content_blocker_rules_json(&allowlisted);
        assert_eq!(count_with_allow, count);
        let arr2: Vec<serde_json::Value> =
            serde_json::from_str(&json_with_allow).expect("valid allowlist json");
        let last = arr2.last().expect("ignore-previous-rules rule");
        assert_eq!(last["action"]["type"], "ignore-previous-rules");
        let top_urls = last["trigger"]["if-top-url"].as_array().expect("if-top-url");
        assert_eq!(
            top_urls[0],
            "https?://([^/]+\\.)?docs\\.rs(:[0-9]+)?/.*"
        );
    }

    #[test]
    fn normalizes_hosts_and_computes_site_pause_status() {
        assert_eq!(
            normalize_host("https://www.YouTube.com/watch?v=123"),
            Some("www.youtube.com".to_string())
        );
        assert_eq!(
            normalize_host("http://localhost:5173/"),
            Some("localhost".to_string())
        );
        assert_eq!(normalize_host("file:///tmp/index.html"), None);

        let mut cfg = AdblockConfig::default();
        cfg.allowlisted_hosts.insert("example.com".to_string());
        let paused = status_for_config(&cfg, Some("https://example.com/blog"));
        assert!(paused.enabled);
        assert!(paused.site_paused);
        assert_eq!(paused.site_host.as_deref(), Some("example.com"));

        let active = status_for_config(&cfg, Some("https://www.youtube.com/watch?v=1"));
        assert!(!active.site_paused);
        assert_eq!(active.site_host.as_deref(), Some("www.youtube.com"));
    }

    #[test]
    fn persists_adblock_config_and_guards_youtube_script() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("browser-adblock.json");
        let mut cfg = AdblockConfig {
            version: 1,
            enabled: false,
            allowlisted_hosts: BTreeSet::new(),
        };
        cfg.allowlisted_hosts.insert("youtube.com".into());
        save_config_at(&path, &cfg).expect("save");
        let loaded = load_config_at(&path).expect("load");
        assert_eq!(loaded, cfg);

        assert!(YOUTUBE_ADBLOCK_SCRIPT.contains("youtube\\.com"));
        assert!(YOUTUBE_ADBLOCK_SCRIPT.contains("__terux_ab"));
        assert!(YOUTUBE_ADBLOCK_SCRIPT.contains("adPlacements"));
        assert!(YOUTUBE_ADBLOCK_SCRIPT.contains("MutationObserver"));
    }
}
