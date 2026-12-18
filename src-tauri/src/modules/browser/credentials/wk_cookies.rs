//! Inject imported browser cookies into Terux's isolated macOS `WKWebsiteDataStore`.

use serde::{Deserialize, Serialize};

use crate::modules::browser::policy::browser_data_store_id;

/// Cookie payload normalized from a system browser database for injection into
/// Terux's embedded browser `WKHTTPCookieStore`.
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

/// Build an RFC 6265 `Set-Cookie` header value so Cocoa's cookie parser preserves
/// `HttpOnly`, `Secure`, `SameSite`, domain scope, and expiration faithfully.
pub fn format_set_cookie_header(cookie: &ImportedCookie, now_unix: i64) -> Option<String> {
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

    let path = if cookie.path.is_empty() {
        "/"
    } else {
        cookie.path.as_str()
    };
    let mut header = format!("{}={}; Path={path}", cookie.name, cookie.value);

    // Emit Domain only for explicit domain-scoped cookies (e.g. `.example.com` or registrable hosts),
    // preserving exact leading dot semantics while letting host-only IP cookies bind cleanly.
    let bare_host = trimmed_host.trim_start_matches('.');
    if !bare_host.is_empty() && bare_host.parse::<std::net::IpAddr>().is_err() {
        header.push_str("; Domain=");
        header.push_str(trimmed_host);
    }

    if let Some(expires) = cookie.expires_unix {
        if expires > now_unix {
            let max_age = expires.saturating_sub(now_unix);
            header.push_str(&format!("; Max-Age={max_age}"));
        }
    }
    if cookie.secure {
        header.push_str("; Secure");
    }
    if cookie.http_only {
        header.push_str("; HttpOnly");
    }
    if let Some(policy) = cookie.same_site.as_deref() {
        match policy.to_ascii_lowercase().as_str() {
            "strict" => header.push_str("; SameSite=Strict"),
            "lax" => header.push_str("; SameSite=Lax"),
            "none" if cookie.secure => header.push_str("; SameSite=None"),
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
    use std::panic::AssertUnwindSafe;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{AnyThread, msg_send, sel};
    use objc2_foundation::{
        NSDate, NSDictionary, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires,
        NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookiePropertyKey, NSHTTPCookieSameSiteLax,
        NSHTTPCookieSameSitePolicy, NSHTTPCookieSameSiteStrict, NSHTTPCookieSecure,
        NSHTTPCookieValue, NSString, NSURL, NSUUID,
    };
    use tauri::AppHandle;
    use tokio::sync::oneshot;

    use super::{
        ImportedCookie, browser_data_store_id, format_set_cookie_header, uuid_string_from_bytes,
    };

    fn as_any_object(obj: &NSString) -> &AnyObject {
        // SAFETY: `NSString` inherits from `NSObject`, whose layout starts with `AnyObject`.
        unsafe { &*(obj as *const NSString).cast::<AnyObject>() }
    }

    fn date_as_any_object(obj: &NSDate) -> &AnyObject {
        // SAFETY: `NSDate` inherits from `NSObject`, whose layout starts with `AnyObject`.
        unsafe { &*(obj as *const NSDate).cast::<AnyObject>() }
    }

    pub(super) fn build_ns_cookie(cookie: &ImportedCookie) -> Option<Retained<NSHTTPCookie>> {
        if cookie.name.is_empty() || cookie.host.trim().is_empty() {
            return None;
        }
        let path = if cookie.path.is_empty() {
            "/"
        } else {
            cookie.path.as_str()
        };

        // Try RFC 6265 `Set-Cookie` parsing first so HttpOnly and SameSite=None are preserved.
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some(header_val) = format_set_cookie_header(cookie, now_unix) {
            let bare_host = cookie.host.trim().trim_start_matches('.');
            if !bare_host.is_empty() {
                let scheme = if cookie.secure { "https" } else { "http" };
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
                    let parsed = NSHTTPCookie::cookiesWithResponseHeaderFields_forURL(&headers, &ns_url);
                    if let Some(first) = parsed.firstObject() {
                        return Some(first);
                    }
                }
            }
        }

        let ns_name = NSString::from_str(&cookie.name);
        let ns_value = NSString::from_str(&cookie.value);
        let ns_domain = NSString::from_str(cookie.host.trim());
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
                NSHTTPCookieDomain,
                NSHTTPCookiePath,
            ];
            let mut vals: Vec<&AnyObject> = vec![
                as_any_object(&ns_name),
                as_any_object(&ns_value),
                as_any_object(&ns_domain),
                as_any_object(&ns_path),
            ];

            if cookie.secure {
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

    pub async fn inject_cookies(
        app: &AppHandle,
        cookies: Vec<ImportedCookie>,
    ) -> Result<usize, String> {
        if cookies.is_empty() {
            return Ok(0);
        }

        let uuid_str = uuid_string_from_bytes(browser_data_store_id(&app.config().identifier));
        let (tx, rx) = oneshot::channel::<Result<usize, String>>();
        let tx_cell = RefCell::new(Some(tx));

        app.run_on_main_thread(move || {
            let outcome = objc2::exception::catch(AssertUnwindSafe(|| -> Result<Vec<Retained<NSHTTPCookie>>, String> {
                let built: Vec<Retained<NSHTTPCookie>> =
                    cookies.iter().filter_map(build_ns_cookie).collect();
                Ok(built)
            }));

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
                        let _ = tx.send(Err(format!("Objective-C exception building cookies: {exc:?}")));
                    }
                    return;
                }
            };

            let store_lookup = objc2::exception::catch(AssertUnwindSafe(|| -> Result<Retained<AnyObject>, String> {
                let cls = AnyClass::get(c"WKWebsiteDataStore")
                    .ok_or_else(|| "WKWebsiteDataStore class unavailable".to_string())?;
                // SAFETY: Calling standard Cocoa class methods on the main thread.
                unsafe {
                    let supports_id: Bool = msg_send![cls, respondsToSelector: sel!(dataStoreForIdentifier:)];
                    let data_store: *mut AnyObject = if supports_id.as_bool() {
                        let ns_uuid_str = NSString::from_str(&uuid_str);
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
                    NonNull::new(cookie_store)
                        .and_then(|ptr| Retained::retain(ptr.as_ptr()))
                        .ok_or_else(|| "WKHTTPCookieStore returned nil".to_string())
                }
            }));

            let cookie_store = match store_lookup {
                Ok(Ok(cs)) => cs,
                Ok(Err(err)) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(err));
                    }
                    return;
                }
                Err(exc) => {
                    if let Some(tx) = tx_cell.borrow_mut().take() {
                        let _ = tx.send(Err(format!("Objective-C exception acquiring WKHTTPCookieStore: {exc:?}")));
                    }
                    return;
                }
            };

            let total = ns_cookies.len();
            let remaining = Rc::new(Cell::new(total));
            let shared_tx = Rc::new(tx_cell);

            for cookie in &ns_cookies {
                let remaining_cb = Rc::clone(&remaining);
                let shared_tx_cb = Rc::clone(&shared_tx);
                let block = RcBlock::new(move || {
                    let left = remaining_cb.get().saturating_sub(1);
                    remaining_cb.set(left);
                    if left == 0 {
                        if let Some(tx) = shared_tx_cb.borrow_mut().take() {
                            let _ = tx.send(Ok(total));
                        }
                    }
                });
                let set_res = objc2::exception::catch(AssertUnwindSafe(|| {
                    // SAFETY: `cookie_store` is a valid WKHTTPCookieStore, `cookie` is a valid
                    // `NSHTTPCookie`, and `block` is an `RcBlock<dyn Fn()>`.
                    unsafe {
                        let _: () = msg_send![
                            &*cookie_store,
                            setCookie: &**cookie,
                            completionHandler: &*block
                        ];
                    }
                }));
                if let Err(exc) = set_res {
                    if let Some(tx) = shared_tx.borrow_mut().take() {
                        let _ = tx.send(Err(format!("Objective-C exception setting cookie: {exc:?}")));
                    }
                    return;
                }
            }
        })
        .map_err(|err| format!("failed to dispatch cookie injection to main thread: {err}"))?;

        rx.await
            .map_err(|_| "cookie injection channel closed unexpectedly".to_string())?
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
}

