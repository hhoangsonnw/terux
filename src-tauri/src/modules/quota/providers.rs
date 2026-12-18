use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::header::HeaderMap;
use serde_json::Value;

use super::credentials::{
    ClaudeCredentials, CodexCredentials, CursorCredentials, format_plan_label, redact_secrets,
};
use super::{ProviderQuota, ProviderQuotaStatus, QuotaCredits, QuotaWindow, sanitize_percent};

pub const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub const CURSOR_USAGE_URL: &str =
    "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage";
pub const DEFAULT_RATE_LIMIT_COOLDOWN_SECS: u64 = 900;

const HTTP_TIMEOUT: Duration = Duration::from_secs(8);
const AGY_CLI_TIMEOUT: Duration = Duration::from_secs(12);
const OPENCODE_CLI_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HTTP_BODY_BYTES: usize = 512 * 1024;
const MIN_COOLDOWN_SECS: u64 = 10;
const MAX_COOLDOWN_SECS: u64 = 3600;
const TIMESTAMP_SECONDS_THRESHOLD: i64 = 100_000_000_000;

#[derive(Debug, Clone, PartialEq)]
pub enum FetchOutcome {
    Ok(ProviderQuota),
    NotLoggedIn {
        message: String,
    },
    AuthExpired {
        plan: Option<String>,
        message: String,
    },
    RateLimited {
        retry_after_secs: u64,
    },
    Error(String),
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Parses an ISO-8601 UTC/offset timestamp into epoch milliseconds without adding external crates.
pub fn parse_iso8601_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }

    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut rest = s.get(19..)?;
    let mut millis: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot
            .as_bytes()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits_len == 0 {
            return None;
        }
        let frac = &after_dot[..digits_len];
        let padded: String = frac.chars().chain(std::iter::repeat('0')).take(3).collect();
        millis = padded.parse().ok()?;
        rest = &after_dot[digits_len..];
    }

    let tz_offset_secs: i64 = if matches!(rest, "Z" | "z") {
        0
    } else if rest.starts_with('+') || rest.starts_with('-') {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let digits = &rest[1..];
        let (hh_str, mm_str) = if digits.len() == 5 && digits.as_bytes()[2] == b':' {
            (&digits[0..2], &digits[3..5])
        } else if digits.len() == 4 {
            (&digits[0..2], &digits[2..4])
        } else {
            return None;
        };
        let tz_hour: i64 = hh_str.parse().ok()?;
        let tz_min: i64 = mm_str.parse().ok()?;
        if !(0..=23).contains(&tz_hour) || !(0..=59).contains(&tz_min) {
            return None;
        }
        sign * (tz_hour * 3600 + tz_min * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let day_secs = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    let utc_secs = days
        .checked_mul(86_400)?
        .checked_add(day_secs)?
        .checked_sub(tz_offset_secs)?;
    utc_secs.checked_mul(1000)?.checked_add(millis)
}

/// Formats a rate-limit window duration in seconds into a compact badge label.
pub fn format_window_duration_label(window_secs: i64) -> String {
    if window_secs <= 0 {
        return "Window".to_owned();
    }
    if window_secs == 18_000 {
        return "5h".to_owned();
    }
    if window_secs == 604_800 {
        return "7d".to_owned();
    }
    if window_secs >= 86_400 && window_secs % 86_400 == 0 {
        return format!("{}d", window_secs / 86_400);
    }
    if window_secs >= 3600 {
        return format!("{}h", window_secs / 3600);
    }
    if window_secs >= 60 {
        return format!("{}m", window_secs / 60);
    }
    format!("{window_secs}s")
}

/// Parses an HTTP `Retry-After` numeric header (integer or fractional seconds),
/// rounding up and clamping to `[10, 3600]` seconds.
pub fn parse_retry_after_secs(header: Option<&str>) -> u64 {
    let parsed = header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| secs.ceil().min(MAX_COOLDOWN_SECS as f64) as u64);
    match parsed {
        Some(secs) => secs.clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS),
        None => DEFAULT_RATE_LIMIT_COOLDOWN_SECS,
    }
}

pub fn build_http_client() -> Result<reqwest::Client, String> {
    static TLS_INIT: OnceLock<()> = OnceLock::new();
    TLS_INIT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    reqwest::Client::builder()
        .connect_timeout(HTTP_TIMEOUT)
        .timeout(HTTP_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| format!("build HTTP client failed: {err}"))
}

