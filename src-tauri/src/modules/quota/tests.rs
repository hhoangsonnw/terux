use std::collections::HashMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use base64::Engine as _;

use super::credentials::{
    CredentialLoadResult, claude_plan_label, extract_codex_jwt_claims, extract_jwt_exp_ms,
    format_plan_label, load_claude_credentials_with, load_codex_credentials_from,
    load_cursor_credentials_with, parse_claude_credentials_json, parse_codex_auth_json,
    parse_cursor_credentials, redact_secrets,
};
use super::providers::{
    DEFAULT_RATE_LIMIT_COOLDOWN_SECS, FetchOutcome, OpenCodeStatsSummary, build_http_client,
    build_opencode_quota, classify_agy_cli_failure, fetch_agy_usage_with_timeout,
    fetch_claude_usage, fetch_codex_usage, fetch_cursor_usage, fetch_opencode_usage_with_timeout,
    format_agy_bucket_label, format_compact_tokens, format_window_duration_label,
    parse_agy_usage_response, parse_claude_usage_response, parse_codex_usage_response,
    parse_cursor_usage_response, parse_iso8601_ms, parse_opencode_stats_json,
    parse_retry_after_secs,
};
use super::{
    CACHE_TTL_MS, ERROR_CACHE_TTL_MS, FORCE_MIN_INTERVAL_MS, PROVIDER_SPECS, ProviderQuota,
    ProviderQuotaStatus, QuotaService, QuotaSnapshot, QuotaWindow, build_search_dirs,
    detect_installed_provider_bins_in, detect_installed_providers_in, find_binary_in_dirs,
    sanitize_percent,
};

fn make_jwt(payload_json: &str) -> String {
    let b64 = |raw: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());
    format!(
        "{}.{}.{}",
        b64(r#"{"alg":"RS256","typ":"JWT"}"#),
        b64(payload_json),
        b64("sig")
    )
}

#[cfg(unix)]
fn write_executable(dir: &std::path::Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

#[test]
fn search_dirs_deduplicate_and_include_user_bins() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let local_bin = home.join(".local/bin");
    let custom_bin = tmp.path().join("custom");
    let raw_path = std::env::join_paths([&local_bin, &custom_bin, &custom_bin]).unwrap();

    let dirs = build_search_dirs(Some(raw_path.as_os_str()), Some(&home));
    assert_eq!(dirs[0], local_bin);
    assert_eq!(dirs[1], custom_bin);
    assert_eq!(dirs.iter().filter(|d| **d == local_bin).count(), 1);
    assert_eq!(dirs.iter().filter(|d| **d == custom_bin).count(), 1);
    assert!(dirs.contains(&home.join(".npm-global/bin")));
    assert!(dirs.contains(&home.join(".opencode/bin")));
    assert!(dirs.contains(&home.join(".cargo/bin")));
    assert!(dirs.contains(&home.join(".bun/bin")));
    assert!(dirs.contains(&home.join(".volta/bin")));
}

#[test]
fn detects_executables_and_aliases_while_ignoring_non_executables() {
    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        write_executable(&bin_dir, "antigravity");
        write_executable(&bin_dir, "agent");
        write_executable(&bin_dir, "github-copilot-cli");

        let non_exec = bin_dir.join("claude");
        fs::write(&non_exec, "not executable").unwrap();
        let mut perms = fs::metadata(&non_exec).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&non_exec, perms).unwrap();
    }
    #[cfg(windows)]
    {
        fs::write(bin_dir.join("antigravity.cmd"), "@echo off\n").unwrap();
        fs::write(bin_dir.join("agent.exe"), "stub").unwrap();
        fs::write(bin_dir.join("github-copilot-cli.exe"), "stub").unwrap();
    }

    let dirs = vec![bin_dir];
    let detected = detect_installed_providers_in(&dirs);
    assert_eq!(detected.len(), PROVIDER_SPECS.len());

    let found_map: std::collections::HashMap<&str, bool> =
        detected.into_iter().map(|(spec, ok)| (spec.id, ok)).collect();

    #[cfg(unix)]
    assert_eq!(found_map.get("claude"), Some(&false));
    assert_eq!(found_map.get("agy"), Some(&true));
    assert_eq!(found_map.get("cursor"), Some(&true));
    assert_eq!(found_map.get("copilot"), Some(&true));
    assert_eq!(found_map.get("qwen"), Some(&false));
    assert!(find_binary_in_dirs("", &dirs).is_none());
    assert!(find_binary_in_dirs("../agent", &dirs).is_none());
    assert!(find_binary_in_dirs(r"sub\agent", &dirs).is_none());
}

#[test]
fn sanitize_percent_and_plan_labels_handle_edge_cases() {
    assert_eq!(sanitize_percent(-5.0), 0.0);
    assert_eq!(sanitize_percent(f64::NAN), 0.0);
    assert_eq!(sanitize_percent(f64::INFINITY), 0.0);
    assert_eq!(sanitize_percent(42.5), 42.5);
    assert_eq!(sanitize_percent(1200.0), 999.0);

    assert_eq!(format_plan_label(Some(" pro ")).as_deref(), Some("Pro"));
    assert_eq!(format_plan_label(Some("MAX")).as_deref(), Some("Max"));
    assert_eq!(format_plan_label(Some("claude_max")).as_deref(), Some("Max"));
    assert_eq!(format_plan_label(Some("chatgpt_plus")).as_deref(), Some("Plus"));
    assert_eq!(
        format_plan_label(Some("claude_max_5x")).as_deref(),
        Some("Max 5x")
    );
    assert_eq!(
        format_plan_label(Some("enterprise")).as_deref(),
        Some("Enterprise")
    );
    assert_eq!(format_plan_label(Some("")), None);
    assert_eq!(format_plan_label(Some("very_long_custom_tier_name_over_24")), None);

    assert_eq!(
        claude_plan_label(Some("max"), Some("default_claude_max_20x")).as_deref(),
        Some("Max 20x")
    );
    assert_eq!(
        claude_plan_label(Some("max"), Some("default_claude_max_5x")).as_deref(),
        Some("Max 5x")
    );
    assert_eq!(
        claude_plan_label(Some("pro"), Some("default_claude_ai")).as_deref(),
        Some("Pro")
    );
}

#[test]
fn claude_loader_prefers_fresh_file_before_keychain_and_falls_back_when_expired() {
    let tmp = tempfile::tempdir().unwrap();
    let claude_dir = tmp.path();
    let now_ms = 1_800_000_000_000;

    let fresh_json = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "sk-ant-oat-fresh-secret-123456",
            "expiresAt": now_ms + 3_600_000,
            "subscriptionType": "pro",
            "rateLimitTier": "default_claude_ai"
        }
    })
    .to_string();
    fs::write(claude_dir.join(".credentials.json"), &fresh_json).unwrap();

    let keychain_called = AtomicBool::new(false);
    let fresh = load_claude_credentials_with(claude_dir, now_ms, || {
        keychain_called.store(true, Ordering::Relaxed);
        Ok(None)
    });
    assert!(!keychain_called.load(Ordering::Relaxed));
    let CredentialLoadResult::Loaded(creds) = fresh else {
        panic!("expected fresh file credentials, got {fresh:?}");
    };
    assert_eq!(creds.access_token(), "sk-ant-oat-fresh-secret-123456");
    assert_eq!(creds.plan_label().as_deref(), Some("Pro"));

    // Expired file falls back to Keychain and recovers if Keychain has a valid token.
    let expired_json = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "sk-ant-oat-expired-secret-999",
            "expiresAt": now_ms - 1_000,
            "subscriptionType": "pro"
        }
    })
    .to_string();
    fs::write(claude_dir.join(".credentials.json"), &expired_json).unwrap();

    let recovered = load_claude_credentials_with(claude_dir, now_ms, || {
        Ok(Some(
            serde_json::json!({
                "claudeAiOauth": {
                    "accessToken": "sk-ant-oat-keychain-secret-777",
                    "expiresAt": now_ms + 60_000,
                    "subscriptionType": "max"
                }
            })
            .to_string(),
        ))
    });
    let CredentialLoadResult::Loaded(kc_creds) = recovered else {
        panic!("expected keychain fallback credentials");
    };
    assert_eq!(kc_creds.access_token(), "sk-ant-oat-keychain-secret-777");
    assert_eq!(kc_creds.plan_label().as_deref(), Some("Max"));

    // When Keychain returns None, expired file reports AuthExpired with plan label.
    let expired = load_claude_credentials_with(claude_dir, now_ms, || Ok(None));
    assert_eq!(
        expired,
        CredentialLoadResult::AuthExpired {
            plan: Some("Pro".to_owned())
        }
    );

    // Missing file + missing Keychain -> NotLoggedIn.
    let empty_dir = tmp.path().join("empty");
    fs::create_dir_all(&empty_dir).unwrap();
    assert_eq!(
        load_claude_credentials_with(&empty_dir, now_ms, || Ok(None)),
        CredentialLoadResult::NotLoggedIn
    );

    // Malformed JSON -> Error without leaking raw JSON text.
    let secret_payload = "{ not valid json sk-ant-secret-token";
    let malformed = parse_claude_credentials_json(secret_payload, now_ms);
    let CredentialLoadResult::Error(msg) = malformed else {
        panic!("expected error");
    };
    assert!(!msg.contains("sk-ant-secret-token"));
}

