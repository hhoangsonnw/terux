use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use serde_json::Value;

const TIMESTAMP_SECONDS_THRESHOLD: i64 = 100_000_000_000;
const MAX_REDACTED_MESSAGE_CHARS: usize = 160;
const MAX_PLAN_LABEL_CHARS: usize = 24;

#[cfg(target_os = "macos")]
const CLAUDE_KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
#[cfg(target_os = "macos")]
static KEYCHAIN_DENIED: AtomicBool = AtomicBool::new(false);

/// Read-only OAuth credentials loaded for Claude Code.
#[derive(Clone, PartialEq, Eq)]
pub struct ClaudeCredentials {
    access_token: String,
    pub subscription_type: Option<String>,
    pub rate_limit_tier: Option<String>,
    pub expires_at_ms: Option<i64>,
}

impl fmt::Debug for ClaudeCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeCredentials")
            .field("access_token", &"<redacted>")
            .field("subscription_type", &self.subscription_type)
            .field("rate_limit_tier", &self.rate_limit_tier)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

impl ClaudeCredentials {
    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    pub fn plan_label(&self) -> Option<String> {
        format_plan_label(self.subscription_type.as_deref())
    }
}

/// Read-only OAuth credentials loaded for Codex.
#[derive(Clone, PartialEq, Eq)]
pub struct CodexCredentials {
    access_token: String,
    account_id: Option<String>,
    pub expires_at_ms: Option<i64>,
}

