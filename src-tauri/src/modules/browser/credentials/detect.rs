//! Auto-detect installed macOS browser profiles, list metadata-only logins and
//! signed-in cookie domains without triggering Keychain prompts, and selectively
//! extract + decrypt only the items chosen by the user.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::crypto::{
    decrypt_chromium_v10, derive_chromium_key, read_browser_keychain_password,
};
use super::sqlite::{ReadOnlyDb, copy_db_to_temp};
use super::store::{NewSavedLogin, origin_of_url};
use super::wk_cookies::{ImportedCookie, cookie_host_matches_roots, is_google_sso_host};

/// Seconds between Windows/Chromium FILETIME epoch (1601-01-01) and Unix epoch (1970-01-01).
const CHROME_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectedLoginCandidate {
    pub id: i64,
    pub origin: String,
    pub action_url: String,
    pub username: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectedCookieDomain {
    pub host: String,
    pub cookie_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectedCredentialSource {
    pub source_id: String,
    pub browser_name: String,
    pub profile_name: String,
    pub family: String,
    pub logins: Vec<DetectedLoginCandidate>,
    pub cookie_domains: Vec<DetectedCookieDomain>,
}

#[derive(Clone, Copy)]
struct ChromiumBrowserDef {
    id: &'static str,
    name: &'static str,
    rel_dir: &'static str,
    has_user_data_subdir: bool,
    keychain_service: &'static str,
    keychain_account: &'static str,
}

#[derive(Clone, Copy)]
struct FirefoxBrowserDef {
    id: &'static str,
    name: &'static str,
    profiles_rel_dir: &'static str,
}

const CHROMIUM_BROWSERS: &[ChromiumBrowserDef] = &[
    ChromiumBrowserDef {
        id: "chrome",
        name: "Google Chrome",
        rel_dir: "Google/Chrome",
        has_user_data_subdir: false,
        keychain_service: "Chrome Safe Storage",
        keychain_account: "Chrome",
    },
    ChromiumBrowserDef {
        id: "chrome-canary",
        name: "Chrome Canary",
        rel_dir: "Google/Chrome Canary",
        has_user_data_subdir: false,
        keychain_service: "Chrome Canary Safe Storage",
        keychain_account: "Chrome Canary",
    },
    ChromiumBrowserDef {
        id: "arc",
        name: "Arc",
        rel_dir: "Arc",
        has_user_data_subdir: true,
        keychain_service: "Arc Safe Storage",
        keychain_account: "Arc",
    },
    ChromiumBrowserDef {
        id: "brave",
        name: "Brave",
        rel_dir: "BraveSoftware/Brave-Browser",
        has_user_data_subdir: false,
        keychain_service: "Brave Safe Storage",
        keychain_account: "Brave",
    },
    ChromiumBrowserDef {
        id: "edge",
        name: "Microsoft Edge",
        rel_dir: "Microsoft Edge",
        has_user_data_subdir: false,
        keychain_service: "Microsoft Edge Safe Storage",
        keychain_account: "Microsoft Edge",
    },
    ChromiumBrowserDef {
        id: "dia",
        name: "Dia",
        rel_dir: "Dia",
        has_user_data_subdir: true,
        keychain_service: "Dia Safe Storage",
        keychain_account: "Dia",
    },
    ChromiumBrowserDef {
        id: "vivaldi",
        name: "Vivaldi",
        rel_dir: "Vivaldi",
        has_user_data_subdir: false,
        keychain_service: "Vivaldi Safe Storage",
        keychain_account: "Vivaldi",
    },
    ChromiumBrowserDef {
        id: "chromium",
        name: "Chromium",
        rel_dir: "Chromium",
        has_user_data_subdir: false,
        keychain_service: "Chromium Safe Storage",
        keychain_account: "Chromium",
    },
    ChromiumBrowserDef {
        id: "opera",
        name: "Opera",
        rel_dir: "com.operasoftware.Opera",
        has_user_data_subdir: false,
        keychain_service: "Opera Safe Storage",
        keychain_account: "Opera",
    },
];

const FIREFOX_BROWSERS: &[FirefoxBrowserDef] = &[
    FirefoxBrowserDef {
        id: "firefox",
        name: "Firefox",
        profiles_rel_dir: "Firefox/Profiles",
    },
    FirefoxBrowserDef {
        id: "zen",
        name: "Zen Browser",
        profiles_rel_dir: "zen/Profiles",
    },
];

#[derive(Clone, Copy)]
enum ResolvedFamily {
    Chromium(ChromiumBrowserDef),
    Firefox(FirefoxBrowserDef),
}

struct ResolvedSource {
    family: ResolvedFamily,
    profile_dir: PathBuf,
}

fn app_support_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        dirs::data_dir()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_chrome_micros() -> i64 {
    now_unix_secs()
        .saturating_add(CHROME_EPOCH_OFFSET_SECS)
        .saturating_mul(1_000_000)
}

pub fn chrome_micros_to_unix(expires_utc: i64) -> Option<i64> {
    if expires_utc <= 0 {
        return None;
    }
    let unix = (expires_utc / 1_000_000) - CHROME_EPOCH_OFFSET_SECS;
    if unix > 0 { Some(unix) } else { None }
}

pub fn normalize_cookie_domain(raw_host: &str) -> String {
    raw_host.trim().trim_start_matches('.').to_ascii_lowercase()
}

fn parse_chromium_local_state_names(root: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let Ok(raw) = fs::read_to_string(root.join("Local State")) else {
        return names;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return names;
    };
    let Some(cache) = json
        .get("profile")
        .and_then(|p| p.get("info_cache"))
        .and_then(|c| c.as_object())
    else {
        return names;
    };
    for (dir_name, meta) in cache {
        if let Some(name) = meta.get("name").and_then(|n| n.as_str()) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                names.insert(dir_name.clone(), trimmed.to_string());
            }
        }
    }
    names
}

