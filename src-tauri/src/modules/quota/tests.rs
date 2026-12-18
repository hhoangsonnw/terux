use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;

use super::credentials::{
    CredentialLoadResult, claude_plan_label, extract_codex_jwt_claims, extract_jwt_exp_ms,
    format_plan_label, load_claude_credentials_with, load_codex_credentials_from,
    parse_claude_credentials_json, parse_codex_auth_json, redact_secrets,
};
use super::{
    PROVIDER_SPECS, build_search_dirs, detect_installed_providers_in, find_binary_in_dirs,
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