#[test]
fn codex_loader_parses_jwt_exp_api_key_and_missing_states() {
    let tmp = tempfile::tempdir().unwrap();
    let codex_dir = tmp.path();
    let now_ms = 1_800_000_000_000;

    let future_jwt = make_jwt(r#"{"sub":"user-1","exp":1800003600}"#);
    assert_eq!(extract_jwt_exp_ms(&future_jwt), Some(1_800_003_600_000));

    let valid_auth = serde_json::json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": {
            "access_token": future_jwt,
            "account_id": "acct-secret-12345"
        }
    })
    .to_string();
    fs::write(codex_dir.join("auth.json"), &valid_auth).unwrap();

    let loaded = load_codex_credentials_from(codex_dir, now_ms);
    let CredentialLoadResult::Loaded(codex) = loaded else {
        panic!("expected loaded codex creds, got {loaded:?}");
    };
    assert_eq!(codex.access_token(), future_jwt);
    assert_eq!(codex.account_id(), Some("acct-secret-12345"));
    assert_eq!(codex.expires_at_ms, Some(1_800_003_600_000));

    // Past exp -> AuthExpired.
    let expired_jwt = make_jwt(r#"{"sub":"user-1","exp":1799999000}"#);
    let expired_auth = serde_json::json!({
        "tokens": { "access_token": expired_jwt, "account_id": "acct-1" }
    })
    .to_string();
    assert_eq!(
        parse_codex_auth_json(&expired_auth, now_ms),
        CredentialLoadResult::AuthExpired { plan: None }
    );

    // Non-JWT opaque token -> Loaded with expires_at_ms: None.
    let opaque_auth = serde_json::json!({
        "tokens": { "access_token": "opaque-token-without-dots" }
    })
    .to_string();
    let CredentialLoadResult::Loaded(opaque) = parse_codex_auth_json(&opaque_auth, now_ms) else {
        panic!("expected opaque token to load");
    };
    assert_eq!(opaque.expires_at_ms, None);

    // API key only -> ApiKeyOnly.
    let api_key_auth = serde_json::json!({
        "auth_mode": "apikey",
        "OPENAI_API_KEY": "sk-proj-synthetic-key-0000"
    })
    .to_string();
    assert_eq!(
        parse_codex_auth_json(&api_key_auth, now_ms),
        CredentialLoadResult::ApiKeyOnly
    );

    // Null API key + empty tokens -> NotLoggedIn.
    let logged_out = serde_json::json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": {}
    })
    .to_string();
    assert_eq!(
        parse_codex_auth_json(&logged_out, now_ms),
        CredentialLoadResult::NotLoggedIn
    );
}

#[test]
fn credentials_debug_and_redaction_never_expose_secrets() {
    let now_ms = 1_800_000_000_000;
    let claude_raw = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "sk-ant-oat-super-secret-value",
            "expiresAt": now_ms + 60_000,
            "subscriptionType": "pro"
        }
    })
    .to_string();
    let CredentialLoadResult::Loaded(claude) = parse_claude_credentials_json(&claude_raw, now_ms)
    else {
        panic!("expected claude creds");
    };
    let claude_dbg = format!("{claude:?}");
    assert!(claude_dbg.contains("<redacted>"));
    assert!(!claude_dbg.contains("sk-ant-oat-super-secret-value"));

    let jwt = make_jwt(r#"{"exp":1800003600}"#);
    let codex_raw = serde_json::json!({
        "tokens": {
            "access_token": jwt,
            "account_id": "acct-private-xyz987"
        }
    })
    .to_string();
    let CredentialLoadResult::Loaded(codex) = parse_codex_auth_json(&codex_raw, now_ms) else {
        panic!("expected codex creds");
    };
    let codex_dbg = format!("{codex:?}");
    assert!(codex_dbg.contains("<redacted>"));
    assert!(!codex_dbg.contains(&jwt));
    assert!(!codex_dbg.contains("acct-private-xyz987"));

    let raw_err = format!(
        "request failed for token={} account=acct-private-xyz987 and extra {}",
        jwt,
        "ä".repeat(200)
    );
    let sanitized = redact_secrets(&raw_err, &[&jwt, "acct-private-xyz987", "short"]);
    assert!(!sanitized.contains(&jwt));
    assert!(!sanitized.contains("acct-private-xyz987"));
    assert!(sanitized.contains("[redacted]"));
    assert!(sanitized.chars().count() <= 160);
}

#[test]
fn regression_keychain_error_unmasked_bounded_files_codex_claims_and_prefix_redaction() {
    let tmp = tempfile::tempdir().unwrap();
    let now_ms = 1_800_000_000_000;

    // 1. Partial file (`mcpOAuth` only) must NOT mask a Keychain error or malformed payload.
    let partial_dir = tmp.path().join("partial");
    fs::create_dir_all(&partial_dir).unwrap();
    fs::write(
        partial_dir.join(".credentials.json"),
        r#"{"mcpOAuth":{"context7":{"accessToken":"mcp-only"}}}"#,
    )
    .unwrap();
    assert_eq!(
        load_claude_credentials_with(&partial_dir, now_ms, || {
            Err("Keychain access unavailable".to_owned())
        }),
        CredentialLoadResult::Error("Keychain access unavailable".to_owned())
    );
    assert_eq!(
        load_claude_credentials_with(&partial_dir, now_ms, || Ok(Some("{bad json".to_owned()))),
        CredentialLoadResult::Error("malformed Claude credentials JSON".to_owned())
    );
    assert_eq!(
        load_claude_credentials_with(&partial_dir, now_ms, || Ok(None)),
        CredentialLoadResult::NotLoggedIn
    );

    // 2. Oversized files (> 1 MiB) and non-regular paths fail cleanly with Error.
    let oversized_dir = tmp.path().join("oversized");
    fs::create_dir_all(&oversized_dir).unwrap();
    let big_bytes = vec![b' '; 1024 * 1024 + 32];
    fs::write(oversized_dir.join(".credentials.json"), &big_bytes).unwrap();
    fs::write(oversized_dir.join("auth.json"), &big_bytes).unwrap();
    assert!(matches!(
        load_claude_credentials_with(&oversized_dir, now_ms, || Ok(None)),
        CredentialLoadResult::Error(_)
    ));
    assert!(matches!(
        load_codex_credentials_from(&oversized_dir, now_ms),
        CredentialLoadResult::Error(_)
    ));

    // 3. Codex `auth_mode: "apikey"` takes precedence over stale `tokens.access_token`.
    let future_jwt = make_jwt(
        r#"{"exp":1800003600.5,"https://api.openai.com/auth":{"chatgpt_account_id":"acct-from-jwt-999","chatgpt_plan_type":"free"}}"#,
    );
    let claims = extract_codex_jwt_claims(&future_jwt);
    assert_eq!(claims.expires_at_ms, Some(1_800_003_600_500));
    assert_eq!(claims.account_id.as_deref(), Some("acct-from-jwt-999"));
    assert_eq!(claims.plan.as_deref(), Some("Free"));

    let apikey_with_stale_tokens = serde_json::json!({
        "auth_mode": "apikey",
        "OPENAI_API_KEY": "sk-live-test-key",
        "tokens": { "access_token": future_jwt, "account_id": "stale-acct" }
    })
    .to_string();
    assert_eq!(
        parse_codex_auth_json(&apikey_with_stale_tokens, now_ms),
        CredentialLoadResult::ApiKeyOnly
    );

    // 4. Codex falls back to JWT `chatgpt_account_id` + carries `chatgpt_plan_type` into Loaded and AuthExpired.
    let chatgpt_no_top_acct = serde_json::json!({
        "auth_mode": "chatgpt",
        "tokens": { "access_token": future_jwt }
    })
    .to_string();
    let CredentialLoadResult::Loaded(codex_from_jwt) =
        parse_codex_auth_json(&chatgpt_no_top_acct, now_ms)
    else {
        panic!("expected codex credentials with JWT claims");
    };
    assert_eq!(codex_from_jwt.account_id(), Some("acct-from-jwt-999"));
    assert_eq!(codex_from_jwt.plan.as_deref(), Some("Free"));

    let expired_jwt_with_plan = make_jwt(
        r#"{"exp":"1799999000","https://api.openai.com/auth":{"chatgpt_plan_type":"plus"}}"#,
    );
    let expired_json = serde_json::json!({
        "tokens": { "access_token": expired_jwt_with_plan }
    })
    .to_string();
    assert_eq!(
        parse_codex_auth_json(&expired_json, now_ms),
        CredentialLoadResult::AuthExpired {
            plan: Some("Plus".to_owned())
        }
    );

    // 5. Prefix + superstring redaction and Bearer token scrubbing leave zero secret fragments.
    let prefix_msg =
        "failed with secret-longer-token and Authorization: Bearer eyJhbGciOiJSUzI1NiJ9.payload.sig;";
    let scrubbed = redact_secrets(prefix_msg, &["secret", "secret-longer-token"]);
    assert!(!scrubbed.contains("-longer-token"));
    assert!(!scrubbed.contains("eyJhbGciOiJSUzI1NiJ9"));
    assert_eq!(
        scrubbed,
        "failed with [redacted] and Authorization: Bearer [redacted];"
    );
}

