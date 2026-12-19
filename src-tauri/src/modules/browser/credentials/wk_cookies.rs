//! Inject imported browser cookies into Tetra's isolated macOS `WKWebsiteDataStore`,
//! auto-heal malformed host-only/`.accounts` cookie collisions, and clear site data.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::modules::browser::policy::browser_data_store_id;

/// Cookie payload normalized from a system browser database for injection into
/// Tetra's embedded browser `WKHTTPCookieStore`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedCookie {
    pub host: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub expires_unix: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: Option<String>,
}

fn contains_header_control_chars(value: &str) -> bool {
    value.chars().any(|ch| matches!(ch, '\r' | '\n' | '\0'))
}

pub fn normalize_host_label(raw_host: &str) -> String {
    raw_host.trim().trim_start_matches('.').to_ascii_lowercase()
}

/// Returns true for hosts belonging to Google's interconnected SSO cookie family.
pub fn is_google_sso_host(norm_host: &str) -> bool {
    let bare = normalize_host_label(norm_host);
    matches!(
        bare.as_str(),
        "google.com" | "youtube.com" | "googleusercontent.com" | "youtu.be"
    ) || bare.ends_with(".google.com")
        || bare.ends_with(".youtube.com")
        || bare.ends_with(".googleusercontent.com")
        || bare.starts_with("google.com.")
        || bare.contains(".google.com.")
}

/// Returns true if `cookie_domain` matches any root in `roots`, or belongs to the
/// Google SSO family when `include_google_family` is set.
pub fn cookie_host_matches_roots(
    cookie_domain: &str,
    roots: &HashSet<String>,
    include_google_family: bool,
) -> bool {
    let norm = normalize_host_label(cookie_domain);
    if norm.is_empty() {
        return false;
    }
    if include_google_family && is_google_sso_host(&norm) {
        return true;
    }
    if roots.contains(&norm) {
        return true;
    }
    roots.iter().any(|root| {
        let bare_root = normalize_host_label(root);
        !bare_root.is_empty()
            && (norm == bare_root || norm.ends_with(&format!(".{bare_root}")))
    })
}

/// Derive target cookie/storage roots for clearing site data on a given host.
pub fn clear_roots_for_host(host: &str) -> (HashSet<String>, bool) {
    let bare = normalize_host_label(host);
    let mut roots = HashSet::new();
    if bare.is_empty() {
        return (roots, false);
    }
    let include_google = is_google_sso_host(&bare);
    roots.insert(bare.clone());

    let labels: Vec<&str> = bare.split('.').collect();
    if labels.len() >= 3 && bare.parse::<std::net::IpAddr>().is_err() {
        let second_last = labels[labels.len() - 2];
        let is_multi_part_tld = labels.last().is_some_and(|tld| tld.len() == 2)
            && matches!(second_last, "co" | "com" | "org" | "net" | "edu" | "gov" | "ac");
        if is_multi_part_tld && labels.len() >= 4 {
            roots.insert(labels[labels.len() - 3..].join("."));
        } else if !is_multi_part_tld {
            roots.insert(labels[labels.len() - 2..].join("."));
        }
    }
    (roots, include_google)
}

/// Identify cookie indices in `(domain, name, path)` order that violate RFC 6265bis
/// `__Host-` rules or collide with an identically named host-only subdomain cookie.
pub fn poisoned_cookie_indices(entries: &[(String, String, String)]) -> Vec<usize> {
    let host_only_set: HashSet<(&str, &str, &str)> = entries
        .iter()
        .filter(|(domain, _, _)| !domain.starts_with('.'))
        .map(|(domain, name, path)| (domain.as_str(), name.as_str(), path.as_str()))
        .collect();

    entries
        .iter()
        .enumerate()
        .filter_map(|(idx, (domain, name, path))| {
            let trimmed = domain.trim();
            if !trimmed.starts_with('.') {
                return None;
            }
            if name.starts_with("__Host-") {
                return Some(idx);
            }
            let bare = trimmed.trim_start_matches('.');
            let is_subdomain = bare.matches('.').count() >= 2;
            if is_subdomain && host_only_set.contains(&(bare, name.as_str(), path.as_str())) {
                return Some(idx);
            }
            None
        })
        .collect()
}

