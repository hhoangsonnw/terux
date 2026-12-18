pub mod credentials;
pub mod providers;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use credentials::{CredentialLoadResult, load_claude_credentials, load_codex_credentials};
use providers::{CLAUDE_USAGE_URL, CODEX_USAGE_URL, FetchOutcome, build_http_client, fetch_claude_usage, fetch_codex_usage};

const MAX_PERCENT: f64 = 999.0;
pub const CACHE_TTL_MS: i64 = 60_000;
pub const ERROR_CACHE_TTL_MS: i64 = 10_000;
pub const FORCE_MIN_INTERVAL_MS: i64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ProviderQuotaStatus {
    Ok,
    DetectedNoApi,
    NotLoggedIn,
    AuthExpired,
    ApiKeyOnly,
    RateLimited,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    pub used_percent: f64,
    pub resets_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QuotaCredits {
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub balance: Option<f64>,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuota {
    pub id: String,
    pub name: String,
    pub detected: bool,
    pub live_supported: bool,
    pub status: ProviderQuotaStatus,
    pub plan: Option<String>,
    pub windows: Vec<QuotaWindow>,
    pub credits: Option<QuotaCredits>,
    pub stale: bool,
    pub message: Option<String>,
    pub updated_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub providers: Vec<ProviderQuota>,
    pub fetched_at_ms: i64,
}

/// Normalizes an API percentage value into `[0.0, 999.0]`.
pub fn sanitize_percent(raw: f64) -> f64 {
    if !raw.is_finite() || raw < 0.0 {
        0.0
    } else {
        raw.min(MAX_PERCENT)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub binaries: &'static [&'static str],
    pub live_supported: bool,
}

pub const PROVIDER_SPECS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "claude",
        name: "Claude Code",
        binaries: &["claude"],
        live_supported: true,
    },
    ProviderSpec {
        id: "codex",
        name: "Codex",
        binaries: &["codex"],
        live_supported: true,
    },
    ProviderSpec {
        id: "gemini",
        name: "Gemini",
        binaries: &["gemini"],
        live_supported: false,
    },
    ProviderSpec {
        id: "agy",
        name: "Antigravity",
        binaries: &["agy", "antigravity"],
        live_supported: false,
    },
    ProviderSpec {
        id: "cursor",
        name: "Cursor",
        binaries: &["cursor-agent", "agent"],
        live_supported: false,
    },
    ProviderSpec {
        id: "opencode",
        name: "OpenCode",
        binaries: &["opencode"],
        live_supported: false,
    },
    ProviderSpec {
        id: "qwen",
        name: "Qwen",
        binaries: &["qwen"],
        live_supported: false,
    },
    ProviderSpec {
        id: "copilot",
        name: "Copilot",
        binaries: &["copilot", "github-copilot-cli"],
        live_supported: false,
    },
];

/// Builds an ordered, deduplicated list of directories to scan for agent CLIs.
/// Standard user-local directories are included so GUI launches without login shell
/// PATH initialization still detect installed binaries.
pub fn build_search_dirs(path_env: Option<&OsStr>, home_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
            dirs.push(dir);
        }
    };

    if let Some(raw_path) = path_env {
        for entry in std::env::split_paths(raw_path) {
            push(entry);
        }
    }

    if let Some(home) = home_dir {
        push(home.join(".local/bin"));
        push(home.join(".npm-global/bin"));
        push(home.join(".opencode/bin"));
        push(home.join(".cargo/bin"));
        push(home.join(".bun/bin"));
        push(home.join(".volta/bin"));
        #[cfg(target_os = "macos")]
        push(home.join("Library/pnpm"));
        #[cfg(all(unix, not(target_os = "macos")))]
        push(home.join(".local/share/pnpm"));
    }

    #[cfg(unix)]
    {
        for sys in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
            push(PathBuf::from(sys));
        }
    }

    dirs
}