#[test]
fn iso8601_and_duration_helpers_handle_offsets_leap_days_and_retry_after() {
    assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_iso8601_ms("2024-02-29T12:00:00.5Z"),
        Some(1_709_208_000_500)
    );
    assert_eq!(
        parse_iso8601_ms("2026-03-10T04:59:59.771647+00:00"),
        parse_iso8601_ms("2026-03-10T06:59:59.771+02:00")
    );
    assert_eq!(
        parse_iso8601_ms("2026-03-10T00:00:00-07:00"),
        parse_iso8601_ms("2026-03-10T07:00:00Z")
    );
    assert_eq!(
        parse_iso8601_ms("2026-03-10T05:30:00+0530"),
        parse_iso8601_ms("2026-03-10T00:00:00Z")
    );

    assert_eq!(parse_iso8601_ms("2025-02-29T00:00:00Z"), None);
    assert_eq!(parse_iso8601_ms("2026-13-01T00:00:00Z"), None);
    assert_eq!(parse_iso8601_ms("2026-03-10T00:00:00"), None);

    assert_eq!(format_window_duration_label(18_000), "5h");
    assert_eq!(format_window_duration_label(604_800), "7d");
    assert_eq!(format_window_duration_label(86_400), "1d");
    assert_eq!(format_window_duration_label(7_200), "2h");
    assert_eq!(format_window_duration_label(900), "15m");
    assert_eq!(format_window_duration_label(45), "45s");

    assert_eq!(parse_retry_after_secs(None), DEFAULT_RATE_LIMIT_COOLDOWN_SECS);
    assert_eq!(parse_retry_after_secs(Some("5")), 10);
    assert_eq!(parse_retry_after_secs(Some("120")), 120);
    assert_eq!(parse_retry_after_secs(Some("99999")), 3600);
}

#[test]
fn claude_usage_parser_handles_standard_and_enterprise_accounts() {
    let now_ms = 1_800_000_000_000;
    let standard = serde_json::json!({
        "five_hour": {
            "utilization": 37.5,
            "resets_at": "2026-03-10T04:59:59.000000+00:00"
        },
        "seven_day": {
            "utilization": 26.0,
            "resets_at": "2026-03-15T14:59:59.771647+00:00"
        },
        "seven_day_opus": null,
        "seven_day_sonnet": {
            "utilization": 1.0,
            "resets_at": "2026-03-16T20:59:59Z"
        },
        "extra_usage": {
            "is_enabled": true,
            "monthly_limit": 200.0,
            "used_credits": 14.5,
            "utilization": 7.25
        }
    })
    .to_string();

    let parsed = parse_claude_usage_response(&standard, Some("Pro".to_owned()), now_ms).unwrap();
    assert_eq!(parsed.status, ProviderQuotaStatus::Ok);
    assert_eq!(parsed.plan.as_deref(), Some("Pro"));
    assert_eq!(parsed.windows.len(), 3);
    assert_eq!(parsed.windows[0].label, "5h");
    assert_eq!(parsed.windows[0].used_percent, 37.5);
    assert!(parsed.windows[0].resets_at_ms.is_some());
    assert_eq!(parsed.windows[1].label, "7d");
    assert_eq!(parsed.windows[2].label, "7d Sonnet");
    assert_eq!(
        parsed.credits.as_ref().and_then(|c| c.used),
        Some(14.5)
    );
    assert_eq!(
        parsed.credits.as_ref().and_then(|c| c.limit),
        Some(200.0)
    );

    let enterprise = serde_json::json!({
        "five_hour": null,
        "seven_day": null,
        "extra_usage": {
            "is_enabled": true,
            "monthly_limit": 500.0,
            "used_credits": 312.5,
            "utilization": 62.5
        }
    })
    .to_string();
    let ent =
        parse_claude_usage_response(&enterprise, Some("Enterprise".to_owned()), now_ms).unwrap();
    assert_eq!(ent.windows.len(), 1);
    assert_eq!(ent.windows[0].id, "extra_usage");
    assert_eq!(ent.windows[0].label, "Monthly");
    assert_eq!(ent.windows[0].used_percent, 62.5);
}

#[test]
fn codex_usage_parser_handles_windows_additional_limits_and_credits() {
    let now_ms = 1_800_000_000_000;
    let payload = serde_json::json!({
        "plan_type": "plus",
        "rate_limit": {
            "primary_window": {
                "used_percent": 15,
                "limit_window_seconds": 18000,
                "reset_at": 1_800_010_000
            },
            "secondary_window": {
                "used_percent": 42.5,
                "limit_window_seconds": 604800,
                "reset_after_seconds": 312000
            }
        },
        "additional_rate_limits": [
            {
                "limit_name": "Code_Review",
                "rate_limit": {
                    "primary_window": {
                        "used_percent": 12.5,
                        "limit_window_seconds": 86400,
                        "reset_after_seconds": 3600
                    }
                }
            }
        ],
        "credits": {
            "has_credits": true,
            "balance": "14.25"
        }
    })
    .to_string();

    let parsed = parse_codex_usage_response(&payload, Some("Free".to_owned()), now_ms).unwrap();
    assert_eq!(parsed.status, ProviderQuotaStatus::Ok);
    assert_eq!(parsed.plan.as_deref(), Some("Plus"));
    assert_eq!(parsed.windows.len(), 3);
    assert_eq!(parsed.windows[0].label, "5h");
    assert_eq!(parsed.windows[0].used_percent, 15.0);
    assert_eq!(parsed.windows[0].resets_at_ms, Some(1_800_010_000_000));
    assert_eq!(parsed.windows[1].label, "7d");
    assert_eq!(
        parsed.windows[1].resets_at_ms,
        Some(now_ms + 312_000 * 1000)
    );
    assert_eq!(parsed.windows[2].label, "Code Review");
    assert_eq!(parsed.windows[2].used_percent, 12.5);
    assert_eq!(
        parsed.credits.as_ref().and_then(|c| c.balance),
        Some(14.25)
    );
}