/// Build an RFC 6265 `Set-Cookie` header value so Cocoa's cookie parser preserves
/// `HttpOnly`, `Secure`, `SameSite`, host-only vs domain scope, and expiration faithfully.
pub fn format_set_cookie_header(cookie: &ImportedCookie, now_unix: i64) -> Option<String> {
    let trimmed_host = cookie.host.trim();
    if cookie.name.is_empty()
        || trimmed_host.is_empty()
        || cookie.name.contains(';')
        || cookie.value.contains(';')
        || contains_header_control_chars(&cookie.name)
        || contains_header_control_chars(&cookie.value)
        || contains_header_control_chars(trimmed_host)
        || contains_header_control_chars(&cookie.path)
    {
        return None;
    }

    let is_host_prefix = cookie.name.starts_with("__Host-");
    let is_secure_prefix = cookie.name.starts_with("__Secure-");
    let is_domain_cookie = !is_host_prefix && trimmed_host.starts_with('.');
    let path = if is_host_prefix || cookie.path.is_empty() {
        "/"
    } else {
        cookie.path.as_str()
    };
    let effective_secure = cookie.secure || is_host_prefix || is_secure_prefix;

    let mut header = format!("{}={}; Path={path}", cookie.name, cookie.value);

    // Emit Domain ONLY for explicit leading-dot domain cookies (and never for `__Host-*`
    // or IP literals); omitting Domain makes NSHTTPCookie create a true host-only cookie.
    let bare_host = trimmed_host.trim_start_matches('.');
    if is_domain_cookie && !bare_host.is_empty() && bare_host.parse::<std::net::IpAddr>().is_err() {
        header.push_str("; Domain=");
        header.push_str(trimmed_host);
    }

    if let Some(expires) = cookie.expires_unix {
        if expires > now_unix {
            let max_age = expires.saturating_sub(now_unix);
            header.push_str(&format!("; Max-Age={max_age}"));
        }
    }
    if effective_secure {
        header.push_str("; Secure");
    }
    if cookie.http_only {
        header.push_str("; HttpOnly");
    }
    if let Some(policy) = cookie.same_site.as_deref() {
        match policy.to_ascii_lowercase().as_str() {
            "strict" => header.push_str("; SameSite=Strict"),
            "lax" => header.push_str("; SameSite=Lax"),
            "none" if effective_secure => header.push_str("; SameSite=None"),
            _ => {}
        }
    }
    Some(header)
}

