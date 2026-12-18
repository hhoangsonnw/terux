use std::fmt;
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use serde_json::Value;

const TIMESTAMP_SECONDS_THRESHOLD: i64 = 100_000_000_000;
const MAX_REDACTED_MESSAGE_CHARS: usize = 160;
const MAX_PLAN_LABEL_CHARS: usize = 24;
const MAX_CREDENTIAL_FILE_BYTES: usize = 1024 * 1024;
const MIN_SECRET_LEN: usize = 6;

#[cfg(target_os = "macos")]
const CLAUDE_KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
#[cfg(target_os = "macos")]
static KEYCHAIN_DENIED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
const CURSOR_KEYCHAIN_SERVICE: &str = "cursor-access-token";
#[cfg(target_os = "macos")]
const CURSOR_KEYCHAIN_ACCOUNT: &str = "cursor-user";
#[cfg(target_os = "macos")]
static CURSOR_KEYCHAIN_DENIED: AtomicBool = AtomicBool::new(false);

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
        claude_plan_label(
            self.subscription_type.as_deref(),
            self.rate_limit_tier.as_deref(),
        )
    }
}

/// Read-only OAuth credentials loaded for Codex.
#[derive(Clone, PartialEq, Eq)]
pub struct CodexCredentials {
    access_token: String,
    account_id: Option<String>,
    pub plan: Option<String>,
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
            .field("plan", &self.plan)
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

/// Read-only OAuth credentials loaded for Cursor.
#[derive(Clone, PartialEq, Eq)]
pub struct CursorCredentials {
    access_token: String,
    pub plan: Option<String>,
    pub expires_at_ms: Option<i64>,
}

impl fmt::Debug for CursorCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CursorCredentials")
            .field("access_token", &"<redacted>")
            .field("plan", &self.plan)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

impl CursorCredentials {
    pub fn access_token(&self) -> &str {
        &self.access_token
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CodexJwtClaims {
    pub expires_at_ms: Option<i64>,
    pub account_id: Option<String>,
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialLoadResult<T> {
    Loaded(T),
    NotLoggedIn,
    AuthExpired { plan: Option<String> },
    ApiKeyOnly,
    Error(String),
}

enum CredentialFileError {
    NotFound,
    Read(String),
}

fn read_bounded_file(path: &Path, label: &str) -> Result<String, CredentialFileError> {
    let meta = fs::metadata(path).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            CredentialFileError::NotFound
        } else {
            CredentialFileError::Read(format!("could not access {label}"))
        }
    })?;
    if !meta.is_file() {
        return Err(CredentialFileError::Read(format!(
            "{label} is not a regular file"
        )));
    }
    if meta.len() > MAX_CREDENTIAL_FILE_BYTES as u64 {
        return Err(CredentialFileError::Read(format!(
            "{label} exceeds size limit"
        )));
    }

    let file = fs::File::open(path).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            CredentialFileError::NotFound
        } else {
            CredentialFileError::Read(format!("could not read {label}"))
        }
    })?;
    let mut buf = Vec::new();
    file.take((MAX_CREDENTIAL_FILE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| CredentialFileError::Read(format!("could not read {label}")))?;
    if buf.len() > MAX_CREDENTIAL_FILE_BYTES {
        return Err(CredentialFileError::Read(format!(
            "{label} exceeds size limit"
        )));
    }
    String::from_utf8(buf)
        .map_err(|_| CredentialFileError::Read(format!("{label} is not valid UTF-8")))
}