#[tokio::test]
async fn quota_service_coalesces_concurrent_calls_caches_and_handles_cooldown_and_expiry() {
    let service = QuotaService::default();
    let detected: Vec<_> = PROVIDER_SPECS
        .iter()
        .map(|spec| (spec, matches!(spec.id, "claude" | "gemini")))
        .collect();

    let claude_calls = Arc::new(AtomicUsize::new(0));
    let t0 = 1_800_000_000_000_i64;

    let make_ok_quota = |used: f64, ts: i64| ProviderQuota {
        id: "claude".to_owned(),
        name: "Claude Code".to_owned(),
        detected: true,
        live_supported: true,
        status: ProviderQuotaStatus::Ok,
        plan: Some("Pro".to_owned()),
        windows: vec![QuotaWindow {
            id: "five_hour".to_owned(),
            label: "5h".to_owned(),
            used_percent: used,
            resets_at_ms: Some(ts + 3_600_000),
        }],
        credits: None,
        stale: false,
        message: None,
        updated_at_ms: Some(ts),
    };

    // Concurrent requests coalesce under singleflight lock.
    let (s1, s2) = tokio::join!(
        service.snapshot_with(false, t0, detected.clone(), |id, _| {
            let counter = Arc::clone(&claude_calls);
            async move {
                assert_eq!(id, "claude");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                counter.fetch_add(1, Ordering::SeqCst);
                FetchOutcome::Ok(make_ok_quota(33.0, t0))
            }
        }),
        service.snapshot_with(false, t0, detected.clone(), |id, _| {
            let counter = Arc::clone(&claude_calls);
            async move {
                assert_eq!(id, "claude");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                counter.fetch_add(1, Ordering::SeqCst);
                FetchOutcome::Ok(make_ok_quota(33.0, t0))
            }
        })
    );
    assert_eq!(claude_calls.load(Ordering::SeqCst), 1);
    assert_eq!(s1.providers.len(), PROVIDER_SPECS.len());
    assert_eq!(s2, s1);

    let gemini = s1.providers.iter().find(|p| p.id == "gemini").unwrap();
    assert!(gemini.detected);
    assert!(!gemini.live_supported);
    assert_eq!(gemini.status, ProviderQuotaStatus::DetectedNoApi);
    assert_eq!(gemini.message.as_deref(), Some("Detected · Usage N/A"));

    let codex = s1.providers.iter().find(|p| p.id == "codex").unwrap();
    assert!(!codex.detected);
    assert_eq!(codex.status, ProviderQuotaStatus::NotLoggedIn);

    // Within CACHE_TTL_MS without force: uses cache.
    let cached = service
        .snapshot_with(false, t0 + CACHE_TTL_MS - 1, detected.clone(), |_, _| async {
            panic!("should serve cached snapshot inside TTL");
        })
        .await;
    assert_eq!(cached.fetched_at_ms, t0);

    // Within FORCE_MIN_INTERVAL_MS even with force: throttled to cached snapshot.
    let forced_too_soon = service
        .snapshot_with(
            true,
            t0 + FORCE_MIN_INTERVAL_MS - 1,
            detected.clone(),
            |_, _| async { panic!("force throttle should serve cache") },
        )
        .await;
    assert_eq!(forced_too_soon.fetched_at_ms, t0);

    // After FORCE_MIN_INTERVAL_MS with force: 429 enters 120s cooldown preserving last_good as stale.
    let limited = service
        .snapshot_with(
            true,
            t0 + FORCE_MIN_INTERVAL_MS + 1000,
            detected.clone(),
            |_, _| async { FetchOutcome::RateLimited { retry_after_secs: 120 } },
        )
        .await;
    let claude_limited = limited.providers.iter().find(|p| p.id == "claude").unwrap();
    assert_eq!(claude_limited.status, ProviderQuotaStatus::RateLimited);
    assert!(claude_limited.stale);
    assert_eq!(claude_limited.windows.len(), 1);
    assert_eq!(claude_limited.windows[0].used_percent, 33.0);

    // During active 429 cooldown, even forced refresh skips fetch_live and keeps stale data.
    let still_limited = service
        .snapshot_with(
            true,
            t0 + FORCE_MIN_INTERVAL_MS + 20_000,
            detected.clone(),
            |_, _| async { panic!("should not fetch while rate-limited") },
        )
        .await;
    let claude_cooldown = still_limited
        .providers
        .iter()
        .find(|p| p.id == "claude")
        .unwrap();
    assert_eq!(claude_cooldown.status, ProviderQuotaStatus::RateLimited);
    assert!(claude_cooldown.stale);
    assert_eq!(claude_cooldown.windows[0].used_percent, 33.0);

    // After cooldown expires: Error preserves stale windows, then AuthExpired clears them.
    let errored = service
        .snapshot_with(true, t0 + 200_000, detected.clone(), |_, _| async {
            FetchOutcome::Error("upstream 502".to_owned())
        })
        .await;
    let claude_err = errored.providers.iter().find(|p| p.id == "claude").unwrap();
    assert_eq!(claude_err.status, ProviderQuotaStatus::Error);
    assert!(claude_err.stale);
    assert_eq!(claude_err.windows.len(), 1);

    let expired = service
        .snapshot_with(true, t0 + 210_000, detected, |_, _| async {
            FetchOutcome::AuthExpired {
                plan: Some("Pro".to_owned()),
                message: "Token expired - run claude to refresh".to_owned(),
            }
        })
        .await;
    let claude_exp = expired.providers.iter().find(|p| p.id == "claude").unwrap();
    assert_eq!(claude_exp.status, ProviderQuotaStatus::AuthExpired);
    assert!(!claude_exp.stale);
    assert!(claude_exp.windows.is_empty());
}

type MockResponseSpec = (&'static str, Vec<(&'static str, &'static str)>, String);
type MockServerHandle = (
    String,
    Arc<std::sync::Mutex<Vec<HashMap<String, String>>>>,
    thread::JoinHandle<()>,
);

fn spawn_mock_http_server(responses: Vec<MockResponseSpec>) -> MockServerHandle {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_clone = Arc::clone(&captured);

    let handle = thread::spawn(move || {
        for (status_line, extra_headers, body) in responses {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).expect("read req");
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let req_text = String::from_utf8_lossy(&raw);
            let mut hdr_map = HashMap::new();
            let mut lines = req_text.lines();
            if let Some(first_line) = lines.next() {
                hdr_map.insert("_request_line".to_owned(), first_line.trim().to_owned());
            }
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    hdr_map.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                }
            }
            captured_clone.lock().unwrap().push(hdr_map);

            let mut resp = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (hk, hv) in extra_headers {
                resp.push_str(&format!("{hk}: {hv}\r\n"));
            }
            resp.push_str("\r\n");
            resp.push_str(&body);
            stream.write_all(resp.as_bytes()).expect("write resp");
        }
    });

    (format!("http://{addr}/usage"), captured, handle)
}

#[tokio::test]
async fn http_fetchers_send_expected_headers_and_handle_200_401_429_and_redaction() {
    let now_ms = 1_800_000_000_000_i64;
    let client = build_http_client().unwrap();

    let claude_json = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "sk-ant-secret-loopback-token",
            "expiresAt": now_ms + 3_600_000,
            "subscriptionType": "pro"
        }
    })
    .to_string();
    let CredentialLoadResult::Loaded(claude_creds) =
        parse_claude_credentials_json(&claude_json, now_ms)
    else {
        panic!("expected claude creds");
    };

    let codex_jwt = make_jwt(
        r#"{"exp":1800003600,"https://api.openai.com/auth":{"chatgpt_account_id":"acct-loopback-xyz","chatgpt_plan_type":"plus"}}"#,
    );
    let codex_json = serde_json::json!({
        "tokens": { "access_token": codex_jwt }
    })
    .to_string();
    let CredentialLoadResult::Loaded(codex_creds) = parse_codex_auth_json(&codex_json, now_ms)
    else {
        panic!("expected codex creds");
    };

    let (url, captured, handle) = spawn_mock_http_server(vec![
        (
            "200 OK",
            vec![],
            r#"{"five_hour":{"utilization":22.0,"resets_at":"2026-03-10T05:00:00Z"},"seven_day":null}"#.to_owned(),
        ),
        ("401 Unauthorized", vec![], r#"{"error":"expired"}"#.to_owned()),
        (
            "200 OK",
            vec![],
            r#"{"plan_type":"team","rate_limit":{"primary_window":{"used_percent":44,"limit_window_seconds":18000,"reset_after_seconds":600}}}"#.to_owned(),
        ),
        (
            "429 Too Many Requests",
            vec![("Retry-After", "120")],
            r#"{"error":"slow down"}"#.to_owned(),
        ),
    ]);

    let c_ok = fetch_claude_usage(&client, &url, &claude_creds, now_ms).await;
    let FetchOutcome::Ok(c_quota) = c_ok else {
        panic!("expected claude 200 ok, got {c_ok:?}");
    };
    assert_eq!(c_quota.windows[0].used_percent, 22.0);

    let c_401 = fetch_claude_usage(&client, &url, &claude_creds, now_ms).await;
    assert!(matches!(c_401, FetchOutcome::AuthExpired { .. }));

    let o_ok = fetch_codex_usage(&client, &url, &codex_creds, now_ms).await;
    let FetchOutcome::Ok(o_quota) = o_ok else {
        panic!("expected codex 200 ok, got {o_ok:?}");
    };
    assert_eq!(o_quota.plan.as_deref(), Some("Team"));
    assert_eq!(o_quota.windows[0].used_percent, 44.0);

    let o_429 = fetch_codex_usage(&client, &url, &codex_creds, now_ms).await;
    assert_eq!(o_429, FetchOutcome::RateLimited { retry_after_secs: 120 });

    handle.join().unwrap();

    {
        let headers = captured.lock().unwrap();
        assert_eq!(headers.len(), 4);
        assert_eq!(
            headers[0].get("authorization").map(String::as_str),
            Some("Bearer sk-ant-secret-loopback-token")
        );
        assert_eq!(
            headers[0].get("anthropic-beta").map(String::as_str),
            Some("oauth-2025-04-20")
        );
        assert_eq!(
            headers[0].get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            headers[2].get("authorization").map(String::as_str),
            Some(format!("Bearer {codex_jwt}").as_str())
        );
        assert_eq!(
            headers[2].get("chatgpt-account-id").map(String::as_str),
            Some("acct-loopback-xyz")
        );
    }

    // Closed port transport error never leaks secret tokens or account IDs.
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);
    let closed_url = format!(
        "http://127.0.0.1:{closed_port}/usage?token={codex_jwt}&acct=acct-loopback-xyz"
    );
    let FetchOutcome::Error(err_msg) =
        fetch_codex_usage(&client, &closed_url, &codex_creds, now_ms).await
    else {
        panic!("expected transport error");
    };
    assert!(!err_msg.contains(&codex_jwt));
    assert!(!err_msg.contains("acct-loopback-xyz"));
}

