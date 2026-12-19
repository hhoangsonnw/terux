//! Browser credential auto-detection, selective import, Keychain storage, and autofill.

pub mod crypto;
pub mod detect;
pub mod sqlite;
pub mod store;
pub mod wk_cookies;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, Webview};
use terax_state::workspace::TabId;
use tokio::sync::Mutex;

pub use detect::DetectedCredentialSource;
pub use store::SavedBrowserLogin;

const PENDING_LOGIN_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
struct PendingBrowserLogin {
    origin: String,
    action_url: String,
    username: String,
    password: String,
    created_at: Instant,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSaveLoginPromptEvent {
    pub tab_id: TabId,
    pub sub_tab_id: super::SubTabId,
    pub origin: String,
    pub username: String,
}

/// Serializes writes to `browser-credentials.json` so concurrent imports never race,
/// and holds short-lived submitted logins in memory until the user confirms saving.
#[derive(Default)]
pub struct BrowserCredentialsState {
    lock: Mutex<()>,
    pending: std::sync::Mutex<HashMap<super::SubTabKey, PendingBrowserLogin>>,
}

impl BrowserCredentialsState {
    fn store_pending_at(
        &self,
        key: super::SubTabKey,
        raw_origin: &str,
        action_url: &str,
        username: &str,
        password: &str,
        now: Instant,
    ) -> Option<BrowserSaveLoginPromptEvent> {
        if password.is_empty() {
            return None;
        }
        let origin = store::origin_of_url(raw_origin).or_else(|| store::origin_of_url(action_url))?;
        let trimmed_user = username.trim().to_owned();
        let resolved_action = if action_url.trim().is_empty() {
            origin.clone()
        } else {
            action_url.trim().to_owned()
        };

        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, entry| now.saturating_duration_since(entry.created_at) < PENDING_LOGIN_TTL);
        guard.insert(
            key,
            PendingBrowserLogin {
                origin: origin.clone(),
                action_url: resolved_action,
                username: trimmed_user.clone(),
                password: password.to_owned(),
                created_at: now,
            },
        );
        Some(BrowserSaveLoginPromptEvent {
            tab_id: key.0,
            sub_tab_id: key.1,
            origin,
            username: trimmed_user,
        })
    }

    fn take_pending_at(
        &self,
        key: super::SubTabKey,
        now: Instant,
    ) -> Option<PendingBrowserLogin> {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.remove(&key)?;
        (now.saturating_duration_since(entry.created_at) < PENDING_LOGIN_TTL).then_some(entry)
    }

    pub fn clear_pending_for_subtab(&self, key: super::SubTabKey) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }
}

/// Record a browser form submission in RAM only and ask the main UI whether to save it.
pub fn record_pending_login(
    app: &AppHandle,
    key: super::SubTabKey,
    origin: String,
    action_url: String,
    username: String,
    password: String,
) {
    let Some(state) = app.try_state::<BrowserCredentialsState>() else {
        return;
    };
    let Some(prompt) = state.store_pending_at(
        key,
        &origin,
        &action_url,
        &username,
        &password,
        Instant::now(),
    ) else {
        return;
    };
    let _ = app.emit_to(
        "main",
        crate::modules::browser::platform::BROWSER_SAVE_LOGIN_EVENT,
        prompt,
    );
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportCredentialsResult {
    pub imported_logins: u32,
    pub imported_cookies: u32,
    pub skipped: u32,
}

/// Build an inline JS snippet that safely fills username and password inputs in
/// standard, React, Solid, and Vue login forms without auto-submitting.
pub fn autofill_script(username: &str, password: &str) -> Result<String, String> {
    let user_json = serde_json::to_string(username)
        .map_err(|err| format!("failed to serialize username: {err}"))?;
    let pass_json = serde_json::to_string(password)
        .map_err(|err| format!("failed to serialize password: {err}"))?;
    Ok(format!(
        r#"(function(u, p) {{
  var setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value");
  var setVal = function(el, val) {{
    if (!el || typeof val !== "string") return;
    if (setter && setter.set) {{
      setter.set.call(el, val);
    }} else {{
      el.value = val;
    }}
    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
    el.dispatchEvent(new Event("change", {{ bubbles: true }}));
  }};
  var isVisible = function(el) {{
    if (!el || el.disabled || el.readOnly) return false;
    var r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }};
  var pwFields = Array.prototype.slice.call(document.querySelectorAll('input[type="password"]'));
  var visiblePw = pwFields.filter(isVisible);
  var targetsPw = visiblePw.length ? visiblePw : pwFields;
  if (p) {{
    for (var i = 0; i < targetsPw.length; i++) {{
      setVal(targetsPw[i], p);
    }}
  }}
  if (u) {{
    var userSelectors = [
      'input[autocomplete="username"]',
      'input[type="email"]',
      'input[name*="user" i]',
      'input[name*="email" i]',
      'input[name*="login" i]',
      'input[id*="user" i]',
      'input[id*="email" i]'
    ];
    var userField = null;
    for (var s = 0; s < userSelectors.length; s++) {{
      var cand = Array.prototype.slice.call(document.querySelectorAll(userSelectors[s])).find(isVisible);
      if (cand) {{ userField = cand; break; }}
    }}
    if (!userField) {{
      var form = (targetsPw[0] && targetsPw[0].form) || document;
      userField = Array.prototype.slice.call(form.querySelectorAll('input[type="text"], input:not([type])')).find(isVisible) || null;
    }}
    if (userField) {{
      setVal(userField, u);
    }}
  }}
}})({user_json}, {pass_json});"#
    ))
}