fn chromium_profile_root(base_support: &Path, def: ChromiumBrowserDef) -> PathBuf {
    let base = base_support.join(def.rel_dir);
    if def.has_user_data_subdir {
        base.join("User Data")
    } else {
        base
    }
}

fn is_safe_single_component(name: &str) -> bool {
    !name.is_empty()
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

fn resolve_source_id(source_id: &str) -> Result<ResolvedSource, String> {
    let base_support = app_support_dir()
        .ok_or_else(|| "browser auto-detection is only supported on macOS".to_string())?;
    let (browser_id, dir_name) = source_id
        .split_once("::")
        .ok_or_else(|| "invalid browser credential source identifier".to_string())?;
    if !is_safe_single_component(dir_name) {
        return Err("invalid browser profile directory name".into());
    }

    if let Some(def) = CHROMIUM_BROWSERS.iter().copied().find(|b| b.id == browser_id) {
        let root = chromium_profile_root(&base_support, def);
        let profile_dir = if dir_name == "." {
            root
        } else {
            root.join(dir_name)
        };
        if !profile_dir.is_dir() {
            return Err(format!("profile directory missing for {}", def.name));
        }
        return Ok(ResolvedSource {
            family: ResolvedFamily::Chromium(def),
            profile_dir,
        });
    }

    if let Some(def) = FIREFOX_BROWSERS.iter().copied().find(|b| b.id == browser_id) {
        let profile_dir = base_support.join(def.profiles_rel_dir).join(dir_name);
        if !profile_dir.is_dir() {
            return Err(format!("profile directory missing for {}", def.name));
        }
        return Ok(ResolvedSource {
            family: ResolvedFamily::Firefox(def),
            profile_dir,
        });
    }

    Err(format!("unknown browser source: {browser_id}"))
}

fn discover_chromium_profile_dirs(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let is_profile = name == "Default"
            || name.starts_with("Profile ")
            || name == "Guest Profile";
        if is_profile
            && (path.join("Login Data").is_file() || path.join("Cookies").is_file())
        {
            dirs.push((name.to_string(), path));
        }
    }
    if dirs.is_empty() && (root.join("Login Data").is_file() || root.join("Cookies").is_file()) {
        dirs.push((".".to_string(), root.to_path_buf()));
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    dirs
}

fn read_chromium_login_candidates(profile_dir: &Path) -> Vec<DetectedLoginCandidate> {
    let db_path = profile_dir.join("Login Data");
    if !db_path.is_file() {
        return Vec::new();
    }
    let Ok((_tmp, copied)) = copy_db_to_temp(&db_path) else {
        return Vec::new();
    };
    let Ok(db) = ReadOnlyDb::open(&copied) else {
        return Vec::new();
    };
    let sql = "SELECT id, origin_url, action_url, username_value FROM logins \
               WHERE COALESCE(blacklisted_by_user, 0) = 0 AND length(password_value) > 0 \
               ORDER BY times_used DESC, date_last_used DESC, id DESC LIMIT 500";
    let Ok(rows) = db.query_map(sql, |row| {
        Some((row.int64(0), row.text(1), row.text(2), row.text(3)))
    }) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (id, origin_url, action_url, username) in rows {
        let Some(origin) = origin_of_url(&origin_url).or_else(|| origin_of_url(&action_url))
        else {
            continue;
        };
        let resolved_action = if action_url.trim().is_empty() {
            origin_url.clone()
        } else {
            action_url
        };
        out.push(DetectedLoginCandidate {
            id,
            origin,
            action_url: resolved_action,
            username,
        });
    }
    out
}

fn aggregate_domains<I>(hosts: I) -> Vec<DetectedCookieDomain>
where
    I: IntoIterator<Item = (String, u32)>,
{
    let mut map: BTreeMap<String, u32> = BTreeMap::new();
    for (host, count) in hosts {
        let norm = normalize_cookie_domain(&host);
        if norm.is_empty() {
            continue;
        }
        *map.entry(norm).or_insert(0) += count;
    }
    let mut list: Vec<DetectedCookieDomain> = map
        .into_iter()
        .map(|(host, cookie_count)| DetectedCookieDomain { host, cookie_count })
        .collect();
    list.sort_by(|a, b| {
        b.cookie_count
            .cmp(&a.cookie_count)
            .then_with(|| a.host.cmp(&b.host))
    });
    list
}

fn read_chromium_cookie_domains(profile_dir: &Path) -> Vec<DetectedCookieDomain> {
    let db_path = profile_dir.join("Cookies");
    if !db_path.is_file() {
        return Vec::new();
    }
    let Ok((_tmp, copied)) = copy_db_to_temp(&db_path) else {
        return Vec::new();
    };
    let Ok(db) = ReadOnlyDb::open(&copied) else {
        return Vec::new();
    };
    let now_us = now_chrome_micros();
    let sql = format!(
        "SELECT host_key, COUNT(*) FROM cookies \
         WHERE host_key != '' AND (expires_utc = 0 OR expires_utc > {now_us}) \
         GROUP BY host_key"
    );
    let Ok(rows) = db.query_map(&sql, |row| {
        let host = row.text(0);
        let count = row.int64(1).max(0) as u32;
        Some((host, count))
    }) else {
        return Vec::new();
    };
    aggregate_domains(rows)
}

fn read_firefox_cookie_domains(profile_dir: &Path) -> Vec<DetectedCookieDomain> {
    let db_path = profile_dir.join("cookies.sqlite");
    if !db_path.is_file() {
        return Vec::new();
    }
    let Ok((_tmp, copied)) = copy_db_to_temp(&db_path) else {
        return Vec::new();
    };
    let Ok(db) = ReadOnlyDb::open(&copied) else {
        return Vec::new();
    };
    let now_secs = now_unix_secs();
    let sql = format!(
        "SELECT host, COUNT(*) FROM moz_cookies \
         WHERE host != '' AND (expiry = 0 OR expiry > {now_secs}) \
         GROUP BY host"
    );
    let Ok(rows) = db.query_map(&sql, |row| {
        let host = row.text(0);
        let count = row.int64(1).max(0) as u32;
        Some((host, count))
    }) else {
        return Vec::new();
    };
    aggregate_domains(rows)
}

fn friendly_firefox_profile_name(dir_name: &str) -> String {
    if let Some((_, suffix)) = dir_name.split_once('.') {
        if !suffix.trim().is_empty() {
            return suffix.trim().to_string();
        }
    }
    dir_name.to_string()
}

/// Discover installed system browsers/profiles and summarize metadata without
/// triggering any Keychain access prompts.
pub fn detect_sources() -> Vec<DetectedCredentialSource> {
    let Some(base_support) = app_support_dir() else {
        return Vec::new();
    };
    let mut sources = Vec::new();

    for def in CHROMIUM_BROWSERS {
        let root = chromium_profile_root(&base_support, *def);
        if !root.is_dir() {
            continue;
        }
        let friendly_names = parse_chromium_local_state_names(&root);
        for (dir_name, profile_dir) in discover_chromium_profile_dirs(&root) {
            let logins = read_chromium_login_candidates(&profile_dir);
            let cookie_domains = read_chromium_cookie_domains(&profile_dir);
            if logins.is_empty() && cookie_domains.is_empty() {
                continue;
            }
            let profile_name = if dir_name == "." {
                "Default".to_string()
            } else {
                friendly_names
                    .get(&dir_name)
                    .cloned()
                    .unwrap_or_else(|| dir_name.clone())
            };
            sources.push(DetectedCredentialSource {
                source_id: format!("{}::{dir_name}", def.id),
                browser_name: def.name.to_string(),
                profile_name,
                family: "chromium".to_string(),
                logins,
                cookie_domains,
            });
        }
    }

    for def in FIREFOX_BROWSERS {
        let profiles_root = base_support.join(def.profiles_rel_dir);
        let Ok(entries) = fs::read_dir(&profiles_root) else {
            continue;
        };
        let mut profile_dirs: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.is_dir() && p.join("cookies.sqlite").is_file() {
                    let name = p.file_name()?.to_str()?.to_string();
                    Some((name, p))
                } else {
                    None
                }
            })
            .collect();
        profile_dirs.sort_by(|a, b| a.0.cmp(&b.0));

        for (dir_name, profile_dir) in profile_dirs {
            let cookie_domains = read_firefox_cookie_domains(&profile_dir);
            if cookie_domains.is_empty() {
                continue;
            }
            sources.push(DetectedCredentialSource {
                source_id: format!("{}::{dir_name}", def.id),
                browser_name: def.name.to_string(),
                profile_name: friendly_firefox_profile_name(&dir_name),
                family: "firefox".to_string(),
                logins: Vec::new(),
                cookie_domains,
            });
        }
    }

    sources
}