async fn read_bounded_body(mut resp: reqwest::Response) -> Result<String, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| format!("read response failed: {err}"))?
    {
        if bytes.len() + chunk.len() > MAX_HTTP_BODY_BYTES {
            return Err("usage response exceeded size limit".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "usage response was not valid UTF-8".to_owned())
}

fn json_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(num) => num.as_f64().filter(|v| v.is_finite()),
        Value::String(raw) => raw.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn json_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(num) => num
            .as_i64()
            .or_else(|| num.as_f64().filter(|v| v.is_finite()).map(|v| v as i64)),
        Value::String(raw) => raw.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn parse_epoch_or_iso(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::String(raw) => parse_iso8601_ms(raw).or_else(|| {
            let trimmed = raw.trim();
            trimmed.parse::<i64>().ok().map(|raw_int| {
                if raw_int > 0 && raw_int < TIMESTAMP_SECONDS_THRESHOLD {
                    raw_int.saturating_mul(1000)
                } else {
                    raw_int
                }
            })
        }),
        other => json_i64(Some(other)).filter(|&v| v > 0).map(|raw_int| {
            if raw_int < TIMESTAMP_SECONDS_THRESHOLD {
                raw_int.saturating_mul(1000)
            } else {
                raw_int
            }
        }),
    }
}

fn parse_claude_window(obj: &Value, id: &str, label: &str) -> Option<QuotaWindow> {
    let map = obj.as_object()?;
    let utilization = json_f64(map.get("utilization"))?;
    let resets_at_ms = map
        .get("resets_at")
        .and_then(Value::as_str)
        .and_then(parse_iso8601_ms);
    Some(QuotaWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        used_percent: sanitize_percent(utilization),
        resets_at_ms,
    })
}

/// Parses Anthropic's `GET /api/oauth/usage` JSON response into a `ProviderQuota`.
pub fn parse_claude_usage_response(
    raw: &str,
    default_plan: Option<String>,
    now_ms: i64,
) -> Result<ProviderQuota, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|_| "invalid Claude usage payload".to_owned())?;
    let Some(map) = root.as_object() else {
        return Err("invalid Claude usage payload".to_owned());
    };

    let mut windows = Vec::new();
    for (field, id, label) in [
        ("five_hour", "five_hour", "5h"),
        ("seven_day", "seven_day", "7d"),
        ("seven_day_opus", "seven_day_opus", "7d Opus"),
        ("seven_day_sonnet", "seven_day_sonnet", "7d Sonnet"),
    ] {
        if let Some(val) = map.get(field).filter(|v| !v.is_null()) {
            if let Some(win) = parse_claude_window(val, id, label) {
                windows.push(win);
            }
        }
    }

    let mut credits = None;
    if let Some(extra) = map.get("extra_usage").and_then(Value::as_object) {
        if extra.get("is_enabled").and_then(Value::as_bool) == Some(true) {
            let used = json_f64(extra.get("used_credits"));
            let limit = json_f64(extra.get("monthly_limit"));
            credits = Some(QuotaCredits {
                used,
                limit,
                balance: None,
                unit: "credits".to_owned(),
            });
            if windows.is_empty() {
                if let Some(util) = json_f64(extra.get("utilization")) {
                    windows.push(QuotaWindow {
                        id: "extra_usage".to_owned(),
                        label: "Monthly".to_owned(),
                        used_percent: sanitize_percent(util),
                        resets_at_ms: None,
                    });
                }
            }
        }
    }

    Ok(ProviderQuota {
        id: "claude".to_owned(),
        name: "Claude Code".to_owned(),
        detected: true,
        live_supported: true,
        status: ProviderQuotaStatus::Ok,
        plan: default_plan,
        windows,
        credits,
        stale: false,
        message: None,
        updated_at_ms: Some(now_ms),
    })
}

fn parse_codex_window(
    val: &Value,
    id: &str,
    default_label: &str,
    now_ms: i64,
) -> Option<QuotaWindow> {
    let map = val.as_object()?;
    let used = json_f64(map.get("used_percent"))?;
    let label = json_i64(map.get("limit_window_seconds"))
        .filter(|&secs| secs > 0)
        .map_or_else(|| default_label.to_owned(), format_window_duration_label);
    let resets_at_ms = parse_epoch_or_iso(map.get("reset_at")).or_else(|| {
        json_i64(map.get("reset_after_seconds"))
            .filter(|&secs| secs >= 0)
            .map(|secs| now_ms.saturating_add(secs.saturating_mul(1000)))
    });

    Some(QuotaWindow {
        id: id.to_owned(),
        label,
        used_percent: sanitize_percent(used),
        resets_at_ms,
    })
}

fn compact_limit_label(raw: &str, fallback_secs: Option<i64>, index: usize) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && trimmed.len() <= 24 {
        let cleaned: String = trimmed
            .chars()
            .map(|ch| if ch == '_' || ch == '-' { ' ' } else { ch })
            .collect();
        return cleaned;
    }
    if let Some(secs) = fallback_secs.filter(|&s| s > 0) {
        return format_window_duration_label(secs);
    }
    format!("Limit {}", index + 1)
}