fn strip_known_provider_prefix(lower: &str) -> &str {
    for prefix in ["claude_", "claude-", "chatgpt_", "chatgpt-"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    lower
}

/// Normalizes a raw subscription/plan string into a short UI badge label.
pub fn format_plan_label(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PLAN_LABEL_CHARS {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let base = strip_known_provider_prefix(&lower);
    match base {
        "pro" => return Some("Pro".to_owned()),
        "max" => return Some("Max".to_owned()),
        "plus" => return Some("Plus".to_owned()),
        "team" => return Some("Team".to_owned()),
        "enterprise" => return Some("Enterprise".to_owned()),
        "free" => return Some("Free".to_owned()),
        _ => {}
    }

    let mut out = String::with_capacity(base.len());
    for word in base.split([' ', '-', '_']).filter(|part| !part.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Derives Claude's display plan badge from `subscriptionType` and `rateLimitTier`
/// (preserving `Max 5x` and `Max 20x` distinctions).
pub fn claude_plan_label(
    subscription_type: Option<&str>,
    rate_limit_tier: Option<&str>,
) -> Option<String> {
    if let Some(tier) = rate_limit_tier {
        let lower_tier = tier.to_ascii_lowercase();
        if lower_tier.contains("max_20x") || lower_tier.contains("max-20x") {
            return Some("Max 20x".to_owned());
        }
        if lower_tier.contains("max_5x") || lower_tier.contains("max-5x") {
            return Some("Max 5x".to_owned());
        }
    }
    format_plan_label(subscription_type)
}

fn scrub_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while let Some(rel) = lower[cursor..].find("bearer ") {
        let match_start = cursor + rel;
        let token_start = match_start + "bearer ".len();
        out.push_str(&input[cursor..token_start]);

        let rest = &input[token_start..];
        let token_end_rel = rest
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';'))
            .map_or(rest.len(), |(idx, _)| idx);
        let token = &rest[..token_end_rel];
        if token.len() >= MIN_SECRET_LEN && token != "[redacted]" {
            out.push_str("[redacted]");
        } else {
            out.push_str(token);
        }
        cursor = token_start + token_end_rel;
    }

    out.push_str(&input[cursor..]);
    out
}

/// Scrubs credential substrings (`len >= 6`, longest first) and `Bearer <token>` values
/// from an error or status message, bounding output to 160 characters safely.
pub fn redact_secrets(message: &str, secrets: &[&str]) -> String {
    let mut ordered: Vec<&str> = secrets
        .iter()
        .map(|s| s.trim())
        .filter(|s| s.len() >= MIN_SECRET_LEN)
        .collect();
    ordered.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    ordered.dedup();

    let mut sanitized = message.to_owned();
    for secret in ordered {
        if sanitized.contains(secret) {
            sanitized = sanitized.replace(secret, "[redacted]");
        }
    }
    sanitized = scrub_bearer_tokens(&sanitized);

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

fn epoch_f64_to_ms(raw: f64) -> Option<i64> {
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let ms = if raw < TIMESTAMP_SECONDS_THRESHOLD as f64 {
        raw * 1000.0
    } else {
        raw
    };
    if !ms.is_finite() || ms > i64::MAX as f64 {
        return None;
    }
    Some(ms.round() as i64)
}

fn epoch_i64_to_ms(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    if raw < TIMESTAMP_SECONDS_THRESHOLD {
        Some(raw.saturating_mul(1000))
    } else {
        Some(raw)
    }
}

fn parse_epoch_ms(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                epoch_i64_to_ms(i)
            } else {
                num.as_f64().and_then(epoch_f64_to_ms)
            }
        }
        Value::String(raw) => {
            let trimmed = raw.trim();
            if let Ok(i) = trimmed.parse::<i64>() {
                epoch_i64_to_ms(i)
            } else {
                trimmed.parse::<f64>().ok().and_then(epoch_f64_to_ms)
            }
        }
        _ => None,
    }
}

/// Parses Claude Code's OAuth JSON structure without including raw JSON in errors.
pub fn parse_claude_credentials_json(
    raw: &str,
    now_ms: i64,
) -> CredentialLoadResult<ClaudeCredentials> {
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
    let plan = claude_plan_label(subscription_type.as_deref(), rate_limit_tier.as_deref());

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
    let file_fallback = match read_bounded_file(&creds_path, "Claude credentials file") {
        Ok(raw) => {
            let parsed = parse_claude_credentials_json(&raw, now_ms);
            if matches!(parsed, CredentialLoadResult::Loaded(_)) {
                return parsed;
            }
            Some(parsed)
        }
        Err(CredentialFileError::NotFound) => None,
        Err(CredentialFileError::Read(msg)) => Some(CredentialLoadResult::Error(msg)),
    };

    let strong_file_fallback = || {
        file_fallback
            .as_ref()
            .filter(|res| {
                matches!(
                    res,
                    CredentialLoadResult::AuthExpired { .. } | CredentialLoadResult::Error(_)
                )
            })
            .cloned()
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
            strong_file_fallback().unwrap_or(parsed)
        }
        Ok(_) => file_fallback.unwrap_or(CredentialLoadResult::NotLoggedIn),
        Err(err) => strong_file_fallback().unwrap_or(CredentialLoadResult::Error(err)),
    }
}