#[tokio::test]
async fn regression_5b_retry_after_codex_limits_error_ttl_token_switch_and_json_shape() {
    let now_ms = 1_800_000_000_000_i64;

    // 1. Fractional and invalid Retry-After parsing.
    assert_eq!(parse_retry_after_secs(Some("12.5")), 13);
    assert_eq!(parse_retry_after_secs(Some("0.2")), 10);
    assert_eq!(parse_retry_after_secs(Some("-5")), DEFAULT_RATE_LIMIT_COOLDOWN_SECS);
    assert_eq!(parse_retry_after_secs(Some("0")), DEFAULT_RATE_LIMIT_COOLDOWN_SECS);

    // 2. Codex limit_reached with null windows + reset_after_seconds: 0 + dual additional windows.
    let limit_reached_json = serde_json::json!({
        "plan_type": "pro",
        "rate_limit": {
            "allowed": false,
            "limit_reached": true,
            "primary_window": null,
            "secondary_window": null
        }
    })
    .to_string();
    let throttled = parse_codex_usage_response(&limit_reached_json, None, now_ms).unwrap();
    assert_eq!(throttled.windows.len(), 1);
    assert_eq!(throttled.windows[0].label, "Limit");
    assert_eq!(throttled.windows[0].used_percent, 100.0);

    let dual_additional_json = serde_json::json!({
        "rate_limit": {
            "primary_window": {
                "used_percent": 10,
                "limit_window_seconds": 18000,
                "reset_after_seconds": 0
            }
        },
        "additional_rate_limits": [
            {
                "limit_name": "Code_Review",
                "rate_limit": {
                    "primary_window": { "used_percent": 20, "limit_window_seconds": 18000 },
                    "secondary_window": { "used_percent": 50, "limit_window_seconds": 604800 }
                }
            }
        ]
    })
    .to_string();
    let dual = parse_codex_usage_response(&dual_additional_json, None, now_ms).unwrap();
    assert_eq!(dual.windows[0].resets_at_ms, Some(now_ms));
    assert_eq!(dual.windows.len(), 3);
    assert_eq!(dual.windows[1].label, "Code Review 5h");
    assert_eq!(dual.windows[1].used_percent, 20.0);
    assert_eq!(dual.windows[2].label, "Code Review 7d");
    assert_eq!(dual.windows[2].used_percent, 50.0);

    // JSON round-trip preserves usedPercent as a non-null number.
    let snap = QuotaSnapshot {
        providers: vec![dual],
        fetched_at_ms: now_ms,
    };
    let wire = serde_json::to_value(&snap).unwrap();
    assert_eq!(wire["providers"][0]["windows"][0]["usedPercent"], 10.0);

    // 3. ERROR_CACHE_TTL_MS (10s) governs Error snapshots without waiting 60s.
    let detected: Vec<_> = PROVIDER_SPECS
        .iter()
        .map(|spec| (spec, spec.id == "claude"))
        .collect();
    let err_service = QuotaService::default();
    let calls = Arc::new(AtomicUsize::new(0));

    let s_err = err_service
        .snapshot_with_tokens(false, now_ms, detected.clone(), (Some("tok-a"), None), |_, _| {
            let c = Arc::clone(&calls);
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                FetchOutcome::Error("offline on wake".to_owned())
            }
        })
        .await;
    assert_eq!(s_err.providers[0].status, ProviderQuotaStatus::Error);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Cached inside 10s error TTL.
    let _ = err_service
        .snapshot_with_tokens(
            false,
            now_ms + ERROR_CACHE_TTL_MS - 1,
            detected.clone(),
            (Some("tok-a"), None),
            |_, _| async { panic!("should cache transient error inside 10s") },
        )
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Re-fetched cleanly after 10s without needing force or 60s.
    let s_recovered = err_service
        .snapshot_with_tokens(
            false,
            now_ms + ERROR_CACHE_TTL_MS + 1,
            detected.clone(),
            (Some("tok-a"), None),
            |_, _| {
                let c = Arc::clone(&calls);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    FetchOutcome::Ok(ProviderQuota {
                        id: "claude".to_owned(),
                        name: "Claude Code".to_owned(),
                        detected: true,
                        live_supported: true,
                        status: ProviderQuotaStatus::Ok,
                        plan: Some("Pro".to_owned()),
                        windows: vec![QuotaWindow {
                            id: "five_hour".to_owned(),
                            label: "5h".to_owned(),
                            used_percent: 12.0,
                            resets_at_ms: None,
                        }],
                        credits: None,
                        stale: false,
                        message: None,
                        updated_at_ms: None,
                    })
                }
            },
        )
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(s_recovered.providers[0].status, ProviderQuotaStatus::Ok);

    // 4. Token change and logout immediately clear 429 cooldown & stale last_good.
    let switch_service = QuotaService::default();
    let _ = switch_service
        .snapshot_with_tokens(false, now_ms, detected.clone(), (Some("tok-acct-1"), None), |_, _| async {
            FetchOutcome::Ok(ProviderQuota {
                id: "claude".to_owned(),
                name: "Claude Code".to_owned(),
                detected: true,
                live_supported: true,
                status: ProviderQuotaStatus::Ok,
                plan: Some("Pro".to_owned()),
                windows: vec![QuotaWindow {
                    id: "five_hour".to_owned(),
                    label: "5h".to_owned(),
                    used_percent: 88.0,
                    resets_at_ms: None,
                }],
                credits: None,
                stale: false,
                message: None,
                updated_at_ms: None,
            })
        })
        .await;
    let _ = switch_service
        .snapshot_with_tokens(
            true,
            now_ms + FORCE_MIN_INTERVAL_MS + 1000,
            detected.clone(),
            (Some("tok-acct-1"), None),
            |_, _| async { FetchOutcome::RateLimited { retry_after_secs: 600 } },
        )
        .await;

    // Switching to tok-acct-2 bypasses tok-acct-1's cooldown and drops acct-1's 88% stale window.
    let switched = switch_service
        .snapshot_with_tokens(
            true,
            now_ms + FORCE_MIN_INTERVAL_MS * 3,
            detected.clone(),
            (Some("tok-acct-2"), None),
            |_, _| async {
                FetchOutcome::Ok(ProviderQuota {
                    id: "claude".to_owned(),
                    name: "Claude Code".to_owned(),
                    detected: true,
                    live_supported: true,
                    status: ProviderQuotaStatus::Ok,
                    plan: Some("Max".to_owned()),
                    windows: vec![QuotaWindow {
                        id: "five_hour".to_owned(),
                        label: "5h".to_owned(),
                        used_percent: 5.0,
                        resets_at_ms: None,
                    }],
                    credits: None,
                    stale: false,
                    message: None,
                    updated_at_ms: None,
                })
            },
        )
        .await;
    assert_eq!(switched.providers[0].status, ProviderQuotaStatus::Ok);
    assert_eq!(switched.providers[0].windows[0].used_percent, 5.0);
    assert!(!switched.providers[0].stale);

    // Rate-limit acct-2, then log out (detected: false -> None fingerprint) clears stale data.
    let _ = switch_service
        .snapshot_with_tokens(
            true,
            now_ms + FORCE_MIN_INTERVAL_MS * 5,
            detected,
            (Some("tok-acct-2"), None),
            |_, _| async { FetchOutcome::RateLimited { retry_after_secs: 600 } },
        )
        .await;
    let undetected: Vec<_> = PROVIDER_SPECS.iter().map(|spec| (spec, false)).collect();
    let logged_out = switch_service
        .snapshot_with_tokens(
            true,
            now_ms + FORCE_MIN_INTERVAL_MS * 7,
            undetected,
            (None, None),
            |_, _| async { panic!("should not fetch when logged out") },
        )
        .await;
    assert!(!logged_out.providers[0].detected);
    assert_eq!(logged_out.providers[0].status, ProviderQuotaStatus::NotLoggedIn);
    assert!(logged_out.providers[0].windows.is_empty());
}