/// Extract and decrypt only the login rows requested by `login_ids`.
pub fn extract_logins(
    source_id: &str,
    login_ids: &[i64],
) -> Result<Vec<NewSavedLogin>, String> {
    if login_ids.is_empty() {
        return Ok(Vec::new());
    }
    let resolved = resolve_source_id(source_id)?;
    let ResolvedFamily::Chromium(def) = resolved.family else {
        return Err("password decryption is only supported for Chromium-based browsers on macOS (use CSV import for Firefox/Safari)".into());
    };

    let db_path = resolved.profile_dir.join("Login Data");
    if !db_path.is_file() {
        return Err(format!("Login Data database missing for {}", def.name));
    }
    let wanted: HashSet<i64> = login_ids.iter().copied().collect();
    let (_tmp, copied) = copy_db_to_temp(&db_path)?;
    let db = ReadOnlyDb::open(&copied)?;
    let rows = db.query_map(
        "SELECT id, origin_url, action_url, username_value, password_value FROM logins",
        |row| {
            Some((
                row.int64(0),
                row.text(1),
                row.text(2),
                row.text(3),
                row.blob(4),
            ))
        },
    )?;

    let matching: Vec<_> = rows
        .into_iter()
        .filter(|(id, _, _, _, blob)| wanted.contains(id) && !blob.is_empty())
        .collect();
    if matching.is_empty() {
        return Ok(Vec::new());
    }

    let passphrase = read_browser_keychain_password(def.keychain_service, def.keychain_account)?;
    let key = derive_chromium_key(passphrase.as_bytes())?;

    let mut out = Vec::with_capacity(matching.len());
    for (_id, origin_url, action_url, username, blob) in matching {
        let Some(origin) = origin_of_url(&origin_url).or_else(|| origin_of_url(&action_url))
        else {
            continue;
        };
        let password = decrypt_chromium_v10(&blob, &key, None)?;
        if password.is_empty() {
            continue;
        }
        let resolved_action = if action_url.trim().is_empty() {
            origin_url
        } else {
            action_url
        };
        out.push(NewSavedLogin {
            origin,
            action_url: resolved_action,
            username,
            password,
            source_browser: def.name.to_string(),
        });
    }
    Ok(out)
}