pub use imp::inject_cookies;

#[cfg(test)]
mod tests {
    use super::{ImportedCookie, format_set_cookie_header, uuid_string_from_bytes};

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
    fn set_cookie_header_preserves_http_only_secure_and_same_site() {
        let cookie = ImportedCookie {
            host: ".google.com".into(),
            name: "SID".into(),
            value: "abc123".into(),
            path: "/".into(),
            expires_unix: Some(2_000_000_500),
            secure: true,
            http_only: true,
            same_site: Some("none".into()),
        };
        let header = format_set_cookie_header(&cookie, 2_000_000_000).expect("header");
        assert!(header.contains("SID=abc123; Path=/; Domain=.google.com"));
        assert!(header.contains("; Max-Age=500"));
        assert!(header.contains("; Secure; HttpOnly; SameSite=None"));

        let insecure_none = ImportedCookie {
            secure: false,
            http_only: false,
            same_site: Some("none".into()),
            ..cookie.clone()
        };
        let header2 = format_set_cookie_header(&insecure_none, 2_000_000_000).expect("header2");
        assert!(!header2.contains("SameSite=None"));

        let injected = ImportedCookie {
            value: "bad\r\nSet-Cookie: evil=1".into(),
            ..cookie
        };
        assert!(format_set_cookie_header(&injected, 2_000_000_000).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ns_http_cookie_builder_preserves_http_only_flag() {
        let cookie = ImportedCookie {
            host: ".github.com".into(),
            name: "user_session".into(),
            value: "secret_tok".into(),
            path: "/".into(),
            expires_unix: Some(4_000_000_000),
            secure: true,
            http_only: true,
            same_site: Some("lax".into()),
        };
        let built = super::imp::build_ns_cookie(&cookie).expect("built NSHTTPCookie");
        assert!(built.isHTTPOnly());
        assert!(built.isSecure());
        assert_eq!(built.name().to_string(), "user_session");
        assert_eq!(built.domain().to_string(), ".github.com");
    }
}