/// Parses ChatGPT Codex `GET /backend-api/wham/usage` JSON response into a `ProviderQuota`.
pub fn parse_codex_usage_response(
    raw: &str,
    default_plan: Option<String>,
    now_ms: i64,
) -> Result<ProviderQuota, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|_| "invalid Codex usage payload".to_owned())?;
    let Some(map) = root.as_object() else {
        return Err("invalid Codex usage payload".to_owned());
    };

    let plan = format_plan_label(map.get("plan_type").and_then(Value::as_str)).or(default_plan);
    let mut windows = Vec::new();
    if let Some(rate_limit) = map.get("rate_limit").and_then(Value::as_object) {
        if let Some(primary) = rate_limit.get("primary_window").filter(|v| !v.is_null()) {
            if let Some(win) = parse_codex_window(primary, "primary", "5h", now_ms) {
                windows.push(win);
            }
        }
        if let Some(secondary) = rate_limit.get("secondary_window").filter(|v| !v.is_null()) {
            if let Some(win) = parse_codex_window(secondary, "secondary", "7d", now_ms) {
                windows.push(win);
            }
        }
        if windows.is_empty()
            && (rate_limit.get("limit_reached").and_then(Value::as_bool) == Some(true)
                || rate_limit.get("allowed").and_then(Value::as_bool) == Some(false))
        {
            windows.push(QuotaWindow {
                id: "rate_limit".to_owned(),
                label: "Limit".to_owned(),
                used_percent: 100.0,
                resets_at_ms: None,
            });
        }
    }

    if let Some(additional) = map.get("additional_rate_limits").and_then(Value::as_array) {
        for (idx, entry) in additional.iter().enumerate() {
            let Some(entry_map) = entry.as_object() else {
                continue;
            };
            let raw_name = entry_map
                .get("limit_name")
                .or_else(|| entry_map.get("name"))
                .or_else(|| entry_map.get("metered_feature"))
                .and_then(Value::as_str)
                .unwrap_or("");

            if let Some(rl) = entry_map.get("rate_limit").and_then(Value::as_object) {
                let primary = rl
                    .get("primary_window")
                    .filter(|v| !v.is_null())
                    .and_then(|v| {
                        parse_codex_window(v, &format!("additional_{idx}_primary"), "5h", now_ms)
                    });
                let secondary = rl
                    .get("secondary_window")
                    .filter(|v| !v.is_null())
                    .and_then(|v| {
                        parse_codex_window(v, &format!("additional_{idx}_secondary"), "7d", now_ms)
                    });
                match (primary, secondary) {
                    (Some(mut p), Some(mut s)) => {
                        if !raw_name.trim().is_empty() {
                            let base = compact_limit_label(raw_name, None, idx);
                            p.label = format!("{base} {}", p.label);
                            s.label = format!("{base} {}", s.label);
                        }
                        windows.push(p);
                        windows.push(s);
                    }
                    (Some(mut single), None) | (None, Some(mut single)) => {
                        if !raw_name.trim().is_empty() {
                            single.label = compact_limit_label(raw_name, None, idx);
                        } else if single.id.ends_with("_primary") {
                            single.id = format!("additional_{idx}");
                        }
                        windows.push(single);
                    }
                    (None, None) => {}
                }
            } else {
                let secs = entry_map
                    .get("limit_window_seconds")
                    .and_then(|v| json_i64(Some(v)));
                let fallback = compact_limit_label(raw_name, secs, idx);
                if let Some(mut win) =
                    parse_codex_window(entry, &format!("additional_{idx}"), &fallback, now_ms)
                {
                    if !raw_name.trim().is_empty() {
                        win.label = fallback;
                    }
                    windows.push(win);
                }
            }
        }
    }

    let mut credits = None;
    if let Some(credits_obj) = map.get("credits").and_then(Value::as_object) {
        let has_credits = credits_obj.get("has_credits").and_then(Value::as_bool) == Some(true);
        let balance = json_f64(credits_obj.get("balance"));
        if has_credits || balance.is_some() {
            credits = Some(QuotaCredits {
                used: None,
                limit: None,
                balance,
                unit: "credits".to_owned(),
            });
        }
    }

    Ok(ProviderQuota {
        id: "codex".to_owned(),
        name: "Codex".to_owned(),
        detected: true,
        live_supported: true,
        status: ProviderQuotaStatus::Ok,
        plan,
        windows,
        credits,
        stale: false,
        message: None,
        updated_at_ms: Some(now_ms),
    })
}

fn retry_after_from_headers(headers: &HeaderMap) -> u64 {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|val| val.to_str().ok());
    parse_retry_after_secs(raw)
}