#[cfg(target_os = "macos")]
fn read_keyring_secret(
    service: &str,
    account: &str,
    denied: &AtomicBool,
) -> Result<Option<String>, String> {
    let entry = keyring::Entry::new(service, account)
        .map_err(|_| "Keychain access unavailable".to_owned())?;
    match entry.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => {
            denied.store(true, Ordering::Relaxed);
            Err("Keychain access unavailable".to_owned())
        }
    }
}

#[cfg(target_os = "macos")]
fn current_user_account() -> Option<String> {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "macos")]
fn read_claude_keychain(allow_keychain: bool) -> Result<Option<String>, String> {
    if !allow_keychain || KEYCHAIN_DENIED.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let Some(account) = current_user_account() else {
        return Ok(None);
    };
    read_keyring_secret(CLAUDE_KEYCHAIN_SERVICE, &account, &KEYCHAIN_DENIED)
}

#[cfg(target_os = "macos")]
fn read_cursor_keychain(allow_keychain: bool) -> Result<Option<String>, String> {
    if !allow_keychain || CURSOR_KEYCHAIN_DENIED.load(Ordering::Relaxed) {
        return Ok(None);
    }
    if let Some(secret) = read_keyring_secret(
        CURSOR_KEYCHAIN_SERVICE,
        CURSOR_KEYCHAIN_ACCOUNT,
        &CURSOR_KEYCHAIN_DENIED,
    )? {
        return Ok(Some(secret));
    }
    if let Some(user) = current_user_account().filter(|u| u != CURSOR_KEYCHAIN_ACCOUNT) {
        return read_keyring_secret(CURSOR_KEYCHAIN_SERVICE, &user, &CURSOR_KEYCHAIN_DENIED);
    }
    Ok(None)
}

#[cfg(not(target_os = "macos"))]
fn read_claude_keychain(_allow_keychain: bool) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(target_os = "macos"))]
fn read_cursor_keychain(_allow_keychain: bool) -> Result<Option<String>, String> {
    Ok(None)
}

fn resolve_claude_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".claude")))
}