#[tauri::command]
#[specta::specta]
pub async fn browser_detect_credential_sources(
    webview: Webview,
) -> Result<Vec<DetectedCredentialSource>, String> {
    super::require_main(&webview)?;
    tokio::task::spawn_blocking(detect::detect_sources)
        .await
        .map_err(|err| format!("credential discovery task failed: {err}"))
}

#[tauri::command]
#[specta::specta]
pub async fn browser_import_logins(
    webview: Webview,
    state: State<'_, BrowserCredentialsState>,
    source_id: String,
    login_ids: Vec<i64>,
) -> Result<ImportCredentialsResult, String> {
    super::require_main(&webview)?;
    if login_ids.is_empty() {
        return Ok(ImportCredentialsResult {
            imported_logins: 0,
            imported_cookies: 0,
            skipped: 0,
        });
    }
    let requested = login_ids.len();
    let app = webview.app_handle().clone();
    let extracted = tokio::task::spawn_blocking(move || detect::extract_logins(&source_id, &login_ids))
        .await
        .map_err(|err| format!("login extraction task failed: {err}"))??;
    let extracted_len = extracted.len();
    let saved = store::upsert_logins(&app, &state.lock, extracted).await?;
    Ok(ImportCredentialsResult {
        imported_logins: saved as u32,
        imported_cookies: 0,
        skipped: requested.saturating_sub(extracted_len) as u32,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn browser_import_cookies(
    webview: Webview,
    source_id: String,
    domains: Vec<String>,
) -> Result<ImportCredentialsResult, String> {
    super::require_main(&webview)?;
    if domains.is_empty() {
        return Ok(ImportCredentialsResult {
            imported_logins: 0,
            imported_cookies: 0,
            skipped: 0,
        });
    }
    let app = webview.app_handle().clone();
    let extracted = tokio::task::spawn_blocking(move || detect::extract_cookies(&source_id, &domains))
        .await
        .map_err(|err| format!("cookie extraction task failed: {err}"))??;
    let extracted_len = extracted.len();
    let injected = wk_cookies::inject_cookies(&app, extracted).await?;
    Ok(ImportCredentialsResult {
        imported_logins: 0,
        imported_cookies: injected as u32,
        skipped: extracted_len.saturating_sub(injected) as u32,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn browser_import_csv(
    webview: Webview,
    state: State<'_, BrowserCredentialsState>,
    csv_text: String,
    source_label: Option<String>,
) -> Result<ImportCredentialsResult, String> {
    super::require_main(&webview)?;
    const MAX_CSV_BYTES: usize = 8 * 1024 * 1024;
    if csv_text.len() > MAX_CSV_BYTES {
        return Err("CSV file exceeds 8 MB limit".into());
    }
    let rows = store::parse_passwords_csv(&csv_text)?;
    let parsed_len = rows.len();
    let source_browser = source_label
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "CSV Import".to_string());
    let new_items = rows
        .into_iter()
        .map(|row| store::NewSavedLogin {
            origin: row.origin,
            action_url: row.action_url,
            username: row.username,
            password: row.password,
            source_browser: source_browser.clone(),
        })
        .collect();
    let saved = store::upsert_logins(webview.app_handle(), &state.lock, new_items).await?;
    Ok(ImportCredentialsResult {
        imported_logins: saved as u32,
        imported_cookies: 0,
        skipped: parsed_len.saturating_sub(saved) as u32,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn browser_saved_logins(
    webview: Webview,
    state: State<'_, BrowserCredentialsState>,
) -> Result<Vec<SavedBrowserLogin>, String> {
    super::require_main(&webview)?;
    store::list_logins(webview.app_handle(), &state.lock).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_fill_login(
    webview: Webview,
    state: State<'_, BrowserCredentialsState>,
    tab_id: TabId,
    sub_tab_id: super::SubTabId,
    login_id: String,
) -> Result<bool, String> {
    super::require_main(&webview)?;
    let app = webview.app_handle().clone();
    let key = (tab_id, sub_tab_id);
    let current_url = super::platform::current_url(&app, key)
        .await
        .map_err(|err| format!("failed to inspect active page URL: {err}"))?;
    let current_origin = store::origin_of_url(&current_url)
        .ok_or_else(|| "autofill is only available on HTTP/HTTPS pages".to_string())?;

    let (record, password) = store::get_login_secret(&app, &state.lock, &login_id).await?;
    if record.origin != current_origin {
        return Err(format!(
            "saved login belongs to {}, current page is {}",
            record.origin, current_origin
        ));
    }
    let script = autofill_script(&record.username, &password)?;
    super::platform::eval_js(&app, key, &script)
        .await
        .map_err(|err| format!("failed to autofill login form: {err}"))?;
    Ok(true)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_delete_login(
    webview: Webview,
    state: State<'_, BrowserCredentialsState>,
    login_id: String,
) -> Result<(), String> {
    super::require_main(&webview)?;
    store::delete_login(webview.app_handle(), &state.lock, &login_id).await
}

#[tauri::command]
#[specta::specta]
pub async fn browser_confirm_save_login(
    webview: Webview,
    state: State<'_, BrowserCredentialsState>,
    tab_id: TabId,
    sub_tab_id: super::SubTabId,
) -> Result<bool, String> {
    super::require_main(&webview)?;
    let Some(pending) = state.take_pending_at((tab_id, sub_tab_id), Instant::now()) else {
        return Ok(false);
    };
    let item = store::NewSavedLogin {
        origin: pending.origin,
        action_url: pending.action_url,
        username: pending.username,
        password: pending.password,
        source_browser: "Tetra Browser".to_string(),
    };
    let saved = store::upsert_logins(webview.app_handle(), &state.lock, vec![item]).await?;
    Ok(saved > 0)
}

#[tauri::command]
#[specta::specta]
pub async fn browser_dismiss_save_login(
    webview: Webview,
    state: State<'_, BrowserCredentialsState>,
    tab_id: TabId,
    sub_tab_id: super::SubTabId,
) -> Result<(), String> {
    super::require_main(&webview)?;
    state.clear_pending_for_subtab((tab_id, sub_tab_id));
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn browser_clear_site_data(
    webview: Webview,
    url: Option<String>,
    clear_all: bool,
) -> Result<u32, String> {
    super::require_main(&webview)?;
    wk_cookies::clear_site_data(webview.app_handle(), url.as_deref(), clear_all).await
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{BrowserCredentialsState, PENDING_LOGIN_TTL, autofill_script};

    #[test]
    fn autofill_script_safely_escapes_quotes_and_newlines() {
        let script = autofill_script("alice\"@test.dev", "pa\\ss'\n</script>").expect("script");
        assert!(script.contains(r#""alice\"@test.dev""#));
        assert!(script.contains(r#""pa\\ss'\n</script>""#));
        assert!(script.contains("HTMLInputElement.prototype"));
    }

    #[test]
    fn pending_login_store_normalizes_origin_and_expires_after_ttl() {
        let state = BrowserCredentialsState::default();
        let t0 = Instant::now();

        assert!(
            state
                .store_pending_at((7, 1), "https://app.example.com/login", "", "alice", "", t0)
                .is_none()
        );
        assert!(
            state
                .store_pending_at((7, 1), "javascript:alert(1)", "", "alice", "secret", t0)
                .is_none()
        );

        let prompt = state
            .store_pending_at(
                (7, 1),
                "https://app.example.com/login?next=/",
                "https://app.example.com/session",
                "  alice@example.com  ",
                "s3cr3t",
                t0,
            )
            .expect("prompt");
        assert_eq!(prompt.tab_id, 7);
        assert_eq!(prompt.sub_tab_id, 1);
        assert_eq!(prompt.origin, "https://app.example.com");
        assert_eq!(prompt.username, "alice@example.com");

        let expired_t = t0 + PENDING_LOGIN_TTL + Duration::from_secs(1);
        assert!(state.take_pending_at((7, 1), expired_t).is_none());

        state.store_pending_at((9, 2), "https://git.test/", "", "bob", "pw", t0);
        let taken = state
            .take_pending_at((9, 2), t0 + Duration::from_secs(5))
            .expect("fresh pending");
        assert_eq!(taken.origin, "https://git.test");
        assert_eq!(taken.password, "pw");
        assert!(state.take_pending_at((9, 2), t0 + Duration::from_secs(6)).is_none());
    }
}