#[test]
fn agy_usage_parser_converts_remaining_fractions_orders_windows_and_classifies_errors() {
    let now_ms = 1_800_000_000_000i64;
    let payload = r#"{
        "conversation_id": "",
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 0.733558714389801,
                                "reset_time": "2026-12-23T01:52:02Z"
                            },
                            {
                                "id": "gemini-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 0.9667064547538757,
                                "reset_time": "2026-12-18T22:32:19Z"
                            }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {
                                "id": "3p-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 0.4086613655090332,
                                "reset_time": "2026-12-24T17:45:26Z"
                            },
                            {
                                "id": "3p-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 1
                            }
                        ]
                    }
                ]
            }
        }
    }"#;

    let parsed = parse_agy_usage_response(&format!("warning banner\n{payload}"), now_ms).unwrap();
    assert_eq!(parsed.id, "agy");
    assert_eq!(parsed.name, "Antigravity");
    assert!(parsed.detected);
    assert!(parsed.live_supported);
    assert_eq!(parsed.status, ProviderQuotaStatus::Ok);
    assert_eq!(parsed.windows.len(), 4);

    assert_eq!(parsed.windows[0].id, "gemini-5h");
    assert_eq!(parsed.windows[0].label, "Gemini 5h");
    assert!((parsed.windows[0].used_percent - 3.3293545246124268).abs() < 1e-6);
    assert_eq!(
        parsed.windows[0].resets_at_ms,
        parse_iso8601_ms("2026-12-18T22:32:19Z")
    );

    assert_eq!(parsed.windows[1].id, "gemini-weekly");
    assert_eq!(parsed.windows[1].label, "Gemini 7d");
    assert!((parsed.windows[1].used_percent - 26.6441285610199).abs() < 1e-6);

    assert_eq!(parsed.windows[2].id, "3p-5h");
    assert_eq!(parsed.windows[2].label, "Claude/GPT 5h");
    assert_eq!(parsed.windows[2].used_percent, 0.0);
    assert_eq!(parsed.windows[2].resets_at_ms, None);

    assert_eq!(parsed.windows[3].id, "3p-weekly");
    assert_eq!(parsed.windows[3].label, "Claude/GPT 7d");
    assert!((parsed.windows[3].used_percent - 59.13386344909668).abs() < 1e-6);

    assert_eq!(
        format_agy_bucket_label("Custom Models", Some("daily"), None, "b1"),
        "Custom 1d"
    );
    assert_eq!(
        format_agy_bucket_label(
            "Other Models",
            None,
            Some("Burst Limit Remaining"),
            "b2"
        ),
        "Other Burst"
    );

    let edge_payload = r#"{
        "status": "SUCCESS",
        "groups": [
            {
                "name": "Custom Models",
                "buckets": [
                    { "id": "over", "window": "daily", "remaining_fraction": 1.5 },
                    { "id": "under", "window": "monthly", "remaining_fraction": -0.2 },
                    { "id": "pct", "window": "custom", "used_percent": 42.0 }
                ]
            }
        ]
    }"#;
    let edge = parse_agy_usage_response(edge_payload, now_ms).unwrap();
    assert_eq!(edge.windows[0].label, "Custom 1d");
    assert_eq!(edge.windows[0].used_percent, 0.0);
    assert_eq!(edge.windows[1].label, "Custom 30d");
    assert_eq!(edge.windows[1].used_percent, 100.0);
    assert_eq!(edge.windows[2].label, "Custom custom");
    assert_eq!(edge.windows[2].used_percent, 42.0);

    assert!(matches!(
        classify_agy_cli_failure(Some(1), "", "Error: Please sign in to view account usage."),
        FetchOutcome::NotLoggedIn { .. }
    ));
    assert!(matches!(
        classify_agy_cli_failure(Some(1), "", "Session expired - please re-authenticate"),
        FetchOutcome::AuthExpired { .. }
    ));
    assert_eq!(
        classify_agy_cli_failure(Some(1), "HTTP 429 too many requests", ""),
        FetchOutcome::RateLimited {
            retry_after_secs: DEFAULT_RATE_LIMIT_COOLDOWN_SECS,
        }
    );
    match classify_agy_cli_failure(Some(2), "", "failed with Bearer sk-ant-oat01-secret123") {
        FetchOutcome::Error(msg) => {
            assert!(!msg.contains("secret123"));
            assert!(!msg.contains("sk-ant-"));
        }
        other => panic!("expected Error, got {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn agy_cli_fetcher_reads_json_handles_logged_out_and_enforces_timeout() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let bin_ok = dir.path().join("antigravity");
    fs::write(
        &bin_ok,
        r#"#!/bin/sh
if [ "$1" != "usage" ] || [ "$2" != "--json" ]; then
  echo "bad args: $*" >&2
  exit 2
fi
cat <<'EOF'
{"status":"SUCCESS","command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.25,"reset_time":"2026-12-23T01:52:02Z"}]}]}}}
EOF
"#,
    )
    .unwrap();
    fs::set_permissions(&bin_ok, fs::Permissions::from_mode(0o755)).unwrap();

    let resolved = detect_installed_provider_bins_in(&[dir.path().to_path_buf()]);
    let agy_resolved = resolved
        .into_iter()
        .find(|(spec, _)| spec.id == "agy")
        .and_then(|(_, bin)| bin);
    assert_eq!(agy_resolved.as_deref(), Some(bin_ok.as_path()));

    let now_ms = 1_800_000_000_000i64;
    let ok = fetch_agy_usage_with_timeout(&bin_ok, now_ms, std::time::Duration::from_secs(5)).await;
    match ok {
        FetchOutcome::Ok(quota) => {
            assert_eq!(quota.id, "agy");
            assert_eq!(quota.windows.len(), 1);
            assert_eq!(quota.windows[0].label, "Gemini 5h");
            assert!((quota.windows[0].used_percent - 75.0).abs() < 1e-6);
        }
        other => panic!("expected Ok, got {other:?}"),
    }

    let bin_logged_out = dir.path().join("agy-logged-out");
    fs::write(
        &bin_logged_out,
        "#!/bin/sh\necho 'Error: Please sign in to view account usage.' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&bin_logged_out, fs::Permissions::from_mode(0o755)).unwrap();
    let out = fetch_agy_usage_with_timeout(
        &bin_logged_out,
        now_ms,
        std::time::Duration::from_secs(5),
    )
    .await;
    assert!(matches!(out, FetchOutcome::NotLoggedIn { .. }));

    let bin_slow = dir.path().join("agy-slow");
    fs::write(&bin_slow, "#!/bin/sh\nsleep 5\n").unwrap();
    fs::set_permissions(&bin_slow, fs::Permissions::from_mode(0o755)).unwrap();
    let start = std::time::Instant::now();
    let timed = fetch_agy_usage_with_timeout(
        &bin_slow,
        now_ms,
        std::time::Duration::from_millis(150),
    )
    .await;
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    match timed {
        FetchOutcome::Error(msg) => assert!(msg.contains("timed out")),
        other => panic!("expected timeout Error, got {other:?}"),
    }
}

#[tokio::test]
async fn quota_service_tracks_agy_live_windows_cooldown_and_logout() {
    let service = QuotaService::default();
    let detected: Vec<_> = PROVIDER_SPECS
        .iter()
        .map(|spec| (spec, matches!(spec.id, "claude" | "agy")))
        .collect();
    let agy_calls = Arc::new(AtomicUsize::new(0));
    let t0 = 1_800_000_000_000i64;

    let snap = service
        .snapshot_with(false, t0, detected.clone(), |id, _| {
            let calls = Arc::clone(&agy_calls);
            async move {
                match id {
                    "claude" => FetchOutcome::Ok(ProviderQuota {
                        id: "claude".to_owned(),
                        name: "Claude Code".to_owned(),
                        detected: true,
                        live_supported: true,
                        status: ProviderQuotaStatus::Ok,
                        plan: Some("Pro".to_owned()),
                        windows: vec![QuotaWindow {
                            id: "five_hour".to_owned(),
                            label: "5h".to_owned(),
                            used_percent: 20.0,
                            resets_at_ms: None,
                        }],
                        credits: None,
                        stale: false,
                        message: None,
                        updated_at_ms: None,
                    }),
                    "agy" => {
                        calls.fetch_add(1, Ordering::SeqCst);
                        FetchOutcome::Ok(ProviderQuota {
                            id: "agy".to_owned(),
                            name: "Antigravity".to_owned(),
                            detected: true,
                            live_supported: true,
                            status: ProviderQuotaStatus::Ok,
                            plan: None,
                            windows: vec![QuotaWindow {
                                id: "3p-weekly".to_owned(),
                                label: "Claude/GPT 7d".to_owned(),
                                used_percent: 59.1,
                                resets_at_ms: None,
                            }],
                            credits: None,
                            stale: false,
                            message: None,
                            updated_at_ms: None,
                        })
                    }
                    other => panic!("unexpected live provider {other}"),
                }
            }
        })
        .await;

    let agy_idx = snap
        .providers
        .iter()
        .position(|p| p.id == "agy")
        .expect("agy provider present");
    let codex_idx = snap
        .providers
        .iter()
        .position(|p| p.id == "codex")
        .expect("codex provider present");
    assert_eq!(agy_idx, codex_idx + 1);
    assert!(snap.providers[agy_idx].detected);
    assert!(snap.providers[agy_idx].live_supported);
    assert_eq!(snap.providers[agy_idx].status, ProviderQuotaStatus::Ok);
    assert_eq!(snap.providers[agy_idx].windows[0].label, "Claude/GPT 7d");

    // 429 rate-limit preserves stale last_good for agy and sets 600s cooldown.
    let snap_429 = service
        .snapshot_with(
            true,
            t0 + FORCE_MIN_INTERVAL_MS + 1000,
            detected.clone(),
            |id, _| {
                let calls = Arc::clone(&agy_calls);
                async move {
                    if id == "agy" {
                        calls.fetch_add(1, Ordering::SeqCst);
                        FetchOutcome::RateLimited {
                            retry_after_secs: 600,
                        }
                    } else {
                        FetchOutcome::Error("transient".to_owned())
                    }
                }
            },
        )
        .await;
    assert_eq!(snap_429.providers[agy_idx].status, ProviderQuotaStatus::RateLimited);
    assert!(snap_429.providers[agy_idx].stale);
    assert_eq!(snap_429.providers[agy_idx].windows[0].used_percent, 59.1);
    assert_eq!(agy_calls.load(Ordering::SeqCst), 2);

    // Forced call during 600s cooldown does NOT invoke agy again.
    let snap_during_cooldown = service
        .snapshot_with(
            true,
            t0 + FORCE_MIN_INTERVAL_MS * 3,
            detected.clone(),
            |id, _| async move {
                if id == "agy" {
                    panic!("agy should be skipped during cooldown");
                }
                FetchOutcome::Error("transient".to_owned())
            },
        )
        .await;
    assert!(snap_during_cooldown.providers[agy_idx].stale);

    // After cooldown, NotLoggedIn clears cached agy windows.
    let snap_logged_out = service
        .snapshot_with(
            true,
            t0 + 610_000,
            detected,
            |id, _| async move {
                if id == "agy" {
                    FetchOutcome::NotLoggedIn {
                        message: "Not signed in - run agy to sign in".to_owned(),
                    }
                } else {
                    FetchOutcome::Error("transient".to_owned())
                }
            },
        )
        .await;
    assert_eq!(
        snap_logged_out.providers[agy_idx].status,
        ProviderQuotaStatus::NotLoggedIn
    );
    assert!(!snap_logged_out.providers[agy_idx].stale);
    assert!(snap_logged_out.providers[agy_idx].windows.is_empty());

    // Uninstalling binary flips agy to undetected.
    let undetected: Vec<_> = PROVIDER_SPECS.iter().map(|spec| (spec, false)).collect();
    let snap_uninstalled = service
        .snapshot_with(true, t0 + 620_000, undetected, |_, _| async {
            panic!("should not fetch when agy binary is absent")
        })
        .await;
    assert!(!snap_uninstalled.providers[agy_idx].detected);
    assert!(snap_uninstalled.providers[agy_idx].live_supported);
    assert!(snap_uninstalled.providers[agy_idx].windows.is_empty());
}

#[test]
fn cursor_credentials_loader_handles_raw_jwt_json_file_first_keychain_and_redaction() {
    let now_ms = 1_800_000_000_000i64;
    let valid_jwt = make_jwt(r#"{"exp":1800003600,"sub":"user_123"}"#);
    let CredentialLoadResult::Loaded(raw_creds) = parse_cursor_credentials(&valid_jwt, now_ms) else {
        panic!("expected loaded raw JWT");
    };
    assert_eq!(raw_creds.access_token(), valid_jwt);
    assert_eq!(raw_creds.expires_at_ms, Some(1_800_003_600_000));
    let dbg = format!("{raw_creds:?}");
    assert!(!dbg.contains(&valid_jwt));
    assert!(dbg.contains("<redacted>"));

    let expired_jwt = make_jwt(r#"{"exp":1799999000}"#);
    assert!(matches!(
        parse_cursor_credentials(&expired_jwt, now_ms),
        CredentialLoadResult::AuthExpired { .. }
    ));

    let json_payload = serde_json::json!({
        "auth": {
            "accessToken": valid_jwt,
            "membershipType": "pro"
        }
    })
    .to_string();
    let CredentialLoadResult::Loaded(json_creds) = parse_cursor_credentials(&json_payload, now_ms)
    else {
        panic!("expected loaded JSON creds");
    };
    assert_eq!(json_creds.plan.as_deref(), Some("Pro"));

    let CredentialLoadResult::Loaded(opaque_creds) =
        parse_cursor_credentials("cur-opaque-token-999", now_ms)
    else {
        panic!("expected loaded opaque creds");
    };
    assert_eq!(opaque_creds.expires_at_ms, None);
    assert!(matches!(
        parse_cursor_credentials("token with spaces\nbad", now_ms),
        CredentialLoadResult::Error(_)
    ));

    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("auth.json");
    fs::write(&cfg, &json_payload).unwrap();
    let keychain_called = AtomicBool::new(false);
    let file_first = load_cursor_credentials_with(
        std::slice::from_ref(&cfg),
        false,
        now_ms,
        || {
            keychain_called.store(true, Ordering::SeqCst);
            Ok(None)
        },
    );
    assert!(matches!(file_first, CredentialLoadResult::Loaded(_)));
    assert!(!keychain_called.load(Ordering::SeqCst));

    fs::remove_file(&cfg).unwrap();
    let from_kc = load_cursor_credentials_with(
        std::slice::from_ref(&cfg),
        true,
        now_ms,
        || Ok(Some(valid_jwt.clone())),
    );
    assert!(matches!(from_kc, CredentialLoadResult::Loaded(_)));

    let api_only =
        load_cursor_credentials_with(std::slice::from_ref(&cfg), true, now_ms, || Ok(None));
    assert_eq!(api_only, CredentialLoadResult::ApiKeyOnly);

    let logged_out =
        load_cursor_credentials_with(std::slice::from_ref(&cfg), false, now_ms, || Ok(None));
    assert_eq!(logged_out, CredentialLoadResult::NotLoggedIn);
}

#[tokio::test]
async fn cursor_usage_parser_and_http_fetcher_handle_200_401_429_and_redaction() {
    let now_ms = 1_800_000_000_000i64;
    let payload_with_spend = serde_json::json!({
        "billingCycleEnd": "1802000000000",
        "planUsage": {
            "totalPercentUsed": 45.25,
            "autoPercentUsed": 12.5,
            "apiPercentUsed": 8.0,
            "includedSpend": 1516,
            "limit": 2000
        },
        "spendLimitUsage": {
            "enabled": true,
            "used": 450,
            "limit": 5000
        }
    })
    .to_string();

    let parsed = parse_cursor_usage_response(&payload_with_spend, Some("Pro".to_owned()), now_ms)
        .unwrap();
    assert_eq!(parsed.id, "cursor");
    assert_eq!(parsed.name, "Cursor");
    assert!(parsed.live_supported);
    assert_eq!(parsed.plan.as_deref(), Some("Pro"));
    assert_eq!(parsed.windows.len(), 3);
    assert_eq!(parsed.windows[0].label, "Plan");
    assert_eq!(parsed.windows[0].used_percent, 45.25);
    assert_eq!(parsed.windows[0].resets_at_ms, Some(1_802_000_000_000));
    assert_eq!(parsed.windows[1].label, "Auto");
    assert_eq!(parsed.windows[1].used_percent, 12.5);
    assert_eq!(parsed.windows[2].label, "API");
    assert_eq!(parsed.windows[2].used_percent, 8.0);
    assert_eq!(parsed.credits.as_ref().and_then(|c| c.used), Some(4.5));
    assert_eq!(parsed.credits.as_ref().and_then(|c| c.limit), Some(50.0));
    assert_eq!(
        parsed.credits.as_ref().map(|c| c.unit.as_str()),
        Some("USD")
    );

    let fallback_payload = serde_json::json!({
        "planUsage": {
            "includedSpend": 500,
            "limit": 2000
        }
    })
    .to_string();
    let fallback = parse_cursor_usage_response(&fallback_payload, None, now_ms).unwrap();
    assert_eq!(fallback.windows.len(), 1);
    assert_eq!(fallback.windows[0].label, "Plan");
    assert_eq!(fallback.windows[0].used_percent, 25.0);
    assert_eq!(fallback.credits.as_ref().and_then(|c| c.used), Some(5.0));
    assert_eq!(fallback.credits.as_ref().and_then(|c| c.limit), Some(20.0));

    let secret_tok = "cur-secret-loopback-token";
    let CredentialLoadResult::Loaded(creds) = parse_cursor_credentials(secret_tok, now_ms) else {
        panic!("expected cursor creds");
    };
    let client = build_http_client().unwrap();
    let (url, captured, handle) = spawn_mock_http_server(vec![
        ("200 OK", vec![], payload_with_spend),
        ("401 Unauthorized", vec![], r#"{"error":"unauthorized"}"#.to_owned()),
        (
            "429 Too Many Requests",
            vec![("Retry-After", "90")],
            r#"{"error":"rate_limited"}"#.to_owned(),
        ),
        ("200 OK", vec![], "not-json".to_owned()),
    ]);

    match fetch_cursor_usage(&client, &url, &creds, now_ms).await {
        FetchOutcome::Ok(q) => assert_eq!(q.windows.len(), 3),
        other => panic!("expected Ok, got {other:?}"),
    }
    assert!(matches!(
        fetch_cursor_usage(&client, &url, &creds, now_ms).await,
        FetchOutcome::AuthExpired { .. }
    ));
    assert_eq!(
        fetch_cursor_usage(&client, &url, &creds, now_ms).await,
        FetchOutcome::RateLimited {
            retry_after_secs: 90,
        }
    );
    match fetch_cursor_usage(&client, &url, &creds, now_ms).await {
        FetchOutcome::Error(msg) => assert!(!msg.contains(secret_tok)),
        other => panic!("expected Error, got {other:?}"),
    }

    handle.join().unwrap();
    let requests = captured.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[0]
            .get("_request_line")
            .unwrap()
            .starts_with("POST ")
    );
    assert_eq!(
        requests[0].get("authorization").map(String::as_str),
        Some("Bearer cur-secret-loopback-token")
    );
    assert_eq!(
        requests[0].get("connect-protocol-version").map(String::as_str),
        Some("1")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_stats_parser_and_cli_fetcher_handle_7d_all_fallback_and_timeout() {
    use std::os::unix::fs::PermissionsExt;

    let now_ms = 1_800_000_000_000i64;
    assert_eq!(format_compact_tokens(850), "850");
    assert_eq!(format_compact_tokens(42_500), "42.5K");
    assert_eq!(format_compact_tokens(2_887_562), "2.9M");

    let stats_json = r#"info banner
    {
        "sessions": 8,
        "cost": 1.25,
        "tokens": {
            "input": 1584393,
            "output": 11776,
            "reasoning": 12321,
            "cache": { "read": 1279072, "write": 0 }
        }
    }"#;
    let parsed = parse_opencode_stats_json(stats_json).unwrap();
    assert_eq!(parsed.sessions, 8);
    assert_eq!(parsed.total_tokens, 2_887_562);
    assert!((parsed.cost_usd - 1.25).abs() < 1e-6);

    let week_active = OpenCodeStatsSummary {
        sessions: 2,
        total_tokens: 12_500,
        cost_usd: 0.45,
    };
    let q_active = build_opencode_quota(&week_active, None, now_ms);
    assert_eq!(q_active.id, "opencode");
    assert_eq!(q_active.plan.as_deref(), Some("Local"));
    assert_eq!(
        q_active.message.as_deref(),
        Some("7d: 12.5K tokens \u{00b7} 2 sessions \u{00b7} $0.45")
    );

    let zero_week = OpenCodeStatsSummary {
        sessions: 0,
        total_tokens: 0,
        cost_usd: 0.0,
    };
    let all_hist = OpenCodeStatsSummary {
        sessions: 8,
        total_tokens: 2_887_562,
        cost_usd: 0.0,
    };
    let q_fallback = build_opencode_quota(&zero_week, Some(&all_hist), now_ms);
    assert_eq!(
        q_fallback.message.as_deref(),
        Some("7d: 0 \u{00b7} All: 2.9M tokens (8 sessions)")
    );
    let q_empty = build_opencode_quota(&zero_week, Some(&zero_week), now_ms);
    assert_eq!(q_empty.message.as_deref(), Some("No local sessions yet"));

    let dir = tempfile::tempdir().unwrap();
    let bin_ok = dir.path().join("opencode");
    fs::write(
        &bin_ok,
        r#"#!/bin/sh
if [ "$1" = "stats" ] && [ "$2" = "--json" ] && [ "$3" = "--days" ] && [ "$4" = "7" ]; then
  echo '{"sessions":0,"cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}'
  exit 0
fi
if [ "$1" = "stats" ] && [ "$2" = "--json" ] && [ "$3" = "--all" ]; then
  echo '{"sessions":8,"cost":0,"tokens":{"input":1584393,"output":11776,"reasoning":12321,"cache":{"read":1279072,"write":0}}}'
  exit 0
fi
echo "unexpected args: $*" >&2
exit 2
"#,
    )
    .unwrap();
    fs::set_permissions(&bin_ok, fs::Permissions::from_mode(0o755)).unwrap();

    match fetch_opencode_usage_with_timeout(&bin_ok, now_ms, std::time::Duration::from_secs(5)).await
    {
        FetchOutcome::Ok(q) => {
            assert_eq!(q.id, "opencode");
            assert!(q.windows.is_empty());
            assert_eq!(
                q.message.as_deref(),
                Some("7d: 0 \u{00b7} All: 2.9M tokens (8 sessions)")
            );
        }
        other => panic!("expected Ok, got {other:?}"),
    }

    let bin_slow = dir.path().join("opencode-slow");
    fs::write(&bin_slow, "#!/bin/sh\nsleep 5\n").unwrap();
    fs::set_permissions(&bin_slow, fs::Permissions::from_mode(0o755)).unwrap();
    match fetch_opencode_usage_with_timeout(&bin_slow, now_ms, std::time::Duration::from_millis(150))
        .await
    {
        FetchOutcome::Error(msg) => assert!(msg.contains("timed out")),
        other => panic!("expected timeout Error, got {other:?}"),
    }

    let bin_err = dir.path().join("opencode-err");
    fs::write(&bin_err, "#!/bin/sh\necho 'db locked' >&2\nexit 1\n").unwrap();
    fs::set_permissions(&bin_err, fs::Permissions::from_mode(0o755)).unwrap();
    match fetch_opencode_usage_with_timeout(&bin_err, now_ms, std::time::Duration::from_secs(5)).await
    {
        FetchOutcome::Error(msg) => assert!(msg.contains("db locked")),
        other => panic!("expected Error, got {other:?}"),
    }
}

#[tokio::test]
async fn quota_service_tracks_cursor_and_opencode_live_cooldown_and_logout() {
    let live_ids: Vec<&str> = PROVIDER_SPECS
        .iter()
        .filter(|spec| spec.live_supported)
        .map(|spec| spec.id)
        .collect();
    assert_eq!(live_ids, vec!["claude", "codex", "agy", "cursor", "opencode"]);

    let service = QuotaService::default();
    let detected: Vec<_> = PROVIDER_SPECS
        .iter()
        .map(|spec| (spec, matches!(spec.id, "cursor" | "opencode")))
        .collect();
    let t0 = 1_800_000_000_000i64;

    let snap = service
        .snapshot_with(false, t0, detected.clone(), |id, _| async move {
            match id {
                "cursor" => FetchOutcome::Ok(ProviderQuota {
                    id: "cursor".to_owned(),
                    name: "Cursor".to_owned(),
                    detected: true,
                    live_supported: true,
                    status: ProviderQuotaStatus::Ok,
                    plan: Some("Pro".to_owned()),
                    windows: vec![QuotaWindow {
                        id: "plan".to_owned(),
                        label: "Plan".to_owned(),
                        used_percent: 31.0,
                        resets_at_ms: None,
                    }],
                    credits: None,
                    stale: false,
                    message: None,
                    updated_at_ms: None,
                }),
                "opencode" => FetchOutcome::Ok(ProviderQuota {
                    id: "opencode".to_owned(),
                    name: "OpenCode".to_owned(),
                    detected: true,
                    live_supported: true,
                    status: ProviderQuotaStatus::Ok,
                    plan: Some("Local".to_owned()),
                    windows: Vec::new(),
                    credits: None,
                    stale: false,
                    message: Some("7d: 10.0K tokens \u{00b7} 1 session".to_owned()),
                    updated_at_ms: None,
                }),
                other => panic!("unexpected live provider {other}"),
            }
        })
        .await;

    let cursor_idx = snap.providers.iter().position(|p| p.id == "cursor").unwrap();
    let opencode_idx = snap.providers.iter().position(|p| p.id == "opencode").unwrap();
    assert_eq!(snap.providers[cursor_idx].windows[0].used_percent, 31.0);
    assert_eq!(
        snap.providers[opencode_idx].message.as_deref(),
        Some("7d: 10.0K tokens \u{00b7} 1 session")
    );

    let snap_429 = service
        .snapshot_with(
            true,
            t0 + FORCE_MIN_INTERVAL_MS + 1000,
            detected.clone(),
            |id, _| async move {
                if id == "cursor" {
                    FetchOutcome::RateLimited {
                        retry_after_secs: 600,
                    }
                } else {
                    FetchOutcome::Error("transient".to_owned())
                }
            },
        )
        .await;
    assert_eq!(
        snap_429.providers[cursor_idx].status,
        ProviderQuotaStatus::RateLimited
    );
    assert!(snap_429.providers[cursor_idx].stale);
    assert_eq!(snap_429.providers[cursor_idx].windows[0].used_percent, 31.0);

    let snap_logged_out = service
        .snapshot_with(true, t0 + 610_000, detected, |id, _| async move {
            if id == "cursor" {
                FetchOutcome::NotLoggedIn {
                    message: "Not signed in".to_owned(),
                }
            } else {
                FetchOutcome::Error("transient".to_owned())
            }
        })
        .await;
    assert_eq!(
        snap_logged_out.providers[cursor_idx].status,
        ProviderQuotaStatus::NotLoggedIn
    );
    assert!(!snap_logged_out.providers[cursor_idx].stale);
    assert!(snap_logged_out.providers[cursor_idx].windows.is_empty());
}