/// Fetches live Claude Code usage windows over HTTPS using local OAuth credentials.
pub async fn fetch_claude_usage(
    client: &reqwest::Client,
    url: &str,
    creds: &ClaudeCredentials,
    now_ms: i64,
) -> FetchOutcome {
    let secrets = [creds.access_token()];
    let resp = match client
        .get(url)
        .bearer_auth(creds.access_token())
        .header("anthropic-beta", "oauth-2025-04-20")
        .header(reqwest::header::USER_AGENT, "claude-code/2.1.0")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => {
            return FetchOutcome::Error(redact_secrets(
                &format!("Claude usage request failed: {err}"),
                &secrets,
            ));
        }
    };

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return FetchOutcome::AuthExpired {
            plan: creds.plan_label(),
            message: "Token expired - run claude to refresh".to_owned(),
        };
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return FetchOutcome::RateLimited {
            retry_after_secs: retry_after_from_headers(resp.headers()),
        };
    }
    if !status.is_success() {
        return FetchOutcome::Error(format!("Claude usage API returned HTTP {}", status.as_u16()));
    }

    let body = match read_bounded_body(resp).await {
        Ok(body) => body,
        Err(err) => return FetchOutcome::Error(redact_secrets(&err, &secrets)),
    };
    match parse_claude_usage_response(&body, creds.plan_label(), now_ms) {
        Ok(quota) => FetchOutcome::Ok(quota),
        Err(err) => FetchOutcome::Error(redact_secrets(&err, &secrets)),
    }
}

/// Fetches live Codex usage windows over HTTPS using local OAuth credentials.
pub async fn fetch_codex_usage(
    client: &reqwest::Client,
    url: &str,
    creds: &CodexCredentials,
    now_ms: i64,
) -> FetchOutcome {
    let account_secret = creds.account_id().unwrap_or("");
    let secrets = [creds.access_token(), account_secret];
    let mut req = client
        .get(url)
        .bearer_auth(creds.access_token())
        .header(reqwest::header::USER_AGENT, "codex-cli")
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(account_id) = creds.account_id() {
        req = req.header("ChatGPT-Account-Id", account_id);
    }

    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return FetchOutcome::Error(redact_secrets(
                &format!("Codex usage request failed: {err}"),
                &secrets,
            ));
        }
    };

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return FetchOutcome::AuthExpired {
            plan: creds.plan.clone(),
            message: "Token expired - run codex to refresh".to_owned(),
        };
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return FetchOutcome::RateLimited {
            retry_after_secs: retry_after_from_headers(resp.headers()),
        };
    }
    if !status.is_success() {
        return FetchOutcome::Error(format!("Codex usage API returned HTTP {}", status.as_u16()));
    }

    let body = match read_bounded_body(resp).await {
        Ok(body) => body,
        Err(err) => return FetchOutcome::Error(redact_secrets(&err, &secrets)),
    };
    match parse_codex_usage_response(&body, creds.plan.clone(), now_ms) {
        Ok(quota) => FetchOutcome::Ok(quota),
        Err(err) => FetchOutcome::Error(redact_secrets(&err, &secrets)),
    }
}

fn strip_suffix_ignore_ascii_case<'a>(value: &'a str, suffix: &str) -> &'a str {
    value
        .len()
        .checked_sub(suffix.len())
        .and_then(|start| {
            value
                .get(start..)
                .filter(|tail| tail.eq_ignore_ascii_case(suffix))
                .map(|_| &value[..start])
        })
        .unwrap_or(value)
}

/// Formats a compact status-bar/popover label for an Antigravity quota bucket.
pub fn format_agy_bucket_label(
    group_name: &str,
    window: Option<&str>,
    bucket_name: Option<&str>,
    bucket_id: &str,
) -> String {
    let g_trimmed = group_name.trim();
    let g_lower = g_trimmed.to_ascii_lowercase();
    let prefix = if g_lower.starts_with("gemini") {
        "Gemini".to_owned()
    } else if g_lower.contains("claude") && g_lower.contains("gpt") {
        "Claude/GPT".to_owned()
    } else {
        strip_suffix_ignore_ascii_case(g_trimmed, " models")
            .trim()
            .chars()
            .take(16)
            .collect()
    };

    let win_trimmed = window.map(str::trim).filter(|s| !s.is_empty());
    let suffix = match win_trimmed.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("5h") => "5h".to_owned(),
        Some("weekly") => "7d".to_owned(),
        Some("daily") => "1d".to_owned(),
        Some("monthly") => "30d".to_owned(),
        Some(_) => win_trimmed.unwrap_or_default().to_owned(),
        None => bucket_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| strip_suffix_ignore_ascii_case(s, " limit remaining").trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(bucket_id.trim())
            .to_owned(),
    };

    match (prefix.is_empty(), suffix.is_empty()) {
        (false, false) => format!("{prefix} {suffix}"),
        (false, true) => prefix,
        (true, false) => suffix,
        (true, true) => "Usage".to_owned(),
    }
}

