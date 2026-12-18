use std::sync::OnceLock;
use std::time::Duration;

use reqwest::header::HeaderMap;
use serde_json::Value;

use super::credentials::{ClaudeCredentials, CodexCredentials, format_plan_label, redact_secrets};
use super::{ProviderQuota, ProviderQuotaStatus, QuotaCredits, QuotaWindow, sanitize_percent};

pub const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub const DEFAULT_RATE_LIMIT_COOLDOWN_SECS: u64 = 900;

const HTTP_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_HTTP_BODY_BYTES: usize = 512 * 1024;
const MIN_COOLDOWN_SECS: u64 = 10;
const MAX_COOLDOWN_SECS: u64 = 3600;
const TIMESTAMP_SECONDS_THRESHOLD: i64 = 100_000_000_000;

#[derive(Debug, Clone, PartialEq)]
pub enum FetchOutcome {
    Ok(ProviderQuota),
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