/// Extract cookies for only the normalized domains selected by the user.
pub fn extract_cookies(
    source_id: &str,
    domains: &[String],
) -> Result<Vec<ImportedCookie>, String> {
    if domains.is_empty() {
        return Ok(Vec::new());
    }
    let resolved = resolve_source_id(source_id)?;
    let wanted_domains: HashSet<String> = domains
        .iter()
        .map(|d| normalize_cookie_domain(d))
        .filter(|d| !d.is_empty())
        .collect();
    if wanted_domains.is_empty() {
        return Ok(Vec::new());
    }

    match resolved.family {
        ResolvedFamily::Chromium(def) => {
            extract_chromium_cookies(&resolved.profile_dir, def, &wanted_domains)
        }
        ResolvedFamily::Firefox(def) => {
            extract_firefox_cookies(&resolved.profile_dir, def, &wanted_domains)
        }
    }
}

fn chromium_same_site(code: i64, secure: bool) -> Option<String> {
    match code {
        0 => secure.then(|| "none".to_string()),
        1 => Some("lax".to_string()),
        2 => Some("strict".to_string()),
        _ => None,
    }
}

fn extract_chromium_cookies(
    profile_dir: &Path,
    def: ChromiumBrowserDef,
    wanted_domains: &HashSet<String>,
) -> Result<Vec<ImportedCookie>, String> {
    let db_path = profile_dir.join("Cookies");
    if !db_path.is_file() {
        return Err(format!("Cookies database missing for {}", def.name));
    }
    let (_tmp, copied) = copy_db_to_temp(&db_path)?;
    let db = ReadOnlyDb::open(&copied)?;
    let now_us = now_chrome_micros();
    let sql = format!(
        "SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, samesite \
         FROM cookies WHERE host_key != '' AND (expires_utc = 0 OR expires_utc > {now_us})"
    );
    let rows = db.query_map(&sql, |row| {
        let raw_path = row.text(4);
        let path = if raw_path.is_empty() {
            "/".to_string()
        } else {
            raw_path
        };
        Some((
            row.text(0),
            row.text(1),
            row.text(2),
            row.blob(3),
            path,
            row.int64(5),
            row.int64(6) != 0,
            row.int64(7) != 0,
            row.int64(8),
        ))
    })?;

    let include_google = wanted_domains.iter().any(|d| is_google_sso_host(d));
    let matching: Vec<_> = rows
        .into_iter()
        .filter(|(host, name, ..)| {
            !name.is_empty() && cookie_host_matches_roots(host, wanted_domains, include_google)
        })
        .collect();
    if matching.is_empty() {
        return Ok(Vec::new());
    }

    let needs_key = matching.iter().any(|(_, _, val, enc, ..)| val.is_empty() && !enc.is_empty());
    let key = if needs_key {
        let passphrase =
            read_browser_keychain_password(def.keychain_service, def.keychain_account)?;
        Some(derive_chromium_key(passphrase.as_bytes())?)
    } else {
        None
    };

    let mut out = Vec::with_capacity(matching.len());
    for (host, name, plain_value, encrypted_value, path, expires_utc, secure, http_only, same_site) in
        matching
    {
        let value = if !plain_value.is_empty() {
            plain_value
        } else if let Some(ref key) = key {
            match decrypt_chromium_v10(&encrypted_value, key, Some(&host)) {
                Ok(val) => val,
                Err(_) => continue,
            }
        } else {
            continue;
        };

        out.push(ImportedCookie {
            host,
            name,
            value,
            path,
            expires_unix: chrome_micros_to_unix(expires_utc),
            secure,
            http_only,
            same_site: chromium_same_site(same_site, secure),
        });
    }
    Ok(out)
}