/// Loads Claude Code credentials from disk/Keychain strictly read-only.
/// When `force_retry_keychain` is true, clears a prior session denial so manual
/// refreshes can retry macOS Keychain access.
pub fn load_claude_credentials(
    now_ms: i64,
    allow_keychain: bool,
    force_retry_keychain: bool,
) -> CredentialLoadResult<ClaudeCredentials> {
    #[cfg(target_os = "macos")]
    if allow_keychain && force_retry_keychain {
        KEYCHAIN_DENIED.store(false, Ordering::Relaxed);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = force_retry_keychain;

    let Some(claude_dir) = resolve_claude_dir() else {
        return CredentialLoadResult::NotLoggedIn;
    };
    load_claude_credentials_with(&claude_dir, now_ms, || read_claude_keychain(allow_keychain))
}

/// Extracts `exp`, fallback `chatgpt_account_id`, and `chatgpt_plan_type` claims from a Codex JWT.
pub fn extract_codex_jwt_claims(token: &str) -> CodexJwtClaims {
    let mut parts = token.trim().split('.');
    let Some(_header) = parts.next() else {
        return CodexJwtClaims::default();
    };
    let Some(payload_b64) = parts.next() else {
        return CodexJwtClaims::default();
    };
    if parts.next().is_none() || parts.next().is_some() {
        return CodexJwtClaims::default();
    }
    let Ok(decoded) = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
    else {
        return CodexJwtClaims::default();
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&decoded) else {
        return CodexJwtClaims::default();
    };

    let expires_at_ms = parse_epoch_ms(payload.get("exp"));
    let auth_claims = payload
        .get("https://api.openai.com/auth")
        .and_then(Value::as_object);
    let account_id = auth_claims.and_then(|obj| non_empty_str(obj.get("chatgpt_account_id")));
    let plan = auth_claims
        .and_then(|obj| non_empty_str(obj.get("chatgpt_plan_type")))
        .and_then(|raw| format_plan_label(Some(&raw)));

    CodexJwtClaims {
        expires_at_ms,
        account_id,
        plan,
    }
}

/// Extracts a JWT `exp` claim normalized to epoch milliseconds, or `None` for non-JWTs.
pub fn extract_jwt_exp_ms(token: &str) -> Option<i64> {
    extract_codex_jwt_claims(token).expires_at_ms
}

/// Parses Codex's `auth.json` format without including raw JSON in errors.
pub fn parse_codex_auth_json(raw: &str, now_ms: i64) -> CredentialLoadResult<CodexCredentials> {
    let root: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => return CredentialLoadResult::Error("malformed Codex auth JSON".to_owned()),
    };

    if non_empty_str(root.get("auth_mode"))
        .is_some_and(|mode| mode.eq_ignore_ascii_case("apikey") || mode.eq_ignore_ascii_case("api_key"))
    {
        return CredentialLoadResult::ApiKeyOnly;
    }

    let tokens = root.get("tokens").and_then(Value::as_object);
    if let Some(access_token) = tokens.and_then(|map| non_empty_str(map.get("access_token"))) {
        let claims = extract_codex_jwt_claims(&access_token);
        if claims.expires_at_ms.is_some_and(|exp| exp <= now_ms) {
            return CredentialLoadResult::AuthExpired { plan: claims.plan };
        }
        let account_id = tokens
            .and_then(|map| non_empty_str(map.get("account_id")))
            .or(claims.account_id);
        return CredentialLoadResult::Loaded(CodexCredentials {
            access_token,
            account_id,
            plan: claims.plan,
            expires_at_ms: claims.expires_at_ms,
        });
    }

    if non_empty_str(root.get("OPENAI_API_KEY")).is_some() {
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
    match read_bounded_file(&auth_path, "Codex auth file") {
        Ok(raw) => parse_codex_auth_json(&raw, now_ms),
        Err(CredentialFileError::NotFound) => CredentialLoadResult::NotLoggedIn,
        Err(CredentialFileError::Read(msg)) => CredentialLoadResult::Error(msg),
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

fn nested_str(root: &Value, section: &str, keys: &[&str]) -> Option<String> {
    let obj = root.get(section).and_then(Value::as_object)?;
    keys.iter().find_map(|key| non_empty_str(obj.get(*key)))
}

/// Parses Cursor credentials from either JSON auth config (`auth.json`) or a raw Keychain token.
pub fn parse_cursor_credentials(raw: &str, now_ms: i64) -> CredentialLoadResult<CursorCredentials> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return CredentialLoadResult::NotLoggedIn;
    }

    let (access_token, plan) = if trimmed.starts_with('{') {
        let root: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(_) => {
                return CredentialLoadResult::Error("malformed Cursor credentials JSON".to_owned());
            }
        };
        let token = non_empty_str(root.get("accessToken"))
            .or_else(|| non_empty_str(root.get("access_token")))
            .or_else(|| nested_str(&root, "auth", &["accessToken", "access_token"]))
            .or_else(|| nested_str(&root, "tokens", &["accessToken", "access_token"]));
        let plan_raw = non_empty_str(root.get("plan"))
            .or_else(|| non_empty_str(root.get("membershipType")))
            .or_else(|| non_empty_str(root.get("subscriptionTier")))
            .or_else(|| nested_str(&root, "auth", &["membershipType", "plan"]));
        let plan = format_plan_label(plan_raw.as_deref());
        let Some(token) = token else {
            return CredentialLoadResult::NotLoggedIn;
        };
        (token, plan)
    } else if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return CredentialLoadResult::Error("malformed Cursor credentials".to_owned());
    } else {
        (trimmed.to_owned(), None)
    };

    if access_token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return CredentialLoadResult::Error("malformed Cursor access token".to_owned());
    }

    let expires_at_ms = extract_jwt_exp_ms(&access_token);
    if expires_at_ms.is_some_and(|exp| exp <= now_ms) {
        return CredentialLoadResult::AuthExpired { plan };
    }

    CredentialLoadResult::Loaded(CursorCredentials {
        access_token,
        plan,
        expires_at_ms,
    })
}

