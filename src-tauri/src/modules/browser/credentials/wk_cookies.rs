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
    pub same_site: Option<String>,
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

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{AnyThread, msg_send, sel};
    use objc2_foundation::{
        NSDate, NSDictionary, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires,
        NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookiePropertyKey, NSHTTPCookieSameSiteLax,
        NSHTTPCookieSameSitePolicy, NSHTTPCookieSameSiteStrict, NSHTTPCookieSecure,
        NSHTTPCookieValue, NSString, NSUUID,
    };
    use tauri::AppHandle;
    use tokio::sync::oneshot;

    use super::{ImportedCookie, browser_data_store_id, uuid_string_from_bytes};

    fn as_any_object(obj: &NSString) -> &AnyObject {
        // SAFETY: `NSString` inherits from `NSObject`, whose layout starts with `AnyObject`.
        unsafe { &*(obj as *const NSString).cast::<AnyObject>() }
    }

    fn date_as_any_object(obj: &NSDate) -> &AnyObject {
        // SAFETY: `NSDate` inherits from `NSObject`, whose layout starts with `AnyObject`.
        unsafe { &*(obj as *const NSDate).cast::<AnyObject>() }
    }

    fn build_ns_cookie(cookie: &ImportedCookie) -> Option<Retained<NSHTTPCookie>> {
        if cookie.name.is_empty() || cookie.host.trim().is_empty() {
            return None;
        }
        let path = if cookie.path.is_empty() {
            "/"
        } else {
            cookie.path.as_str()
        };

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
    use super::uuid_string_from_bytes;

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
}