fn agy_window_rank(window: Option<&str>) -> u8 {
    match window
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("5h") => 0,
        Some("daily") => 1,
        Some("weekly") => 2,
        Some("monthly") => 3,
        _ => 4,
    }
}

fn parse_json_tolerating_prefix(body: &str, err_msg: &str) -> Result<Value, String> {
    let trimmed = body.trim();
    match serde_json::from_str(trimmed) {
        Ok(val) => Ok(val),
        Err(_) => {
            let Some(start) = trimmed.find('{') else {
                return Err(err_msg.to_owned());
            };
            serde_json::from_str(&trimmed[start..]).map_err(|_| err_msg.to_owned())
        }
    }
}

async fn run_bounded_cli(
    binary: &Path,
    args: Vec<&'static str>,
    timeout: Duration,
    label: &str,
) -> Result<crate::modules::proc::capture::Captured, String> {
    let bin = binary.to_path_buf();
    let capture_res = tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(&bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::modules::proc::hide_console(&mut cmd);
        crate::modules::proc::capture::run(
            &mut cmd,
            timeout,
            crate::modules::proc::capture::Limits {
                stdout: MAX_HTTP_BODY_BYTES,
                stderr: 64 * 1024,
                stop_on_stdout_cap: true,
            },
        )
    })
    .await;

    let cap = match capture_res {
        Ok(Ok(cap)) => cap,
        Ok(Err(io_err)) => {
            return Err(redact_secrets(&format!("{label} command failed: {io_err}"), &[]));
        }
        Err(join_err) => {
            return Err(format!("{label} worker failed: {join_err}"));
        }
    };

    if cap.timed_out {
        return Err(format!("{label} request timed out"));
    }
    if cap.stdout_truncated {
        return Err(format!("{label} output exceeded size limit"));
    }
    Ok(cap)
}

