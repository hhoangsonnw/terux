//! Encrypted saved-login metadata store (mode-0600 JSON + OS Keychain secrets)
//! and RFC 4180 password CSV importer.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager, Runtime, Url};
use tokio::sync::Mutex;

use crate::modules::secrets;

pub const BROWSER_LOGINS_SERVICE: &str = "terux-browser-logins";

/// Metadata for a login saved in Terux's browser store. Passwords live solely in
/// the OS keychain (via `crate::modules::secrets`) under `id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SavedBrowserLogin {
    pub id: String,
    pub origin: String,
    pub action_url: String,
    pub username: String,
    pub source_browser: String,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSavedLogin {
    pub origin: String,
    pub action_url: String,
    pub username: String,
    pub password: String,
    pub source_browser: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvLoginRow {
    pub origin: String,
    pub action_url: String,
    pub username: String,
    pub password: String,
}

#[derive(Default, Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    logins: Vec<SavedBrowserLogin>,
}

/// Normalize any HTTP/HTTPS URL (or bare domain like `github.com`) into its
/// lowercase `scheme://host[:port]` origin string.
pub fn origin_of_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok().or_else(|| {
        if !trimmed.contains("://") {
            Url::parse(&format!("https://{trimmed}")).ok()
        } else {
            None
        }
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

pub fn login_id(origin: &str, username: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(origin.as_bytes());
    hasher.update([0]);
    hasher.update(username.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Parse password exports from Chrome, Safari, 1Password, or Bitwarden CSV files.
pub fn parse_passwords_csv(csv_text: &str) -> Result<Vec<CsvLoginRow>, String> {
    let text = csv_text.strip_prefix('\u{feff}').unwrap_or(csv_text);
    let rows = parse_rfc4180_rows(text)?;
    let Some(header) = rows.first() else {
        return Err("CSV file is empty".into());
    };

    let url_col = find_header(header, &["url", "origin", "login_uri", "website", "host"]);
    let user_col = find_header(
        header,
        &["username", "login_username", "user", "email", "account"],
    );
    let pass_col = find_header(header, &["password", "login_password", "pass"]);

    let (Some(url_idx), Some(user_idx), Some(pass_idx)) = (url_col, user_col, pass_col) else {
        return Err(
            "CSV header must include url/website, username, and password columns".into(),
        );
    };

    let mut out = Vec::new();
    for record in rows.iter().skip(1) {
        if record.iter().all(|cell| cell.trim().is_empty()) {
            continue;
        }
        let raw_url = record.get(url_idx).map(String::as_str).unwrap_or("").trim();
        let username = record
            .get(user_idx)
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let password = record
            .get(pass_idx)
            .map(String::as_str)
            .unwrap_or("")
            .to_string();

        if password.is_empty() {
            continue;
        }
        let Some(origin) = origin_of_url(raw_url) else {
            continue;
        };
        let action_url = if raw_url.contains("://") {
            raw_url.to_string()
        } else {
            origin.clone()
        };
        out.push(CsvLoginRow {
            origin,
            action_url,
            username,
            password,
        });
    }
    Ok(out)
}

fn find_header(header: &[String], candidates: &[&str]) -> Option<usize> {
    for candidate in candidates {
        if let Some(idx) = header
            .iter()
            .position(|col| col.trim().eq_ignore_ascii_case(candidate))
        {
            return Some(idx);
        }
    }
    None
}

fn parse_rfc4180_rows(input: &str) -> Result<Vec<Vec<String>>, String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => {
                    if matches!(chars.peek(), Some('"')) {
                        chars.next();
                        field.push('"');
                    } else {
                        in_quotes = false;
                    }
                }
                other => field.push(other),
            }
        } else {
            match ch {
                '"' if field.is_empty() => {
                    in_quotes = true;
                }
                ',' => {
                    current_row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if matches!(chars.peek(), Some('\n')) {
                        chars.next();
                    }
                    current_row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut current_row));
                }
                '\n' => {
                    current_row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut current_row));
                }
                other => field.push(other),
            }
        }
    }

    if in_quotes {
        return Err("malformed CSV: unclosed quoted field".into());
    }
    if !field.is_empty() || !current_row.is_empty() {
        current_row.push(field);
        rows.push(current_row);
    }

    Ok(rows)
}

pub fn store_path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|err| format!("failed to locate app_data_dir: {err}"))?;
    Ok(dir.join("browser-credentials.json"))
}

pub fn load_logins_at(path: &Path) -> Result<Vec<SavedBrowserLogin>, String> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            if raw.trim().is_empty() {
                return Ok(Vec::new());
            }
            let parsed: StoreFile = serde_json::from_str(&raw)
                .map_err(|err| format!("corrupt browser credentials index: {err}"))?;
            Ok(parsed.logins)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(format!(
            "failed to read {}: {err}",
            path.display()
        )),
    }
}

pub fn save_logins_at(path: &Path, logins: &[SavedBrowserLogin]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let payload = serde_json::to_vec_pretty(&StoreFile {
        version: 1,
        logins: logins.to_vec(),
    })
    .map_err(|err| format!("failed to serialize browser credentials index: {err}"))?;

    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("browser-credentials"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|err| format!("failed to create temp credentials file: {err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| format!("failed to lock permissions on temp credentials file: {err}"))?;
    }
    file.write_all(&payload)
        .and_then(|()| file.sync_all())
        .map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            format!("failed to write browser credentials index: {err}")
        })?;
    drop(file);

    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to finalize browser credentials index: {err}")
    })
}