impl fmt::Debug for CodexCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexCredentials")
            .field("access_token", &"<redacted>")
            .field(
                "account_id",
                &self.account_id.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

impl CodexCredentials {
    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    pub fn account_id(&self) -> Option<&str> {
        self.account_id.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialLoadResult<T> {
    Loaded(T),
    NotLoggedIn,
    AuthExpired { plan: Option<String> },
    ApiKeyOnly,
    Error(String),
}

/// Normalizes a raw subscription/plan string into a short UI badge label.
pub fn format_plan_label(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "pro" => Some("Pro".to_owned()),
        "max" => Some("Max".to_owned()),
        "plus" => Some("Plus".to_owned()),
        "team" => Some("Team".to_owned()),
        "enterprise" => Some("Enterprise".to_owned()),
        "free" => Some("Free".to_owned()),
        _ if trimmed.len() <= MAX_PLAN_LABEL_CHARS
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_')) =>
        {
            let mut chars = lower.chars();
            let first = chars.next()?.to_ascii_uppercase();
            let mut out = String::with_capacity(lower.len());
            out.push(first);
            out.push_str(chars.as_str());
            Some(out)
        }
        _ => None,
    }
}

/// Scrubs credential substrings (`len >= 6`) from an error or status message and
/// bounds output to 160 characters on a valid UTF-8 boundary.
pub fn redact_secrets(message: &str, secrets: &[&str]) -> String {
    let mut sanitized = message.to_owned();
    for secret in secrets {
        let trimmed = secret.trim();
        if trimmed.len() >= 6 && sanitized.contains(trimmed) {
            sanitized = sanitized.replace(trimmed, "[redacted]");
        }
    }
    if let Some((idx, _)) = sanitized.char_indices().nth(MAX_REDACTED_MESSAGE_CHARS) {
        sanitized.truncate(idx);
    }
    sanitized
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_epoch_ms(value: Option<&Value>) -> Option<i64> {
    let raw = match value? {
        Value::Number(num) => num
            .as_i64()
            .or_else(|| num.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        _ => None,
    }?;
    if raw <= 0 {
        return None;
    }
    if raw < TIMESTAMP_SECONDS_THRESHOLD {
        Some(raw.saturating_mul(1000))
    } else {
        Some(raw)
    }
}

/// Parses Claude Code's OAuth JSON structure without including raw JSON in errors.
pub fn parse_claude_credentials_json(raw: &str, now_ms: i64) -> CredentialLoadResult<ClaudeCredentials> {
    let root: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => {
            return CredentialLoadResult::Error("malformed Claude credentials JSON".to_owned());
        }
    };
    let Some(oauth) = root.get("claudeAiOauth").and_then(Value::as_object) else {
        return CredentialLoadResult::NotLoggedIn;
    };
    let Some(access_token) = non_empty_str(oauth.get("accessToken")) else {
        return CredentialLoadResult::NotLoggedIn;
    };
    let subscription_type = non_empty_str(oauth.get("subscriptionType"));
    let rate_limit_tier = non_empty_str(oauth.get("rateLimitTier"));
    let expires_at_ms = parse_epoch_ms(oauth.get("expiresAt"));
    let plan = format_plan_label(subscription_type.as_deref());

    if expires_at_ms.is_some_and(|exp| exp <= now_ms) {
        return CredentialLoadResult::AuthExpired { plan };
    }

    CredentialLoadResult::Loaded(ClaudeCredentials {
        access_token,
        subscription_type,
        rate_limit_tier,
        expires_at_ms,
    })
}

/// Loads Claude credentials preferring `<claude_dir>/.credentials.json` when valid
/// before invoking the Keychain reader callback.
pub fn load_claude_credentials_with(
    claude_dir: &Path,
    now_ms: i64,
    read_keychain: impl FnOnce() -> Result<Option<String>, String>,
) -> CredentialLoadResult<ClaudeCredentials> {
    let creds_path = claude_dir.join(".credentials.json");
    let file_fallback = match fs::read_to_string(&creds_path) {
        Ok(raw) => {
            let parsed = parse_claude_credentials_json(&raw, now_ms);
            if matches!(parsed, CredentialLoadResult::Loaded(_)) {
                return parsed;
            }
            Some(parsed)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(_) => Some(CredentialLoadResult::Error(
            "could not read Claude credentials file".to_owned(),
        )),
    };

    match read_keychain() {
        Ok(Some(raw)) if !raw.trim().is_empty() => {
            let parsed = parse_claude_credentials_json(&raw, now_ms);
            if matches!(
                parsed,
                CredentialLoadResult::Loaded(_) | CredentialLoadResult::AuthExpired { .. }
            ) {
                return parsed;
            }
            file_fallback.unwrap_or(parsed)
        }
        Ok(_) => file_fallback.unwrap_or(CredentialLoadResult::NotLoggedIn),
        Err(err) => file_fallback.unwrap_or(CredentialLoadResult::Error(err)),
    }
}

#[cfg(target_os = "macos")]
fn read_claude_keychain(allow_keychain: bool) -> Result<Option<String>, String> {
    if !allow_keychain || KEYCHAIN_DENIED.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let account = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let Some(account) = account else {
        return Ok(None);
    };
    let entry = keyring::Entry::new(CLAUDE_KEYCHAIN_SERVICE, &account)
        .map_err(|_| "Keychain access unavailable".to_owned())?;
    match entry.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => {
            KEYCHAIN_DENIED.store(true, Ordering::Relaxed);
            Err("Keychain access unavailable".to_owned())
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn read_claude_keychain(_allow_keychain: bool) -> Result<Option<String>, String> {
    Ok(None)
}

fn resolve_claude_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".claude")))
}

/// Loads Claude Code credentials from disk/Keychain strictly read-only.
pub fn load_claude_credentials(
    now_ms: i64,
    allow_keychain: bool,
) -> CredentialLoadResult<ClaudeCredentials> {
    let Some(claude_dir) = resolve_claude_dir() else {
        return CredentialLoadResult::NotLoggedIn;
    };
    load_claude_credentials_with(&claude_dir, now_ms, || read_claude_keychain(allow_keychain))
}

/// Extracts a JWT `exp` claim normalized to epoch milliseconds, or `None` for non-JWTs.
pub fn extract_jwt_exp_ms(token: &str) -> Option<i64> {
    let mut parts = token.trim().split('.');
    let (_header, payload_b64, _sig) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .ok()?;
    let payload: Value = serde_json::from_slice(&decoded).ok()?;
    parse_epoch_ms(payload.get("exp"))
}

/// Parses Codex's `auth.json` format without including raw JSON in errors.
pub fn parse_codex_auth_json(raw: &str, now_ms: i64) -> CredentialLoadResult<CodexCredentials> {
    let root: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => return CredentialLoadResult::Error("malformed Codex auth JSON".to_owned()),
    };

    let tokens = root.get("tokens").and_then(Value::as_object);
    if let Some(access_token) = tokens.and_then(|map| non_empty_str(map.get("access_token"))) {
        let expires_at_ms = extract_jwt_exp_ms(&access_token);
        if expires_at_ms.is_some_and(|exp| exp <= now_ms) {
            return CredentialLoadResult::AuthExpired { plan: None };
        }
        let account_id = tokens.and_then(|map| non_empty_str(map.get("account_id")));
        return CredentialLoadResult::Loaded(CodexCredentials {
            access_token,
            account_id,
            expires_at_ms,
        });
    }

    let has_api_key = non_empty_str(root.get("OPENAI_API_KEY")).is_some();
    let is_api_key_mode = non_empty_str(root.get("auth_mode"))
        .is_some_and(|mode| mode.eq_ignore_ascii_case("apikey") || mode.eq_ignore_ascii_case("api_key"));
    if has_api_key || is_api_key_mode {
        CredentialLoadResult::ApiKeyOnly
    } else {
        CredentialLoadResult::NotLoggedIn
    }
}

/// Loads Codex credentials strictly read-only from `<codex_dir>/auth.json`.
pub fn load_codex_credentials_from(
    codex_dir: &Path,
    now_ms: i64,
) -> CredentialLoadResult<CodexCredentials> {
    let auth_path = codex_dir.join("auth.json");
    match fs::read_to_string(&auth_path) {
        Ok(raw) => parse_codex_auth_json(&raw, now_ms),
        Err(err) if err.kind() == ErrorKind::NotFound => CredentialLoadResult::NotLoggedIn,
        Err(_) => CredentialLoadResult::Error("could not read Codex auth file".to_owned()),
    }
}

fn resolve_codex_dir() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".codex")))
}

/// Loads Codex credentials strictly read-only from `$CODEX_HOME` or `~/.codex`.
pub fn load_codex_credentials(now_ms: i64) -> CredentialLoadResult<CodexCredentials> {
    let Some(codex_dir) = resolve_codex_dir() else {
        return CredentialLoadResult::NotLoggedIn;
    };
    load_codex_credentials_from(&codex_dir, now_ms)
}