/// Parses `agy usage --json` stdout into a normalized `ProviderQuota`.
pub fn parse_agy_usage_response(body: &str, now_ms: i64) -> Result<ProviderQuota, String> {
    let root = parse_json_tolerating_prefix(body, "invalid Antigravity usage payload")?;

    if let Some(status) = root.get("status").and_then(Value::as_str) {
        if !status.eq_ignore_ascii_case("SUCCESS") {
            let detail = root
                .get("error")
                .or_else(|| root.get("message"))
                .or_else(|| root.get("response"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(status);
            return Err(format!("Antigravity usage returned {detail}"));
        }
    }

    let groups = root
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .or_else(|| root.get("data").and_then(|d| d.get("groups")))
        .or_else(|| root.get("groups"))
        .and_then(Value::as_array)
        .ok_or_else(|| "missing groups in Antigravity usage payload".to_owned())?;

    let mut windows = Vec::new();
    for (g_idx, group) in groups.iter().enumerate() {
        let Some(g_map) = group.as_object() else {
            continue;
        };
        let group_name = g_map
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(buckets) = g_map.get("buckets").and_then(Value::as_array) else {
            continue;
        };

        let mut group_windows: Vec<(u8, usize, QuotaWindow)> = Vec::with_capacity(buckets.len());
        for (b_idx, bucket) in buckets.iter().enumerate() {
            let Some(b_map) = bucket.as_object() else {
                continue;
            };
            let used_percent = if let Some(rem) = json_f64(b_map.get("remaining_fraction")) {
                sanitize_percent((1.0 - rem.clamp(0.0, 1.0)) * 100.0)
            } else if let Some(pct) = json_f64(b_map.get("used_percent")) {
                sanitize_percent(pct)
            } else if let Some(frac) = json_f64(b_map.get("used_fraction")) {
                sanitize_percent(frac.clamp(0.0, 1.0) * 100.0)
            } else {
                continue;
            };

            let raw_id = b_map
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let id = raw_id
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("agy_{g_idx}_{b_idx}"));
            let window_raw = b_map.get("window").and_then(Value::as_str);
            let bucket_name = b_map.get("name").and_then(Value::as_str);
            let label = format_agy_bucket_label(group_name, window_raw, bucket_name, &id);
            let resets_at_ms =
                parse_epoch_or_iso(b_map.get("reset_time").or_else(|| b_map.get("resets_at")));

            group_windows.push((
                agy_window_rank(window_raw),
                b_idx,
                QuotaWindow {
                    id,
                    label,
                    used_percent,
                    resets_at_ms,
                },
            ));
        }

        group_windows.sort_by_key(|(rank, idx, _)| (*rank, *idx));
        windows.extend(group_windows.into_iter().map(|(_, _, win)| win));
    }

    Ok(ProviderQuota {
        id: "agy".to_owned(),
        name: "Antigravity".to_owned(),
        detected: true,
        live_supported: true,
        status: ProviderQuotaStatus::Ok,
        plan: None,
        windows,
        credits: None,
        stale: false,
        message: None,
        updated_at_ms: Some(now_ms),
    })
}

/// Classifies `agy usage --json` CLI errors into quota auth, rate-limit, or error states.
pub fn classify_agy_cli_failure(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> FetchOutcome {
    let raw = match (stderr.trim(), stdout.trim()) {
        ("", s) | (s, "") => s.to_owned(),
        (err, out) => format!("{err}\n{out}"),
    };
    let redacted = redact_secrets(&raw, &[]);
    let first_line: String = redacted
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect();
    let lower = redacted.to_ascii_lowercase();

    if lower.contains("please sign in")
        || lower.contains("not signed in")
        || lower.contains("not logged in")
        || lower.contains("login required")
    {
        return FetchOutcome::NotLoggedIn {
            message: "Not signed in - run agy to sign in".to_owned(),
        };
    }
    if lower.contains("token expired")
        || lower.contains("session expired")
        || lower.contains("re-authenticate")
        || lower.contains("unauthorized")
        || lower.contains("invalid_grant")
    {
        return FetchOutcome::AuthExpired {
            plan: None,
            message: "Session expired - run agy login".to_owned(),
        };
    }
    if lower.contains("rate limit") || lower.contains("too many requests") || lower.contains("429") {
        return FetchOutcome::RateLimited {
            retry_after_secs: DEFAULT_RATE_LIMIT_COOLDOWN_SECS,
        };
    }

    if first_line.is_empty() {
        let code_desc = exit_code
            .map(|c| format!("exit {c}"))
            .unwrap_or_else(|| "unknown status".to_owned());
        FetchOutcome::Error(format!("Antigravity usage command failed ({code_desc})"))
    } else {
        FetchOutcome::Error(first_line)
    }
}

/// Fetches live Antigravity usage windows via `agy usage --json` with a 12s timeout.
pub async fn fetch_agy_usage(binary: &Path, now_ms: i64) -> FetchOutcome {
    fetch_agy_usage_with_timeout(binary, now_ms, AGY_CLI_TIMEOUT).await
}

/// Fetches live Antigravity usage windows with an explicit subprocess timeout.
pub async fn fetch_agy_usage_with_timeout(
    binary: &Path,
    now_ms: i64,
    timeout: Duration,
) -> FetchOutcome {
    let cap = match run_bounded_cli(binary, vec!["usage", "--json"], timeout, "Antigravity usage")
        .await
    {
        Ok(cap) => cap,
        Err(err) => return FetchOutcome::Error(err),
    };

    let stdout = String::from_utf8_lossy(&cap.stdout);
    let stderr = String::from_utf8_lossy(&cap.stderr);
    if cap.exit_code == Some(0) {
        match parse_agy_usage_response(&stdout, now_ms) {
            Ok(quota) => FetchOutcome::Ok(quota),
            Err(err) => {
                let classified = classify_agy_cli_failure(Some(0), &stdout, &stderr);
                if matches!(
                    classified,
                    FetchOutcome::NotLoggedIn { .. }
                        | FetchOutcome::AuthExpired { .. }
                        | FetchOutcome::RateLimited { .. }
                ) {
                    classified
                } else {
                    FetchOutcome::Error(redact_secrets(&err, &[]))
                }
            }
        }
    } else {
        classify_agy_cli_failure(cap.exit_code, &stdout, &stderr)
    }
}

/// Parses Cursor's `GetCurrentPeriodUsage` Connect-RPC JSON response into a `ProviderQuota`.
pub fn parse_cursor_usage_response(
    raw: &str,
    default_plan: Option<String>,
    now_ms: i64,
) -> Result<ProviderQuota, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|_| "invalid Cursor usage payload".to_owned())?;
    let Some(map) = root.as_object() else {
        return Err("invalid Cursor usage payload".to_owned());
    };

    let resets_at_ms = parse_epoch_or_iso(map.get("billingCycleEnd"));
    let mut windows = Vec::new();
    let mut credits = None;

    if let Some(plan) = map.get("planUsage").and_then(Value::as_object) {
        let included_spend = json_f64(plan.get("includedSpend"));
        let limit_cents = json_f64(plan.get("limit"));
        let total_pct = json_f64(plan.get("totalPercentUsed")).or_else(|| {
            match (included_spend, limit_cents) {
                (Some(used), Some(limit)) if limit > 0.0 => Some((used / limit) * 100.0),
                _ => None,
            }
        });
        if let Some(pct) = total_pct {
            windows.push(QuotaWindow {
                id: "plan".to_owned(),
                label: "Plan".to_owned(),
                used_percent: sanitize_percent(pct),
                resets_at_ms,
            });
        }
        if let Some(auto_pct) = json_f64(plan.get("autoPercentUsed")) {
            windows.push(QuotaWindow {
                id: "auto".to_owned(),
                label: "Auto".to_owned(),
                used_percent: sanitize_percent(auto_pct),
                resets_at_ms,
            });
        }
        if let Some(api_pct) = json_f64(plan.get("apiPercentUsed")) {
            windows.push(QuotaWindow {
                id: "api".to_owned(),
                label: "API".to_owned(),
                used_percent: sanitize_percent(api_pct),
                resets_at_ms,
            });
        }
        if let (Some(used), Some(limit)) = (included_spend, limit_cents) {
            if limit > 0.0 {
                credits = Some(QuotaCredits {
                    used: Some(used / 100.0),
                    limit: Some(limit / 100.0),
                    balance: None,
                    unit: "USD".to_owned(),
                });
            }
        }
    }

    if let Some(spend) = map.get("spendLimitUsage").and_then(Value::as_object) {
        if spend.get("enabled").and_then(Value::as_bool) == Some(true) {
            if let Some(used) = json_f64(spend.get("used")) {
                credits = Some(QuotaCredits {
                    used: Some(used / 100.0),
                    limit: json_f64(spend.get("limit"))
                        .filter(|v| *v > 0.0)
                        .map(|v| v / 100.0),
                    balance: None,
                    unit: "USD".to_owned(),
                });
            }
        }
    }

    Ok(ProviderQuota {
        id: "cursor".to_owned(),
        name: "Cursor".to_owned(),
        detected: true,
        live_supported: true,
        status: ProviderQuotaStatus::Ok,
        plan: default_plan,
        windows,
        credits,
        stale: false,
        message: None,
        updated_at_ms: Some(now_ms),
    })
}