pub async fn list_logins<R: Runtime>(
    app: &AppHandle<R>,
    lock: &Mutex<()>,
) -> Result<Vec<SavedBrowserLogin>, String> {
    let _guard = lock.lock().await;
    let path = store_path(app)?;
    load_logins_at(&path)
}

pub async fn upsert_logins<R: Runtime>(
    app: &AppHandle<R>,
    lock: &Mutex<()>,
    items: Vec<NewSavedLogin>,
) -> Result<usize, String> {
    if items.is_empty() {
        return Ok(0);
    }
    let _guard = lock.lock().await;
    let path = store_path(app)?;
    let mut existing = load_logins_at(&path)?;
    let now = now_unix_secs();
    let mut count = 0usize;

    for item in items {
        if item.password.is_empty() {
            continue;
        }
        let Some(origin) = origin_of_url(&item.origin).or_else(|| origin_of_url(&item.action_url))
        else {
            continue;
        };
        let id = login_id(&origin, &item.username);
        secrets::secrets_set(
            app.clone(),
            BROWSER_LOGINS_SERVICE.to_string(),
            id.clone(),
            item.password,
        )
        .await?;

        let entry = SavedBrowserLogin {
            id: id.clone(),
            origin,
            action_url: item.action_url,
            username: item.username,
            source_browser: item.source_browser,
            updated_at: now,
        };
        if let Some(pos) = existing.iter().position(|item| item.id == id) {
            existing[pos] = entry;
        } else {
            existing.push(entry);
        }
        count += 1;
    }

    existing.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.origin.cmp(&b.origin))
            .then_with(|| a.username.cmp(&b.username))
    });
    save_logins_at(&path, &existing)?;
    Ok(count)
}

pub async fn get_login_secret<R: Runtime>(
    app: &AppHandle<R>,
    lock: &Mutex<()>,
    id: &str,
) -> Result<(SavedBrowserLogin, String), String> {
    let record = {
        let _guard = lock.lock().await;
        let path = store_path(app)?;
        load_logins_at(&path)?
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| "saved login not found".to_string())?
    };

    let password = secrets::secrets_get(
        app.clone(),
        BROWSER_LOGINS_SERVICE.to_string(),
        record.id.clone(),
    )
    .await?
    .ok_or_else(|| "saved login secret is missing from keychain".to_string())?;

    Ok((record, password))
}

pub async fn delete_login<R: Runtime>(
    app: &AppHandle<R>,
    lock: &Mutex<()>,
    id: &str,
) -> Result<(), String> {
    let _guard = lock.lock().await;
    let path = store_path(app)?;
    let mut existing = load_logins_at(&path)?;
    existing.retain(|item| item.id != id);
    save_logins_at(&path, &existing)?;
    secrets::secrets_delete(app.clone(), BROWSER_LOGINS_SERVICE.to_string(), id.to_string()).await
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::{
        SavedBrowserLogin, load_logins_at, login_id, origin_of_url, parse_passwords_csv,
        save_logins_at,
    };

    #[test]
    fn normalizes_http_and_bare_domains_and_rejects_file_or_js_schemes() {
        assert_eq!(
            origin_of_url("https://GitHub.com:443/login?next=%2F"),
            Some("https://github.com".to_string())
        );
        assert_eq!(
            origin_of_url("http://localhost:3000/auth"),
            Some("http://localhost:3000".to_string())
        );
        assert_eq!(
            origin_of_url("app.linear.app"),
            Some("https://app.linear.app".to_string())
        );
        assert_eq!(origin_of_url("javascript:alert(1)"), None);
        assert_eq!(origin_of_url("file:///tmp/index.html"), None);
    }

    #[test]
    fn parses_chrome_safari_and_quoted_csv_exports() {
        let csv = "\u{feff}Title,URL,Username,Password,Notes\r\n\
GitHub,https://github.com/session,alice,\"s3cr\"\"et,pass\",note\r\n\
Safari Bare,linear.app,bob@example.com,\"line1\nline2\",ok\r\n\
EmptyPass,https://empty.test,nobody,,skip\r\n";

        let rows = parse_passwords_csv(csv).expect("parse csv");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].origin, "https://github.com");
        assert_eq!(rows[0].username, "alice");
        assert_eq!(rows[0].password, "s3cr\"et,pass");
        assert_eq!(rows[1].origin, "https://linear.app");
        assert_eq!(rows[1].action_url, "https://linear.app");
        assert_eq!(rows[1].password, "line1\nline2");
    }

    #[test]
    fn rejects_csv_without_expected_columns() {
        let err = parse_passwords_csv("foo,bar\n1,2\n").expect_err("should fail");
        assert!(err.contains("CSV header"));
    }

    #[test]
    fn saves_and_loads_metadata_roundtrip_without_passwords() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("browser-credentials.json");
        let entries = vec![SavedBrowserLogin {
            id: login_id("https://github.com", "alice"),
            origin: "https://github.com".into(),
            action_url: "https://github.com/login".into(),
            username: "alice".into(),
            source_browser: "Chrome".into(),
            updated_at: 1_700_000_000,
        }];
        save_logins_at(&path, &entries).expect("save");
        let loaded = load_logins_at(&path).expect("load");
        assert_eq!(loaded, entries);
    }
}