fn extract_firefox_cookies(
    profile_dir: &Path,
    def: FirefoxBrowserDef,
    wanted_domains: &HashSet<String>,
) -> Result<Vec<ImportedCookie>, String> {
    let db_path = profile_dir.join("cookies.sqlite");
    if !db_path.is_file() {
        return Err(format!("cookies.sqlite missing for {}", def.name));
    }
    extract_firefox_cookies_from_profile(profile_dir, wanted_domains)
}

pub(crate) fn extract_firefox_cookies_from_profile(
    profile_dir: &Path,
    wanted_domains: &HashSet<String>,
) -> Result<Vec<ImportedCookie>, String> {
    let db_path = profile_dir.join("cookies.sqlite");
    let (_tmp, copied) = copy_db_to_temp(&db_path)?;
    let db = ReadOnlyDb::open(&copied)?;
    let now_secs = now_unix_secs();
    let sql = format!(
        "SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite \
         FROM moz_cookies WHERE host != '' AND (expiry = 0 OR expiry > {now_secs})"
    );
    let rows = db.query_map(&sql, |row| {
        let raw_path = row.text(3);
        let path = if raw_path.is_empty() {
            "/".to_string()
        } else {
            raw_path
        };
        Some((
            row.text(0),
            row.text(1),
            row.text(2),
            path,
            row.int64(4),
            row.int64(5) != 0,
            row.int64(6) != 0,
            row.int64(7),
        ))
    })?;

    let include_google = wanted_domains.iter().any(|d| is_google_sso_host(d));
    let mut out = Vec::new();
    for (host, name, value, path, expiry, secure, http_only, same_site) in rows {
        if name.is_empty() || !cookie_host_matches_roots(&host, wanted_domains, include_google) {
            continue;
        }
        out.push(ImportedCookie {
            host,
            name,
            value,
            path,
            expires_unix: if expiry > 0 { Some(expiry) } else { None },
            secure,
            http_only,
            same_site: chromium_same_site(same_site, secure),
        });
    }
    Ok(out)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::collections::HashSet;

    use tempfile::TempDir;

    use super::{
        chrome_micros_to_unix, extract_firefox_cookies_from_profile, normalize_cookie_domain,
        read_chromium_cookie_domains, read_chromium_login_candidates,
    };
    use crate::modules::browser::credentials::sqlite::exec_test_sql;

    #[test]
    fn converts_chrome_microseconds_to_unix_seconds() {
        // 2024-01-01T00:00:00Z = 1_704_067_200 unix secs
        let chrome_us = (1_704_067_200_i64 + 11_644_473_600_i64) * 1_000_000;
        assert_eq!(chrome_micros_to_unix(chrome_us), Some(1_704_067_200));
        assert_eq!(chrome_micros_to_unix(0), None);
    }

    #[test]
    fn detects_chromium_logins_and_cookie_domains_from_sqlite_without_keychain() {
        let tmp = TempDir::new().expect("tempdir");
        let login_db = tmp.path().join("Login Data");
        exec_test_sql(
            &login_db,
            "CREATE TABLE logins (
                id INTEGER PRIMARY KEY,
                origin_url TEXT NOT NULL,
                action_url TEXT,
                username_value TEXT,
                password_value BLOB,
                blacklisted_by_user INTEGER,
                times_used INTEGER,
                date_last_used INTEGER
            );
            INSERT INTO logins VALUES (1, 'https://github.com/login', 'https://github.com/session', 'alice', X'763130', 0, 10, 100);
            INSERT INTO logins VALUES (2, 'https://blocked.test/', '', 'bob', X'763130', 1, 1, 50);
            INSERT INTO logins VALUES (3, 'https://nopass.test/', '', 'charlie', X'', 0, 1, 50);",
        )
        .expect("seed logins db");

        let logins = read_chromium_login_candidates(tmp.path());
        assert_eq!(logins.len(), 1);
        assert_eq!(logins[0].id, 1);
        assert_eq!(logins[0].origin, "https://github.com");
        assert_eq!(logins[0].username, "alice");

        let future_us = (4_000_000_000_i64 + 11_644_473_600_i64) * 1_000_000;
        let past_us = (1_000_000_000_i64 + 11_644_473_600_i64) * 1_000_000;
        let cookies_db = tmp.path().join("Cookies");
        exec_test_sql(
            &cookies_db,
            &format!(
                "CREATE TABLE cookies (
                    host_key TEXT NOT NULL,
                    expires_utc INTEGER NOT NULL
                );
                INSERT INTO cookies VALUES ('.github.com', {future_us});
                INSERT INTO cookies VALUES ('github.com', 0);
                INSERT INTO cookies VALUES ('.expired.test', {past_us});"
            ),
        )
        .expect("seed cookies db");

        let domains = read_chromium_cookie_domains(tmp.path());
        assert_eq!(domains.len(), 1);
        assert_eq!(domains[0].host, "github.com");
        assert_eq!(domains[0].cookie_count, 2);
    }

    #[test]
    fn extracts_only_selected_unexpired_firefox_cookies() {
        let tmp = TempDir::new().expect("tempdir");
        let ff_db = tmp.path().join("cookies.sqlite");
        exec_test_sql(
            &ff_db,
            "CREATE TABLE moz_cookies (
                host TEXT,
                name TEXT,
                value TEXT,
                path TEXT,
                expiry INTEGER,
                isSecure INTEGER,
                isHttpOnly INTEGER,
                sameSite INTEGER
            );
            INSERT INTO moz_cookies VALUES ('.github.com', 'user_session', 'tok123', '/', 4000000000, 1, 1, 1);
            INSERT INTO moz_cookies VALUES ('.github.com', 'expired_tok', 'old', '/', 1000000000, 1, 1, 0);
            INSERT INTO moz_cookies VALUES ('linear.app', 'sid', 'abc', '/app', 0, 1, 0, 2);",
        )
        .expect("seed firefox db");

        let wanted: HashSet<String> = [normalize_cookie_domain("github.com")].into_iter().collect();
        let cookies = extract_firefox_cookies_from_profile(tmp.path(), &wanted).expect("extract");
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].host, ".github.com");
        assert_eq!(cookies[0].name, "user_session");
        assert_eq!(cookies[0].value, "tok123");
        assert!(cookies[0].secure);
        assert!(cookies[0].http_only);
        assert_eq!(cookies[0].same_site.as_deref(), Some("lax"));
    }

    #[test]
    fn extracts_subdomains_and_google_sso_family_cookies_together() {
        let tmp = TempDir::new().expect("tempdir");
        let ff_db = tmp.path().join("cookies.sqlite");
        exec_test_sql(
            &ff_db,
            "CREATE TABLE moz_cookies (
                host TEXT,
                name TEXT,
                value TEXT,
                path TEXT,
                expiry INTEGER,
                isSecure INTEGER,
                isHttpOnly INTEGER,
                sameSite INTEGER
            );
            INSERT INTO moz_cookies VALUES ('.google.com', 'SID', 'sid1', '/', 4000000000, 1, 1, 0);
            INSERT INTO moz_cookies VALUES ('accounts.google.com', '__Host-1PLSID', 'plsid1', '/', 4000000000, 1, 1, 0);
            INSERT INTO moz_cookies VALUES ('mail.google.com', 'OSID', 'osid1', '/', 4000000000, 1, 1, 0);
            INSERT INTO moz_cookies VALUES ('.youtube.com', 'LOGIN_INFO', 'yt1', '/', 4000000000, 1, 1, 0);
            INSERT INTO moz_cookies VALUES ('linear.app', 'sid', 'abc', '/', 4000000000, 1, 1, 2);",
        )
        .expect("seed google family db");

        let wanted: HashSet<String> = [normalize_cookie_domain("google.com")].into_iter().collect();
        let cookies = extract_firefox_cookies_from_profile(tmp.path(), &wanted).expect("extract");
        assert_eq!(cookies.len(), 4);
        assert!(cookies.iter().any(|c| c.host == ".google.com" && c.name == "SID"));
        assert!(cookies.iter().any(|c| c.host == "accounts.google.com" && c.name == "__Host-1PLSID"));
        assert!(cookies.iter().any(|c| c.host == "mail.google.com" && c.name == "OSID"));
        assert!(cookies.iter().any(|c| c.host == ".youtube.com" && c.name == "LOGIN_INFO"));
        assert!(!cookies.iter().any(|c| c.host == "linear.app"));
    }
}