/// Format a 16-byte UUID (RFC 4122 big-endian) as lowercase hyphenated ASCII.
pub fn uuid_string_from_bytes(bytes: [u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::panic::AssertUnwindSafe;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::sync::OnceLock;
    use std::time::{SystemTime, UNIX_EPOCH};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{AnyThread, msg_send, sel};
    use objc2_foundation::{
        NSArray, NSDate, NSDictionary, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires,
        NSHTTPCookieName, NSHTTPCookieOriginURL, NSHTTPCookiePath, NSHTTPCookiePropertyKey,
        NSHTTPCookieSameSiteLax, NSHTTPCookieSameSitePolicy, NSHTTPCookieSameSiteStrict,
        NSHTTPCookieSecure, NSHTTPCookieValue, NSString, NSURL, NSUUID,
    };
    use tauri::AppHandle;
    use tokio::sync::{Mutex as AsyncMutex, oneshot};

    use super::{
        ImportedCookie, browser_data_store_id, clear_roots_for_host, contains_header_control_chars,
        cookie_host_matches_roots, format_set_cookie_header, is_google_sso_host,
        normalize_host_label, poisoned_cookie_indices, uuid_string_from_bytes,
    };

    static SANITIZE_ONCE: OnceLock<AsyncMutex<bool>> = OnceLock::new();

    fn as_any_object(obj: &NSString) -> &AnyObject {
        // SAFETY: `NSString` inherits from `NSObject`, whose layout starts with `AnyObject`.
        unsafe { &*(obj as *const NSString).cast::<AnyObject>() }
    }

    fn date_as_any_object(obj: &NSDate) -> &AnyObject {
        // SAFETY: `NSDate` inherits from `NSObject`, whose layout starts with `AnyObject`.
        unsafe { &*(obj as *const NSDate).cast::<AnyObject>() }
    }

    pub(super) fn build_ns_cookie(cookie: &ImportedCookie) -> Option<Retained<NSHTTPCookie>> {
        let trimmed_host = cookie.host.trim();
        if cookie.name.is_empty()
            || trimmed_host.is_empty()
            || contains_header_control_chars(&cookie.name)
            || contains_header_control_chars(&cookie.value)
            || contains_header_control_chars(trimmed_host)
            || contains_header_control_chars(&cookie.path)
        {
            return None;
        }
        let is_host_prefix = cookie.name.starts_with("__Host-");
        let is_secure_prefix = cookie.name.starts_with("__Secure-");
        let is_domain_cookie = !is_host_prefix && trimmed_host.starts_with('.');
        let path = if is_host_prefix || cookie.path.is_empty() {
            "/"
        } else {
            cookie.path.as_str()
        };
        let effective_secure = cookie.secure || is_host_prefix || is_secure_prefix;

        // Try RFC 6265 `Set-Cookie` parsing first so HttpOnly and SameSite=None are preserved.
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some(header_val) = format_set_cookie_header(cookie, now_unix) {
            let bare_host = trimmed_host.trim_start_matches('.');
            if !bare_host.is_empty() {
                let scheme = if effective_secure { "https" } else { "http" };
                let norm_path = if path.starts_with('/') {
                    path.to_string()
                } else {
                    format!("/{path}")
                };
                let url_str = format!("{scheme}://{bare_host}{norm_path}");
                let ns_url_str = NSString::from_str(&url_str);
                if let Some(ns_url) = NSURL::URLWithString(&ns_url_str) {
                    let ns_key = NSString::from_str("Set-Cookie");
                    let ns_val = NSString::from_str(&header_val);
                    let headers = NSDictionary::from_slices(&[&*ns_key], &[&*ns_val]);
                    let parsed =
                        NSHTTPCookie::cookiesWithResponseHeaderFields_forURL(&headers, &ns_url);
                    if let Some(first) = parsed.firstObject() {
                        return Some(first);
                    }
                }
            }
        }

        let ns_name = NSString::from_str(&cookie.name);
        let ns_value = NSString::from_str(&cookie.value);
        let ns_domain = NSString::from_str(trimmed_host);
        let bare_host = trimmed_host.trim_start_matches('.');
        let scheme = if effective_secure { "https" } else { "http" };
        let origin_str = NSString::from_str(&format!("{scheme}://{bare_host}"));
        let ns_path = NSString::from_str(path);
        let ns_true = NSString::from_str("TRUE");
        let ns_expires = cookie
            .expires_unix
            .filter(|secs| *secs > 0)
            .map(|secs| NSDate::dateWithTimeIntervalSince1970(secs as f64));

        // SAFETY: External Foundation property key statics are valid for the process lifetime.
        unsafe {
            let mut keys: Vec<&NSHTTPCookiePropertyKey> = vec![
                NSHTTPCookieName,
                NSHTTPCookieValue,
                NSHTTPCookiePath,
            ];
            let mut vals: Vec<&AnyObject> = vec![
                as_any_object(&ns_name),
                as_any_object(&ns_value),
                as_any_object(&ns_path),
            ];

            if is_domain_cookie {
                keys.push(NSHTTPCookieDomain);
                vals.push(as_any_object(&ns_domain));
            } else {
                keys.push(NSHTTPCookieOriginURL);
                vals.push(as_any_object(&origin_str));
            }

            if effective_secure {
                keys.push(NSHTTPCookieSecure);
                vals.push(as_any_object(&ns_true));
            }
            if let Some(ref date) = ns_expires {
                keys.push(NSHTTPCookieExpires);
                vals.push(date_as_any_object(date));
            }
            if let Some(policy) = cookie.same_site.as_deref() {
                match policy.to_ascii_lowercase().as_str() {
                    "lax" => {
                        keys.push(NSHTTPCookieSameSitePolicy);
                        vals.push(as_any_object(NSHTTPCookieSameSiteLax));
                    }
                    "strict" => {
                        keys.push(NSHTTPCookieSameSitePolicy);
                        vals.push(as_any_object(NSHTTPCookieSameSiteStrict));
                    }
                    _ => {}
                }
            }

            let dict: Retained<NSDictionary<NSHTTPCookiePropertyKey, AnyObject>> =
                NSDictionary::from_slices(&keys, &vals);
            NSHTTPCookie::cookieWithProperties(&dict)
        }
    }

    unsafe fn acquire_data_and_cookie_stores(
        uuid_str: &str,
    ) -> Result<(Retained<AnyObject>, Retained<AnyObject>, &AnyClass), String> {
        let cls = AnyClass::get(c"WKWebsiteDataStore")
            .ok_or_else(|| "WKWebsiteDataStore class unavailable".to_string())?;
        // SAFETY: Standard Cocoa class calls executed on the main thread.
        unsafe {
            let supports_id: Bool =
                msg_send![cls, respondsToSelector: sel!(dataStoreForIdentifier:)];
            let data_store: *mut AnyObject = if supports_id.as_bool() {
                let ns_uuid_str = NSString::from_str(uuid_str);
                let uuid = NSUUID::initWithUUIDString(NSUUID::alloc(), &ns_uuid_str)
                    .ok_or_else(|| "failed to build NSUUID for browser data store".to_string())?;
                msg_send![cls, dataStoreForIdentifier: &*uuid]
            } else {
                msg_send![cls, defaultDataStore]
            };
            let ds = NonNull::new(data_store)
                .and_then(|ptr| Retained::retain(ptr.as_ptr()))
                .ok_or_else(|| "WKWebsiteDataStore returned nil".to_string())?;
            let cookie_store: *mut AnyObject = msg_send![&*ds, httpCookieStore];
            let cs = NonNull::new(cookie_store)
                .and_then(|ptr| Retained::retain(ptr.as_ptr()))
                .ok_or_else(|| "WKHTTPCookieStore returned nil".to_string())?;
            Ok((ds, cs, cls))
        }
    }

    fn delete_cookies_then<F>(
        cookie_store: Retained<AnyObject>,
        to_delete: Vec<Retained<NSHTTPCookie>>,
        on_done: F,
    ) where
        F: FnOnce(Result<usize, String>) + 'static,
    {
        let deleted_count = to_delete.len();
        if deleted_count == 0 {
            on_done(Ok(0));
            return;
        }
        let remaining = Rc::new(Cell::new(deleted_count));
        let done_cell = Rc::new(RefCell::new(Some(on_done)));

        for old_cookie in &to_delete {
            let rem = Rc::clone(&remaining);
            let done_cb = Rc::clone(&done_cell);
            let del_block = RcBlock::new(move || {
                let left = rem.get().saturating_sub(1);
                rem.set(left);
                if left == 0 {
                    if let Some(cb) = done_cb.borrow_mut().take() {
                        cb(Ok(deleted_count));
                    }
                }
            });
            let res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let _: () = msg_send![
                    &*cookie_store,
                    deleteCookie: &**old_cookie,
                    completionHandler: &*del_block
                ];
            }));
            if let Err(exc) = res {
                if let Some(cb) = done_cell.borrow_mut().take() {
                    cb(Err(format!("Objective-C exception deleting cookie: {exc:?}")));
                }
                return;
            }
        }
    }

    fn set_cookies_seq<F>(
        cookie_store: Retained<AnyObject>,
        cookies: Vec<Retained<NSHTTPCookie>>,
        on_done: F,
    ) where
        F: FnOnce(Result<usize, String>) + 'static,
    {
        let total = cookies.len();
        if total == 0 {
            on_done(Ok(0));
            return;
        }
        let remaining = Rc::new(Cell::new(total));
        let done_cell = Rc::new(RefCell::new(Some(on_done)));

        for cookie in &cookies {
            let rem = Rc::clone(&remaining);
            let done_cb = Rc::clone(&done_cell);
            let block = RcBlock::new(move || {
                let left = rem.get().saturating_sub(1);
                rem.set(left);
                if left == 0 {
                    if let Some(cb) = done_cb.borrow_mut().take() {
                        cb(Ok(total));
                    }
                }
            });
            let set_res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let _: () = msg_send![
                    &*cookie_store,
                    setCookie: &**cookie,
                    completionHandler: &*block
                ];
            }));
            if let Err(exc) = set_res {
                if let Some(cb) = done_cell.borrow_mut().take() {
                    cb(Err(format!("Objective-C exception setting cookie: {exc:?}")));
                }
                return;
            }
        }
    }

    pub async fn inject_cookies(
        app: &AppHandle,
        cookies: Vec<ImportedCookie>,
    ) -> Result<usize, String> {
        if cookies.is_empty() {
            return Ok(0);
        }

        let roots: HashSet<String> = cookies
            .iter()
            .map(|c| normalize_host_label(&c.host))
            .filter(|h| !h.is_empty())
            .collect();
        let include_google = roots.iter().any(|h| is_google_sso_host(h));

        let uuid_str = uuid_string_from_bytes(browser_data_store_id(&app.config().identifier));
        let (tx, rx) = oneshot::channel::<Result<usize, String>>();

        app.run_on_main_thread(move || {
            let tx_cell = Rc::new(RefCell::new(Some(tx)));
            let outcome = objc2::exception::catch(AssertUnwindSafe(
                || -> Result<Vec<Retained<NSHTTPCookie>>, String> {
                    let built: Vec<Retained<NSHTTPCookie>> =
                        cookies.iter().filter_map(build_ns_cookie).collect();
                    Ok(built)
                },
            ));

            let ns_cookies = match outcome {
                Ok(Ok(list)) if !list.is_empty() => list,
                Ok(Ok(_)) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Ok(0));
                    }
                    return;
                }
                Ok(Err(err)) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(err));
                    }
                    return;
                }
                Err(exc) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(format!(
                            "Objective-C exception building cookies: {exc:?}"
                        )));
                    }
                    return;
                }
            };

            let store_lookup = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                acquire_data_and_cookie_stores(&uuid_str)
            }));

            let (_ds, cookie_store, _cls) = match store_lookup {
                Ok(Ok(tuple)) => tuple,
                Ok(Err(err)) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(err));
                    }
                    return;
                }
                Err(exc) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(format!(
                            "Objective-C exception acquiring WKHTTPCookieStore: {exc:?}"
                        )));
                    }
                    return;
                }
            };

            let tx_get = Rc::clone(&tx_cell);
            let cs_get = cookie_store.clone();
            let get_block = RcBlock::new(move |existing_arr: NonNull<NSArray<NSHTTPCookie>>| {
                let existing = unsafe { existing_arr.as_ref() }.to_vec();
                let stale: Vec<Retained<NSHTTPCookie>> = existing
                    .into_iter()
                    .filter(|c| {
                        let dom = c.domain().to_string();
                        cookie_host_matches_roots(&dom, &roots, include_google)
                    })
                    .collect();

                let tx_set = Rc::clone(&tx_get);
                let cs_set = cs_get.clone();
                let new_cookies = ns_cookies.clone();
                delete_cookies_then(cs_get.clone(), stale, move |del_res| match del_res {
                    Err(err) => {
                        if let Some(tx) = tx_set.borrow_mut().take() {
                            let _ = tx.send(Err(err));
                        }
                    }
                    Ok(_) => {
                        let tx_fin = Rc::clone(&tx_set);
                        set_cookies_seq(cs_set, new_cookies, move |set_res| {
                            if let Some(tx) = tx_fin.borrow_mut().take() {
                                let _ = tx.send(set_res);
                            }
                        });
                    }
                });
            });

            let get_res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let _: () = msg_send![&*cookie_store, getAllCookies: &*get_block];
            }));
            if let Err(exc) = get_res {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(Err(format!(
                        "Objective-C exception inspecting WKHTTPCookieStore: {exc:?}"
                    )));
                }
            }
        })
        .map_err(|err| format!("failed to dispatch cookie injection to main thread: {err}"))?;

        rx.await
            .map_err(|_| "cookie injection channel closed unexpectedly".to_string())?
    }

    pub async fn sanitize_cookie_store_once(app: &AppHandle) {
        let lock = SANITIZE_ONCE.get_or_init(|| AsyncMutex::new(false));
        let mut done = lock.lock().await;
        if *done {
            return;
        }
        let uuid_str = uuid_string_from_bytes(browser_data_store_id(&app.config().identifier));
        let (tx, rx) = oneshot::channel::<()>();

        if app
            .run_on_main_thread(move || {
                let tx_cell = Rc::new(RefCell::new(Some(tx)));
                let store_lookup = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    acquire_data_and_cookie_stores(&uuid_str)
                }));
                let Ok(Ok((_ds, cookie_store, _cls))) = store_lookup else {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(());
                    }
                    return;
                };
                let tx_get = Rc::clone(&tx_cell);
                let cs_del = cookie_store.clone();
                let get_block =
                    RcBlock::new(move |existing_arr: NonNull<NSArray<NSHTTPCookie>>| {
                        let existing = unsafe { existing_arr.as_ref() }.to_vec();
                        let entries: Vec<(String, String, String)> = existing
                            .iter()
                            .map(|c| {
                                (
                                    c.domain().to_string(),
                                    c.name().to_string(),
                                    c.path().to_string(),
                                )
                            })
                            .collect();
                        let bad_idxs = poisoned_cookie_indices(&entries);
                        let poisoned: Vec<Retained<NSHTTPCookie>> = bad_idxs
                            .into_iter()
                            .filter_map(|i| existing.get(i).cloned())
                            .collect();
                        let tx_fin = Rc::clone(&tx_get);
                        delete_cookies_then(cs_del.clone(), poisoned, move |_| {
                            if let Some(tx) = tx_fin.borrow_mut().take() {
                                let _ = tx.send(());
                            }
                        });
                    });
                let get_res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                    let _: () = msg_send![&*cookie_store, getAllCookies: &*get_block];
                }));
                if get_res.is_err() {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(());
                    }
                }
            })
            .is_ok()
        {
            let _ = rx.await;
        }
        *done = true;
    }

    pub async fn clear_site_data(
        app: &AppHandle,
        url: Option<&str>,
        clear_all: bool,
    ) -> Result<u32, String> {
        let scoped = if clear_all {
            None
        } else {
            let Some(raw) = url else {
                return Err("URL is required to clear site-specific data".into());
            };
            let parsed = tauri::Url::parse(raw.trim())
                .map_err(|e| format!("invalid URL for clearing site data: {e}"))?;
            let host = parsed
                .host_str()
                .map(normalize_host_label)
                .filter(|h| !h.is_empty())
                .ok_or_else(|| "active page has no host".to_string())?;
            Some(clear_roots_for_host(&host))
        };

        let uuid_str = uuid_string_from_bytes(browser_data_store_id(&app.config().identifier));
        let (tx, rx) = oneshot::channel::<Result<u32, String>>();

        app.run_on_main_thread(move || {
            let tx_cell = Rc::new(RefCell::new(Some(tx)));
            let store_lookup = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                acquire_data_and_cookie_stores(&uuid_str)
            }));
            let (ds, cookie_store, cls) = match store_lookup {
                Ok(Ok(tuple)) => tuple,
                Ok(Err(err)) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(err));
                    }
                    return;
                }
                Err(exc) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(format!(
                            "Objective-C exception acquiring data store: {exc:?}"
                        )));
                    }
                    return;
                }
            };

            let all_types_opt = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let ptr: *mut AnyObject = msg_send![cls, allWebsiteDataTypes];
                NonNull::new(ptr).and_then(|p| Retained::retain(p.as_ptr()))
            }))
            .ok()
            .flatten();

            let pending_ops = Rc::new(Cell::new(2_usize));
            let cleared_total = Rc::new(Cell::new(0_usize));

            let finish_one = {
                let pending = Rc::clone(&pending_ops);
                let total = Rc::clone(&cleared_total);
                let tx_done = Rc::clone(&tx_cell);
                move |count: usize, err: Option<String>| {
                    if let Some(msg) = err {
                        if let Some(tx) = tx_done.borrow_mut().take() {
                            let _ = tx.send(Err(msg));
                        }
                        return;
                    }
                    total.set(total.get().saturating_add(count));
                    let left = pending.get().saturating_sub(1);
                    pending.set(left);
                    if left == 0 {
                        if let Some(tx) = tx_done.borrow_mut().take() {
                            let _ = tx.send(Ok(total.get() as u32));
                        }
                    }
                }
            };

            // 1. Delete matching (or all) cookies from WKHTTPCookieStore.
            let scoped_cookies = scoped.clone();
            let cs_clone = cookie_store.clone();
            let finish_cookies = finish_one.clone();
            let cookie_block =
                RcBlock::new(move |existing_arr: NonNull<NSArray<NSHTTPCookie>>| {
                    let existing = unsafe { existing_arr.as_ref() }.to_vec();
                    let targets: Vec<Retained<NSHTTPCookie>> = match &scoped_cookies {
                        None => existing,
                        Some((roots, include_google)) => existing
                            .into_iter()
                            .filter(|c| {
                                let dom = c.domain().to_string();
                                cookie_host_matches_roots(&dom, roots, *include_google)
                            })
                            .collect(),
                    };
                    let f = finish_cookies.clone();
                    delete_cookies_then(cs_clone.clone(), targets, move |res| match res {
                        Ok(n) => f(n, None),
                        Err(err) => f(0, Some(err)),
                    });
                });

            if let Err(exc) = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                let _: () = msg_send![&*cookie_store, getAllCookies: &*cookie_block];
            })) {
                finish_one(0, Some(format!("Objective-C exception reading cookies: {exc:?}")));
                return;
            }

            // 2. Delete matching (or all) cached/storage records in WKWebsiteDataStore.
            let Some(all_types) = all_types_opt else {
                finish_one(0, None);
                return;
            };
            match scoped {
                None => {
                    let epoch = NSDate::dateWithTimeIntervalSince1970(0.0);
                    let f = finish_one.clone();
                    let rem_block = RcBlock::new(move || f(1, None));
                    if let Err(exc) = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let _: () = msg_send![
                            &*ds,
                            removeDataOfTypes: &*all_types,
                            modifiedSince: &*epoch,
                            completionHandler: &*rem_block
                        ];
                    })) {
                        finish_one(0, Some(format!("Objective-C exception clearing data store: {exc:?}")));
                    }
                }
                Some((roots, include_google)) => {
                    let ds_rem = ds.clone();
                    let types_rem = all_types.clone();
                    let f_fetch = finish_one.clone();
                    let fetch_block = RcBlock::new(move |records_ptr: *mut AnyObject| {
                        if records_ptr.is_null() {
                            f_fetch(0, None);
                            return;
                        }
                        let rem_res = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                            let count: usize = msg_send![records_ptr, count];
                            let Some(mut_cls) = AnyClass::get(c"NSMutableArray") else {
                                return Ok(None);
                            };
                            let filtered: *mut AnyObject = msg_send![mut_cls, array];
                            let mut matched = 0_usize;
                            for idx in 0..count {
                                let rec: *mut AnyObject = msg_send![records_ptr, objectAtIndex: idx];
                                if rec.is_null() {
                                    continue;
                                }
                                let disp_ptr: *mut NSString = msg_send![rec, displayName];
                                if disp_ptr.is_null() {
                                    continue;
                                }
                                let disp = (&*disp_ptr).to_string();
                                if cookie_host_matches_roots(&disp, &roots, include_google) {
                                    let _: () = msg_send![filtered, addObject: rec];
                                    matched += 1;
                                }
                            }
                            if matched == 0 {
                                return Ok(None);
                            }
                            let filtered_ret = NonNull::new(filtered)
                                .and_then(|p| Retained::retain(p.as_ptr()))
                                .ok_or_else(|| "NSMutableArray unavailable".to_string())?;
                            Ok(Some((filtered_ret, matched)))
                        }));
                        match rem_res {
                            Ok(Ok(Some((records_arr, matched)))) => {
                                let f_done = f_fetch.clone();
                                let rem_block = RcBlock::new(move || f_done(matched, None));
                                if let Err(exc) = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                                    let _: () = msg_send![
                                        &*ds_rem,
                                        removeDataOfTypes: &*types_rem,
                                        forDataRecords: &*records_arr,
                                        completionHandler: &*rem_block
                                    ];
                                })) {
                                    f_fetch(0, Some(format!("Objective-C exception removing site records: {exc:?}")));
                                }
                            }
                            Ok(Ok(None)) => f_fetch(0, None),
                            Ok(Err(e)) => f_fetch(0, Some(e)),
                            Err(exc) => f_fetch(0, Some(format!("Objective-C exception scanning site records: {exc:?}"))),
                        }
                    });
                    if let Err(exc) = objc2::exception::catch(AssertUnwindSafe(|| unsafe {
                        let _: () = msg_send![
                            &*ds,
                            fetchDataRecordsOfTypes: &*all_types,
                            completionHandler: &*fetch_block
                        ];
                    })) {
                        finish_one(0, Some(format!("Objective-C exception fetching site records: {exc:?}")));
                    }
                }
            }
        })
        .map_err(|err| format!("failed to dispatch clear site data to main thread: {err}"))?;

        rx.await
            .map_err(|_| "clear site data channel closed unexpectedly".to_string())?
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::ImportedCookie;
    use tauri::AppHandle;

    pub async fn inject_cookies(
        _app: &AppHandle,
        _cookies: Vec<ImportedCookie>,
    ) -> Result<usize, String> {
        Ok(0)
    }

    pub async fn sanitize_cookie_store_once(_app: &AppHandle) {}

    pub async fn clear_site_data(
        _app: &AppHandle,
        _url: Option<&str>,
        _clear_all: bool,
    ) -> Result<u32, String> {
        Ok(0)
    }
}