/// Fetches live Cursor usage metrics via Connect-RPC using the local Cursor session token.
pub async fn fetch_cursor_usage(
    client: &reqwest::Client,
    url: &str,
    creds: &CursorCredentials,
    now_ms: i64,
) -> FetchOutcome {
    let secrets = [creds.access_token()];
    let resp = match client
        .post(url)
        .bearer_auth(creds.access_token())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header("Connect-Protocol-Version", "1")
        .header(reqwest::header::ACCEPT, "application/json")
        .body("{}")
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => {
            return FetchOutcome::Error(redact_secrets(
                &format!("Cursor usage request failed: {err}"),
                &secrets,
            ));
        }
    };

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return FetchOutcome::AuthExpired {
            plan: creds.plan.clone(),
            message: "Token expired - run cursor-agent login".to_owned(),
        };
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return FetchOutcome::RateLimited {
            retry_after_secs: retry_after_from_headers(resp.headers()),
        };
    }
    if !status.is_success() {
        return FetchOutcome::Error(format!("Cursor usage API returned HTTP {}", status.as_u16()));
    }

    let body = match read_bounded_body(resp).await {
        Ok(body) => body,
        Err(err) => return FetchOutcome::Error(redact_secrets(&err, &secrets)),
    };
    match parse_cursor_usage_response(&body, creds.plan.clone(), now_ms) {
        Ok(quota) => FetchOutcome::Ok(quota),
        Err(err) => FetchOutcome::Error(redact_secrets(&err, &secrets)),
    }
}

/// Aggregated local usage summary from `opencode stats --json`.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenCodeStatsSummary {
    pub sessions: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
}

fn json_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(num)) => num
            .as_u64()
            .or_else(|| {
                num.as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| v as u64)
            })
            .unwrap_or(0),
        Some(Value::String(raw)) => raw.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

/// Parses `opencode stats --json` stdout into session count, token sum, and cost.
pub fn parse_opencode_stats_json(body: &str) -> Result<OpenCodeStatsSummary, String> {
    let root = parse_json_tolerating_prefix(body, "invalid OpenCode stats payload")?;
    let Some(map) = root.as_object() else {
        return Err("invalid OpenCode stats payload".to_owned());
    };

    let sessions = json_u64(map.get("sessions"));
    let cost_usd = json_f64(map.get("cost")).map_or(0.0, |c| c.max(0.0));
    let tokens = map.get("tokens").and_then(Value::as_object);
    let cache = tokens
        .and_then(|t| t.get("cache"))
        .and_then(Value::as_object);

    let total_tokens = tokens
        .map(|t| {
            json_u64(t.get("input"))
                .saturating_add(json_u64(t.get("output")))
                .saturating_add(json_u64(t.get("reasoning")))
        })
        .unwrap_or(0)
        .saturating_add(cache.map_or(0, |c| {
            json_u64(c.get("read")).saturating_add(json_u64(c.get("write")))
        }));

    Ok(OpenCodeStatsSummary {
        sessions,
        total_tokens,
        cost_usd,
    })
}