/// Loads Cursor credentials from local config files before invoking the Keychain reader.
pub fn load_cursor_credentials_with<F>(
    config_paths: &[PathBuf],
    has_api_key_env: bool,
    now_ms: i64,
    read_keychain: F,
) -> CredentialLoadResult<CursorCredentials>
where
    F: FnOnce() -> Result<Option<String>, String>,
{
    let mut file_fallback: Option<CredentialLoadResult<CursorCredentials>> = None;
    for path in config_paths {
        let candidate = match read_bounded_file(path, "Cursor credentials file") {
            Ok(raw) => {
                let parsed = parse_cursor_credentials(&raw, now_ms);
                if matches!(parsed, CredentialLoadResult::Loaded(_)) {
                    return parsed;
                }
                parsed
            }
            Err(CredentialFileError::NotFound) => continue,
            Err(CredentialFileError::Read(msg)) => CredentialLoadResult::Error(msg),
        };
        match (&file_fallback, &candidate) {
            (None, _)
            | (Some(CredentialLoadResult::NotLoggedIn), _)
            | (
                Some(CredentialLoadResult::Error(_)),
                CredentialLoadResult::AuthExpired { .. },
            ) => file_fallback = Some(candidate),
            _ => {}
        }
    }

    let strong_file_fallback = || {
        file_fallback
            .as_ref()
            .filter(|res| {
                matches!(
                    res,
                    CredentialLoadResult::AuthExpired { .. } | CredentialLoadResult::Error(_)
                )
            })
            .cloned()
    };

    match read_keychain() {
        Ok(Some(secret)) if !secret.trim().is_empty() => {
            let parsed = parse_cursor_credentials(&secret, now_ms);
            if matches!(
                parsed,
                CredentialLoadResult::Loaded(_) | CredentialLoadResult::AuthExpired { .. }
            ) {
                return parsed;
            }
            strong_file_fallback().unwrap_or(parsed)
        }
        Ok(_) => strong_file_fallback().unwrap_or_else(|| {
            if has_api_key_env {
                CredentialLoadResult::ApiKeyOnly
            } else {
                file_fallback.unwrap_or(CredentialLoadResult::NotLoggedIn)
            }
        }),
        Err(err) => strong_file_fallback().unwrap_or(CredentialLoadResult::Error(err)),
    }
}

fn resolve_cursor_config_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = std::env::var_os("CURSOR_CONFIG_DIR").filter(|v| !v.is_empty()) {
        paths.push(PathBuf::from(dir).join("auth.json"));
    }
    if let Some(home) = dirs::home_dir() {
        paths.push(home.join(".config/cursor/auth.json"));
        paths.push(home.join(".cursor/auth.json"));
    }
    paths
}

/// Loads Cursor credentials strictly read-only from config files, macOS Keychain, or env.
pub fn load_cursor_credentials(
    now_ms: i64,
    allow_keychain: bool,
    force_retry_keychain: bool,
) -> CredentialLoadResult<CursorCredentials> {
    #[cfg(target_os = "macos")]
    if allow_keychain && force_retry_keychain {
        CURSOR_KEYCHAIN_DENIED.store(false, Ordering::Relaxed);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = force_retry_keychain;

    let paths = resolve_cursor_config_paths();
    let has_api_key_env = std::env::var("CURSOR_API_KEY")
        .is_ok_and(|v| !v.trim().is_empty());
    load_cursor_credentials_with(&paths, has_api_key_env, now_ms, || {
        read_cursor_keychain(allow_keychain)
    })
}