pub use imp::{clear_site_data, inject_cookies, sanitize_cookie_store_once};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        ImportedCookie, clear_roots_for_host, cookie_host_matches_roots, format_set_cookie_header,
        is_google_sso_host, poisoned_cookie_indices, uuid_string_from_bytes,
    };

    #[test]
    fn formats_uuid_bytes_in_canonical_lowercase_hyphenated_form() {
        let bytes = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0x4c, 0xde, 0x8f, 0x01, 0x23, 0x45, 0x67, 0x89,
            0xab, 0xcd,
        ];
        assert_eq!(
            uuid_string_from_bytes(bytes),
            "01234567-89ab-4cde-8f01-23456789abcd"
        );
    }

    #[test]
    fn set_cookie_header_preserves_http_only_secure_same_site_and_host_only_scope() {
        let domain_cookie = ImportedCookie {
            host: ".google.com".into(),
            name: "SID".into(),
            value: "abc123".into(),
            path: "/".into(),
            expires_unix: Some(2_000_000_500),
            secure: true,
            http_only: true,
            same_site: Some("none".into()),
        };
        let header = format_set_cookie_header(&domain_cookie, 2_000_000_000).expect("header");
        assert!(header.contains("SID=abc123; Path=/; Domain=.google.com"));
        assert!(header.contains("; Max-Age=500"));
        assert!(header.contains("; Secure; HttpOnly; SameSite=None"));

        let host_only_cookie = ImportedCookie {
            host: "accounts.google.com".into(),
            name: "__Host-1PLSID".into(),
            value: "xyz".into(),
            path: "/ignored".into(),
            expires_unix: None,
            secure: false,
            http_only: true,
            same_site: None,
        };
        let host_header = format_set_cookie_header(&host_only_cookie, 2_000_000_000).expect("host header");
        assert!(!host_header.contains("Domain="));
        assert!(host_header.contains("Path=/; Secure; HttpOnly"));

        let insecure_none = ImportedCookie {
            secure: false,
            http_only: false,
            same_site: Some("none".into()),
            ..domain_cookie.clone()
        };
        let header2 = format_set_cookie_header(&insecure_none, 2_000_000_000).expect("header2");
        assert!(!header2.contains("SameSite=None"));

        let injected = ImportedCookie {
            value: "bad\r\nSet-Cookie: evil=1".into(),
            ..domain_cookie.clone()
        };
        assert!(format_set_cookie_header(&injected, 2_000_000_000).is_none());

        let semicolon_val = ImportedCookie {
            value: "bad;HttpOnly".into(),
            ..domain_cookie
        };
        assert!(format_set_cookie_header(&semicolon_val, 2_000_000_000).is_none());
    }

    #[test]
    fn google_family_and_subdomain_matching_cover_sso_cookies() {
        assert!(is_google_sso_host("accounts.google.com"));
        assert!(is_google_sso_host("www.youtube.com"));
        assert!(is_google_sso_host("google.com.vn"));
        assert!(!is_google_sso_host("github.com"));

        let (roots, inc_google) = clear_roots_for_host("support.google.com");
        assert!(inc_google);
        assert!(cookie_host_matches_roots(".accounts.google.com", &roots, inc_google));
        assert!(cookie_host_matches_roots("mail.google.com", &roots, inc_google));
        assert!(cookie_host_matches_roots(".youtube.com", &roots, inc_google));
        assert!(!cookie_host_matches_roots("github.com", &roots, inc_google));

        let mut gh_roots = HashSet::new();
        gh_roots.insert("github.com".to_string());
        assert!(cookie_host_matches_roots(".github.com", &gh_roots, false));
        assert!(cookie_host_matches_roots("gist.github.com", &gh_roots, false));
        assert!(!cookie_host_matches_roots("gitlab.com", &gh_roots, false));
    }

    #[test]
    fn identifies_poisoned_host_prefix_and_colliding_subdomain_cookies() {
        let entries = vec![
            (".accounts.google.com".into(), "__Host-1PLSID".into(), "/".into()),
            ("accounts.google.com".into(), "__Host-GAPS".into(), "/".into()),
            (".accounts.google.com".into(), "LSID".into(), "/".into()),
            ("accounts.google.com".into(), "LSID".into(), "/".into()),
            (".google.com".into(), "SID".into(), "/".into()),
        ];
        assert_eq!(poisoned_cookie_indices(&entries), vec![0, 2]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ns_http_cookie_builder_preserves_http_only_and_host_only_scope() {
        let domain_cookie = ImportedCookie {
            host: ".github.com".into(),
            name: "user_session".into(),
            value: "secret_tok".into(),
            path: "/".into(),
            expires_unix: Some(4_000_000_000),
            secure: true,
            http_only: true,
            same_site: Some("lax".into()),
        };
        let built = super::imp::build_ns_cookie(&domain_cookie).expect("built domain NSHTTPCookie");
        assert!(built.isHTTPOnly());
        assert!(built.isSecure());
        assert_eq!(built.name().to_string(), "user_session");
        assert_eq!(built.domain().to_string(), ".github.com");

        let host_only = ImportedCookie {
            host: "accounts.google.com".into(),
            name: "__Host-1PLSID".into(),
            value: "tok_host".into(),
            path: "/".into(),
            expires_unix: Some(4_000_000_000),
            secure: true,
            http_only: true,
            same_site: None,
        };
        let built_host =
            super::imp::build_ns_cookie(&host_only).expect("built host-only NSHTTPCookie");
        assert!(built_host.isHTTPOnly());
        assert!(built_host.isSecure());
        assert_eq!(built_host.name().to_string(), "__Host-1PLSID");
        assert_eq!(built_host.domain().to_string(), "accounts.google.com");

        let lsid_host = ImportedCookie {
            name: "LSID".into(),
            ..host_only
        };
        let built_lsid =
            super::imp::build_ns_cookie(&lsid_host).expect("built LSID host-only NSHTTPCookie");
        assert!(built_lsid.isHTTPOnly());
        assert_eq!(built_lsid.domain().to_string(), "accounts.google.com");
    }
}