/// Formats token counts compactly (e.g., `2.9M`, `42.5K`, `850`).
pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// Builds a live `ProviderQuota` card for OpenCode local usage statistics.
pub fn build_opencode_quota(
    week: &OpenCodeStatsSummary,
    all_time: Option<&OpenCodeStatsSummary>,
    now_ms: i64,
) -> ProviderQuota {
    let plural_sessions = |count: u64| if count == 1 { "session" } else { "sessions" };
    let cost_suffix = |cost: f64| {
        if cost > 0.005 {
            format!(" · ${cost:.2}")
        } else {
            String::new()
        }
    };

    let message = if week.sessions > 0 || week.total_tokens > 0 {
        format!(
            "7d: {} tokens · {} {}{}",
            format_compact_tokens(week.total_tokens),
            week.sessions,
            plural_sessions(week.sessions),
            cost_suffix(week.cost_usd)
        )
    } else if let Some(all) = all_time.filter(|s| s.sessions > 0 || s.total_tokens > 0) {
        format!(
            "7d: 0 · All: {} tokens ({} {}){}",
            format_compact_tokens(all.total_tokens),
            all.sessions,
            plural_sessions(all.sessions),
            cost_suffix(all.cost_usd)
        )
    } else {
        "No local sessions yet".to_owned()
    };

    ProviderQuota {
        id: "opencode".to_owned(),
        name: "OpenCode".to_owned(),
        detected: true,
        live_supported: true,
        status: ProviderQuotaStatus::Ok,
        plan: Some("Local".to_owned()),
        windows: Vec::new(),
        credits: None,
        stale: false,
        message: Some(message),
        updated_at_ms: Some(now_ms),
    }
}

fn summarize_cli_failure(prefix: &str, exit_code: Option<i32>, stdout: &str, stderr: &str) -> FetchOutcome {
    let raw = match (stderr.trim(), stdout.trim()) {
        ("", s) | (s, "") => s.to_owned(),
        (err, out) => format!("{err}\n{out}"),
    };
    let sanitized = redact_secrets(&raw, &[]);
    let first_line: String = sanitized
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect();
    if first_line.is_empty() {
        let code_desc = exit_code
            .map(|c| format!("exit {c}"))
            .unwrap_or_else(|| "unknown status".to_owned());
        FetchOutcome::Error(format!("{prefix} command failed ({code_desc})"))
    } else {
        FetchOutcome::Error(first_line)
    }
}

/// Fetches local OpenCode usage stats via `opencode stats --json --days 7 --cost`.
pub async fn fetch_opencode_usage(binary: &Path, now_ms: i64) -> FetchOutcome {
    fetch_opencode_usage_with_timeout(binary, now_ms, OPENCODE_CLI_TIMEOUT).await
}

/// Fetches local OpenCode usage stats with an explicit subprocess timeout.
pub async fn fetch_opencode_usage_with_timeout(
    binary: &Path,
    now_ms: i64,
    timeout: Duration,
) -> FetchOutcome {
    let week_cap = match run_bounded_cli(
        binary,
        vec!["stats", "--json", "--days", "7", "--cost"],
        timeout,
        "OpenCode stats",
    )
    .await
    {
        Ok(cap) => cap,
        Err(err) => return FetchOutcome::Error(err),
    };

    let week_stdout = String::from_utf8_lossy(&week_cap.stdout);
    let week_stderr = String::from_utf8_lossy(&week_cap.stderr);
    if week_cap.exit_code != Some(0) {
        return summarize_cli_failure(
            "OpenCode stats",
            week_cap.exit_code,
            &week_stdout,
            &week_stderr,
        );
    }

    let week = match parse_opencode_stats_json(&week_stdout) {
        Ok(summary) => summary,
        Err(err) => return FetchOutcome::Error(redact_secrets(&err, &[])),
    };

    let all_time = if week.sessions == 0 && week.total_tokens == 0 {
        match run_bounded_cli(
            binary,
            vec!["stats", "--json", "--all", "--cost"],
            timeout,
            "OpenCode stats",
        )
        .await
        {
            Ok(all_cap) if all_cap.exit_code == Some(0) => {
                let all_stdout = String::from_utf8_lossy(&all_cap.stdout);
                parse_opencode_stats_json(&all_stdout).ok()
            }
            _ => None,
        }
    } else {
        None
    };

    FetchOutcome::Ok(build_opencode_quota(&week, all_time.as_ref(), now_ms))
}