/// Resolves an executable binary inside `dirs`, verifying executable permissions on Unix.
pub fn find_binary_in_dirs(bin: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    if bin.trim().is_empty() || bin.contains('/') || bin.contains('\\') {
        return None;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        for dir in dirs {
            let candidate = dir.join(bin);
            let Ok(meta) = std::fs::metadata(&candidate) else {
                continue;
            };
            if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
                return Some(candidate);
            }
        }
        None
    }

    #[cfg(windows)]
    {
        for dir in dirs {
            for ext in ["", ".exe", ".cmd", ".bat", ".com"] {
                let candidate = dir.join(format!("{bin}{ext}"));
                if std::fs::metadata(&candidate).is_ok_and(|meta| meta.is_file()) {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

/// Detects whether each known provider CLI binary exists in `dirs`.
pub fn detect_installed_providers_in(dirs: &[PathBuf]) -> Vec<(&'static ProviderSpec, bool)> {
    PROVIDER_SPECS
        .iter()
        .map(|spec| {
            let found = spec
                .binaries
                .iter()
                .any(|bin| find_binary_in_dirs(bin, dirs).is_some());
            (spec, found)
        })
        .collect()
}

/// Detects installed provider CLIs on the host machine using PATH plus standard user bins.
pub fn detect_installed_providers() -> Vec<(&'static ProviderSpec, bool)> {
    let path_env = std::env::var_os("PATH");
    let home = dirs::home_dir();
    let dirs = build_search_dirs(path_env.as_deref(), home.as_deref());
    detect_installed_providers_in(&dirs)
}

#[derive(Default)]
struct QuotaCache {
    snapshot: Option<QuotaSnapshot>,
    last_good: HashMap<String, ProviderQuota>,
    cooldown_until_ms: HashMap<String, i64>,
    token_fingerprints: HashMap<String, [u8; 8]>,
}

fn token_fingerprint(token: &str) -> [u8; 8] {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}

fn sync_provider_fingerprint(cache: &mut QuotaCache, id: &str, fingerprint: Option<[u8; 8]>) {
    let prev = cache.token_fingerprints.get(id).copied();
    if prev != fingerprint {
        cache.last_good.remove(id);
        cache.cooldown_until_ms.remove(id);
        match fingerprint {
            Some(fp) => {
                cache.token_fingerprints.insert(id.to_owned(), fp);
            }
            None => {
                cache.token_fingerprints.remove(id);
            }
        }
    }
}

fn sync_fingerprint_from_auth<T>(
    cache: &mut QuotaCache,
    id: &str,
    detected: bool,
    auth: Option<&CredentialLoadResult<T>>,
    token_of: impl FnOnce(&T) -> &str,
) {
    if !detected {
        sync_provider_fingerprint(cache, id, None);
        return;
    }
    let Some(res) = auth else {
        return;
    };
    match res {
        CredentialLoadResult::Loaded(creds) => {
            sync_provider_fingerprint(cache, id, Some(token_fingerprint(token_of(creds))));
        }
        CredentialLoadResult::NotLoggedIn
        | CredentialLoadResult::AuthExpired { .. }
        | CredentialLoadResult::ApiKeyOnly => {
            sync_provider_fingerprint(cache, id, None);
        }
        // Keep last_good and cooldown intact on transient file/keychain read errors.
        CredentialLoadResult::Error(_) => {}
    }
}

enum LiveResolution {
    Outcome(FetchOutcome),
    NotLoggedIn { message: String },
    ApiKeyOnly { message: String },
}

pub struct QuotaService {
    client: OnceLock<Result<reqwest::Client, String>>,
    inflight: tokio::sync::Mutex<()>,
    cache: Mutex<QuotaCache>,
}

impl Default for QuotaService {
    fn default() -> Self {
        Self {
            client: OnceLock::new(),
            inflight: tokio::sync::Mutex::new(()),
            cache: Mutex::new(QuotaCache::default()),
        }
    }
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn find_spec(id: &str) -> &'static ProviderSpec {
    PROVIDER_SPECS
        .iter()
        .find(|spec| spec.id == id)
        .expect("known live provider spec")
}

fn undetected_live_provider(spec: &ProviderSpec) -> ProviderQuota {
    ProviderQuota {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        detected: false,
        live_supported: true,
        status: ProviderQuotaStatus::NotLoggedIn,
        plan: None,
        windows: Vec::new(),
        credits: None,
        stale: false,
        message: None,
        updated_at_ms: None,
    }
}

fn non_live_provider(spec: &ProviderSpec, detected: bool) -> ProviderQuota {
    ProviderQuota {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        detected,
        live_supported: false,
        status: ProviderQuotaStatus::DetectedNoApi,
        plan: None,
        windows: Vec::new(),
        credits: None,
        stale: false,
        message: detected.then(|| "Detected · Usage N/A".to_owned()),
        updated_at_ms: None,
    }
}

fn preserved_or_empty(
    cache: &QuotaCache,
    spec: &ProviderSpec,
    status: ProviderQuotaStatus,
    message: &str,
    now_ms: i64,
) -> ProviderQuota {
    if let Some(prev) = cache.last_good.get(spec.id).cloned() {
        return ProviderQuota {
            status,
            stale: true,
            message: Some(message.to_owned()),
            ..prev
        };
    }
    ProviderQuota {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        detected: true,
        live_supported: true,
        status,
        plan: None,
        windows: Vec::new(),
        credits: None,
        stale: false,
        message: Some(message.to_owned()),
        updated_at_ms: Some(now_ms),
    }
}

fn apply_live_resolution(
    cache: &mut QuotaCache,
    spec: &ProviderSpec,
    detected: bool,
    resolution: Option<LiveResolution>,
    now_ms: i64,
) -> ProviderQuota {
    if !detected {
        cache.last_good.remove(spec.id);
        cache.cooldown_until_ms.remove(spec.id);
        return undetected_live_provider(spec);
    }

    let Some(res) = resolution else {
        return preserved_or_empty(
            cache,
            spec,
            ProviderQuotaStatus::RateLimited,
            "Rate limited - using cached usage",
            now_ms,
        );
    };

    match res {
        LiveResolution::Outcome(FetchOutcome::Ok(mut quota)) => {
            quota.detected = true;
            quota.live_supported = true;
            quota.stale = false;
            quota.updated_at_ms.get_or_insert(now_ms);
            cache.cooldown_until_ms.remove(spec.id);
            cache.last_good.insert(spec.id.to_owned(), quota.clone());
            quota
        }
        LiveResolution::Outcome(FetchOutcome::AuthExpired { plan, message }) => {
            cache.last_good.remove(spec.id);
            cache.cooldown_until_ms.remove(spec.id);
            ProviderQuota {
                id: spec.id.to_owned(),
                name: spec.name.to_owned(),
                detected: true,
                live_supported: true,
                status: ProviderQuotaStatus::AuthExpired,
                plan,
                windows: Vec::new(),
                credits: None,
                stale: false,
                message: Some(message),
                updated_at_ms: Some(now_ms),
            }
        }
        LiveResolution::Outcome(FetchOutcome::RateLimited { retry_after_secs }) => {
            let until = now_ms.saturating_add((retry_after_secs as i64).saturating_mul(1000));
            cache.cooldown_until_ms.insert(spec.id.to_owned(), until);
            preserved_or_empty(
                cache,
                spec,
                ProviderQuotaStatus::RateLimited,
                "Rate limited - using cached usage",
                now_ms,
            )
        }
        LiveResolution::Outcome(FetchOutcome::Error(err)) => {
            preserved_or_empty(cache, spec, ProviderQuotaStatus::Error, &err, now_ms)
        }
        LiveResolution::NotLoggedIn { message } => {
            cache.last_good.remove(spec.id);
            cache.cooldown_until_ms.remove(spec.id);
            ProviderQuota {
                id: spec.id.to_owned(),
                name: spec.name.to_owned(),
                detected: true,
                live_supported: true,
                status: ProviderQuotaStatus::NotLoggedIn,
                plan: None,
                windows: Vec::new(),
                credits: None,
                stale: false,
                message: Some(message),
                updated_at_ms: Some(now_ms),
            }
        }
        LiveResolution::ApiKeyOnly { message } => {
            cache.last_good.remove(spec.id);
            cache.cooldown_until_ms.remove(spec.id);
            ProviderQuota {
                id: spec.id.to_owned(),
                name: spec.name.to_owned(),
                detected: true,
                live_supported: true,
                status: ProviderQuotaStatus::ApiKeyOnly,
                plan: None,
                windows: Vec::new(),
                credits: None,
                stale: false,
                message: Some(message),
                updated_at_ms: Some(now_ms),
            }
        }
    }
}

impl QuotaService {
    fn http_client(&self) -> Result<&reqwest::Client, String> {
        self.client
            .get_or_init(build_http_client)
            .as_ref()
            .map_err(Clone::clone)
    }

    fn cached_snapshot_if_fresh(&self, force: bool, now_ms: i64) -> Option<QuotaSnapshot> {
        let guard = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        guard.snapshot.as_ref().and_then(|snap| {
            let min_age = if force {
                FORCE_MIN_INTERVAL_MS
            } else if snap.providers.iter().any(|p| {
                p.detected && p.live_supported && p.status == ProviderQuotaStatus::Error
            }) {
                ERROR_CACHE_TTL_MS
            } else {
                CACHE_TTL_MS
            };
            let age = now_ms - snap.fetched_at_ms;
            (age >= 0 && age < min_age).then(|| snap.clone())
        })
    }

    fn in_cooldown(&self, id: &str, now_ms: i64) -> bool {
        let guard = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .cooldown_until_ms
            .get(id)
            .is_some_and(|&until| until > now_ms)
    }

    fn store_live_snapshot(
        &self,
        now_ms: i64,
        detected: &[(&'static ProviderSpec, bool)],
        claude_res: Option<LiveResolution>,
        codex_res: Option<LiveResolution>,
    ) -> QuotaSnapshot {
        let detected_map: HashMap<&str, bool> =
            detected.iter().map(|(spec, ok)| (spec.id, *ok)).collect();
        let claude_detected = detected_map.get("claude").copied().unwrap_or(false);
        let codex_detected = detected_map.get("codex").copied().unwrap_or(false);

        let mut claude_res = claude_res;
        let mut codex_res = codex_res;
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let mut providers = Vec::with_capacity(PROVIDER_SPECS.len());
        for spec in PROVIDER_SPECS {
            let is_detected = detected_map.get(spec.id).copied().unwrap_or(false);
            let entry = match spec.id {
                "claude" => apply_live_resolution(
                    &mut cache,
                    find_spec("claude"),
                    claude_detected,
                    claude_res.take(),
                    now_ms,
                ),
                "codex" => apply_live_resolution(
                    &mut cache,
                    find_spec("codex"),
                    codex_detected,
                    codex_res.take(),
                    now_ms,
                ),
                _ => non_live_provider(spec, is_detected),
            };
            providers.push(entry);
        }

        let snapshot = QuotaSnapshot {
            providers,
            fetched_at_ms: now_ms,
        };
        cache.snapshot = Some(snapshot.clone());
        snapshot
    }

    /// Computes a quota snapshot with singleflight coalescing, cache TTL, token-scoped
    /// cooldowns, and an injectable async fetcher callback for unit tests.
    pub async fn snapshot_with_tokens<F, Fut>(
        &self,
        force: bool,
        now_ms: i64,
        detected: Vec<(&'static ProviderSpec, bool)>,
        token_keys: (Option<&str>, Option<&str>),
        fetch_live: F,
    ) -> QuotaSnapshot
    where
        F: Fn(&'static str, bool) -> Fut,
        Fut: Future<Output = FetchOutcome>,
    {
        if let Some(cached) = self.cached_snapshot_if_fresh(force, now_ms) {
            return cached;
        }
        let _inflight_guard = self.inflight.lock().await;
        if let Some(cached) = self.cached_snapshot_if_fresh(force, now_ms) {
            return cached;
        }

        let is_detected = |id: &str| detected.iter().any(|(spec, ok)| spec.id == id && *ok);
        let claude_detected = is_detected("claude");
        let codex_detected = is_detected("codex");
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            sync_provider_fingerprint(
                &mut cache,
                "claude",
                claude_detected
                    .then_some(token_keys.0)
                    .flatten()
                    .map(token_fingerprint),
            );
            sync_provider_fingerprint(
                &mut cache,
                "codex",
                codex_detected
                    .then_some(token_keys.1)
                    .flatten()
                    .map(token_fingerprint),
            );
        }

        let claude_cooldown = self.in_cooldown("claude", now_ms);
        let codex_cooldown = self.in_cooldown("codex", now_ms);

        let claude_fut = async {
            if !claude_detected || claude_cooldown {
                None
            } else {
                Some(LiveResolution::Outcome(
                    fetch_live("claude", claude_detected).await,
                ))
            }
        };
        let codex_fut = async {
            if !codex_detected || codex_cooldown {
                None
            } else {
                Some(LiveResolution::Outcome(
                    fetch_live("codex", codex_detected).await,
                ))
            }
        };
        let (claude_res, codex_res) = tokio::join!(claude_fut, codex_fut);

        self.store_live_snapshot(now_ms, &detected, claude_res, codex_res)
    }

    pub async fn snapshot_with<F, Fut>(
        &self,
        force: bool,
        now_ms: i64,
        detected: Vec<(&'static ProviderSpec, bool)>,
        fetch_live: F,
    ) -> QuotaSnapshot
    where
        F: Fn(&'static str, bool) -> Fut,
        Fut: Future<Output = FetchOutcome>,
    {
        self.snapshot_with_tokens(
            force,
            now_ms,
            detected,
            (Some("test-claude"), Some("test-codex")),
            fetch_live,
        )
        .await
    }

    /// Detects installed CLIs, reads local Claude/Codex credentials read-only,
    /// and queries live usage APIs with token-scoped caching and backoff.
    pub async fn snapshot(&self, force: bool) -> QuotaSnapshot {
        let initial_now = current_epoch_ms();
        if let Some(cached) = self.cached_snapshot_if_fresh(force, initial_now) {
            return cached;
        }
        let _inflight_guard = self.inflight.lock().await;
        let now_ms = current_epoch_ms();
        if let Some(cached) = self.cached_snapshot_if_fresh(force, now_ms) {
            return cached;
        }

        let (detected, claude_auth, codex_auth) = match tokio::task::spawn_blocking(move || {
            let detected = detect_installed_providers();
            let claude_detected = detected.iter().any(|(s, ok)| s.id == "claude" && *ok);
            let codex_detected = detected.iter().any(|(s, ok)| s.id == "codex" && *ok);
            let claude_auth = if claude_detected {
                Some(load_claude_credentials(now_ms, true, force))
            } else {
                None
            };
            let codex_auth = if codex_detected {
                Some(load_codex_credentials(now_ms))
            } else {
                None
            };
            (detected, claude_auth, codex_auth)
        })
        .await
        {
            Ok(tuple) => tuple,
            Err(_) => {
                let detected = PROVIDER_SPECS.iter().map(|s| (s, false)).collect::<Vec<_>>();
                return self.store_live_snapshot(now_ms, &detected, None, None);
            }
        };

        let claude_detected = detected.iter().any(|(s, ok)| s.id == "claude" && *ok);
        let codex_detected = detected.iter().any(|(s, ok)| s.id == "codex" && *ok);
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            sync_fingerprint_from_auth(
                &mut cache,
                "claude",
                claude_detected,
                claude_auth.as_ref(),
                |c| c.access_token(),
            );
            sync_fingerprint_from_auth(&mut cache, "codex", codex_detected, codex_auth.as_ref(), |c| {
                c.access_token()
            });
        }

        let claude_cooldown = self.in_cooldown("claude", now_ms);
        let codex_cooldown = self.in_cooldown("codex", now_ms);

        let claude_fut = async {
            let auth = claude_auth?;
            if claude_cooldown && matches!(auth, CredentialLoadResult::Loaded(_)) {
                return None;
            }
            Some(match auth {
                CredentialLoadResult::Loaded(creds) => match self.http_client() {
                    Ok(client) => LiveResolution::Outcome(
                        fetch_claude_usage(client, CLAUDE_USAGE_URL, &creds, now_ms).await,
                    ),
                    Err(err) => LiveResolution::Outcome(FetchOutcome::Error(err)),
                },
                CredentialLoadResult::NotLoggedIn => LiveResolution::NotLoggedIn {
                    message: "Not signed in".to_owned(),
                },
                CredentialLoadResult::AuthExpired { plan } => {
                    LiveResolution::Outcome(FetchOutcome::AuthExpired {
                        plan,
                        message: "Token expired - run claude to refresh".to_owned(),
                    })
                }
                CredentialLoadResult::ApiKeyOnly => LiveResolution::ApiKeyOnly {
                    message: "API key auth - usage N/A".to_owned(),
                },
                CredentialLoadResult::Error(msg) => {
                    LiveResolution::Outcome(FetchOutcome::Error(msg))
                }
            })
        };

        let codex_fut = async {
            let auth = codex_auth?;
            if codex_cooldown && matches!(auth, CredentialLoadResult::Loaded(_)) {
                return None;
            }
            Some(match auth {
                CredentialLoadResult::Loaded(creds) => match self.http_client() {
                    Ok(client) => LiveResolution::Outcome(
                        fetch_codex_usage(client, CODEX_USAGE_URL, &creds, now_ms).await,
                    ),
                    Err(err) => LiveResolution::Outcome(FetchOutcome::Error(err)),
                },
                CredentialLoadResult::NotLoggedIn => LiveResolution::NotLoggedIn {
                    message: "Not signed in".to_owned(),
                },
                CredentialLoadResult::AuthExpired { plan } => {
                    LiveResolution::Outcome(FetchOutcome::AuthExpired {
                        plan,
                        message: "Token expired - run codex to refresh".to_owned(),
                    })
                }
                CredentialLoadResult::ApiKeyOnly => LiveResolution::ApiKeyOnly {
                    message: "API key auth - usage N/A".to_owned(),
                },
                CredentialLoadResult::Error(msg) => {
                    LiveResolution::Outcome(FetchOutcome::Error(msg))
                }
            })
        };

        let (claude_res, codex_res) = tokio::join!(claude_fut, codex_fut);
        self.store_live_snapshot(now_ms, &detected, claude_res, codex_res)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn quota_snapshot(
    state: tauri::State<'_, QuotaService>,
    force: Option<bool>,
) -> Result<QuotaSnapshot, String> {
    Ok(state.snapshot(force.unwrap_or(false)).await)
}
