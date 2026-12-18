//! Browser credential auto-detection, selective import, Keychain storage, and autofill.

pub mod crypto;
pub mod detect;
pub mod sqlite;
pub mod store;
pub mod wk_cookies;

use serde::Serialize;
use tauri::{Manager, State, Webview};
use terax_state::workspace::TabId;
use tokio::sync::Mutex;

pub use detect::DetectedCredentialSource;
pub use store::SavedBrowserLogin;

/// Serializes writes to `browser-credentials.json` so concurrent imports never race.
#[derive(Default)]
pub struct BrowserCredentialsState {
    lock: Mutex<()>,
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
    login_id: String,
) -> Result<bool, String> {
    super::require_main(&webview)?;
    let app = webview.app_handle().clone();
    let child = super::child_webview(&app, tab_id)?;
    let current_url = child
        .url()
        .map_err(|err| format!("failed to inspect active page URL: {err}"))?;
    let current_origin = store::origin_of_url(current_url.as_str())
        .ok_or_else(|| "autofill is only available on HTTP/HTTPS pages".to_string())?;

    let (record, password) = store::get_login_secret(&app, &state.lock, &login_id).await?;
    if record.origin != current_origin {
        return Err(format!(
            "saved login belongs to {}, current page is {}",
            record.origin, current_origin
        ));
    }
    let script = autofill_script(&record.username, &password)?;
    child
        .eval(&script)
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

#[cfg(test)]
mod tests {
    use super::autofill_script;

    #[test]
    fn autofill_script_safely_escapes_quotes_and_newlines() {
        let script = autofill_script("alice\"@test.dev", "pa\\ss'\n</script>").expect("script");
        assert!(script.contains(r#""alice\"@test.dev""#));
        assert!(script.contains(r#""pa\\ss'\n</script>""#));
        assert!(script.contains("HTMLInputElement.prototype"));
    }
}
