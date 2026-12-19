use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::modules::workspace::WorkspaceRegistry;

const WEB_ARTIFACT_EXTENSIONS: &[&str] = &["html", "htm", "svg", "pdf"];

/// Desktop Safari User-Agent sent on embedded browser webviews so Google Search,
/// YouTube, and modern web apps render desktop layouts instead of legacy fallbacks.
pub const SAFARI_MACOS_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.3 Safari/605.1.15";

const RESERVED_HOSTS: &[&str] = &[
    "asset.localhost",
    "tauri.localhost",
    "ipc.localhost",
    "terax-pty.localhost",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidatedTarget {
    Web(tauri::Url),
    Artifact {
        url: tauri::Url,
        file_path: PathBuf,
        read_root: PathBuf,
    },
}

/// Returns true for local web artifact extensions supported by "Open in Browser".
pub fn is_web_artifact_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            WEB_ARTIFACT_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

fn is_reserved_host(host: &str) -> bool {
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    RESERVED_HOSTS.iter().any(|reserved| *reserved == normalized)
}

pub fn validate_web_url(raw: &str) -> Result<tauri::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("browser URL is required".into());
    }
    let parsed = tauri::Url::parse(trimmed).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("unsupported URL scheme: {}", parsed.scheme()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URLs with embedded credentials are not allowed".into());
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or("browser URL requires a host")?;
    if is_reserved_host(host) {
        return Err(format!("reserved internal host is not allowed: {host}"));
    }
    Ok(parsed)
}

fn expand_home_path(raw: &str) -> std::borrow::Cow<'_, str> {
    let rest = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"));
    if let (Some(rest), Some(home)) = (rest, dirs::home_dir()) {
        return std::borrow::Cow::Owned(home.join(rest).to_string_lossy().into_owned());
    }
    if raw == "~" {
        if let Some(home) = dirs::home_dir() {
            return std::borrow::Cow::Owned(home.to_string_lossy().into_owned());
        }
    }
    std::borrow::Cow::Borrowed(raw)
}

pub fn validate_artifact_path(
    raw_path: &str,
    registry: &WorkspaceRegistry,
) -> Result<ValidatedTarget, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("invalid artifact file path".into());
    }
    let expanded = expand_home_path(trimmed);
    let canonical = std::fs::canonicalize(expanded.as_ref())
        .map_err(|e| format!("could not resolve artifact path: {e}"))?;
    if !canonical.is_file() {
        return Err("artifact path must point to a regular file".into());
    }
    if !is_web_artifact_path(&canonical) {
        return Err("only .html, .htm, .svg, and .pdf files can be opened as web artifacts".into());
    }
    if !registry.is_authorized(&canonical) {
        return Err(format!(
            "artifact is outside authorized workspaces: {}",
            canonical.display()
        ));
    }
    // Never grant filesystem root as a WKWebView read scope.
    let read_root = canonical
        .parent()
        .filter(|parent| parent.parent().is_some())
        .ok_or("artifact parent directory cannot be the filesystem root")?
        .to_path_buf();
    let url = tauri::Url::from_file_path(&canonical)
        .map_err(|()| "could not convert artifact path to file URL".to_owned())?;
    Ok(ValidatedTarget::Artifact {
        url,
        file_path: canonical,
        read_root,
    })
}

pub fn validate_target(raw: &str, registry: &WorkspaceRegistry) -> Result<ValidatedTarget, String> {
    let trimmed = raw.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("file://") {
        let parsed =
            tauri::Url::parse(trimmed).map_err(|e| format!("invalid file URL: {e}"))?;
        let path = parsed
            .to_file_path()
            .map_err(|()| "file URL must point to a local file path".to_owned())?;
        let path_str = path.to_string_lossy();
        let candidate = path_str
            .strip_prefix("/~/")
            .map(|rest| format!("~/{rest}"));
        return validate_artifact_path(candidate.as_deref().unwrap_or(&path_str), registry);
    }
    Ok(ValidatedTarget::Web(validate_web_url(trimmed)?))
}

/// Checks whether an in-page navigation triggered inside a child webview is permitted.
pub fn is_navigation_allowed(url: &tauri::Url, artifact_read_root: Option<&Path>) -> bool {
    let raw = url.as_str();
    if matches!(raw, "about:blank" | "about:srcdoc")
        || raw.starts_with("about:blank#")
        || raw.starts_with("about:blank?")
        || raw.starts_with("about:srcdoc#")
        || raw.starts_with("about:srcdoc?")
    {
        return true;
    }
    match url.scheme() {
        "http" | "https" => validate_web_url(raw).is_ok(),
        "blob" => validate_web_url(url.path()).is_ok(),
        "file" => {
            let Some(root) = artifact_read_root else {
                return false;
            };
            let Ok(path) = url.to_file_path() else {
                return false;
            };
            std::fs::canonicalize(path)
                .is_ok_and(|canonical| canonical.starts_with(root))
        }
        _ => false,
    }
}

/// Deterministic UUID identifier isolating Tetra browser storage per app bundle ID.
pub fn browser_data_store_id(app_identifier: &str) -> [u8; 16] {
    let mut hasher = Sha256::new();
    hasher.update(app_identifier.as_bytes());
    hasher.update(b":tetra-browser-profile-v1");
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

pub fn default_favicon_url(url: &tauri::Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str().filter(|h| !h.is_empty())?;
    match url.port() {
        Some(port) => Some(format!("{}://{host}:{port}/favicon.ico", url.scheme())),
        None => Some(format!("{}://{host}/favicon.ico", url.scheme())),
    }
}

/// Returns true when a popup/new-window request should open as an attached WKWebView
/// popup window preserving `window.opener` and `postMessage` (e.g. OAuth/checkout),
/// rather than being redirected to a standalone Tetra tab.
pub fn should_allow_popup(url: &tauri::Url, has_size: bool) -> bool {
    if url.as_str() == "about:blank" {
        return true;
    }
    if validate_web_url(url.as_str()).is_err() {
        return false;
    }
    if has_size {
        return true;
    }
    let host = url
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    let path = url.path().to_ascii_lowercase();

    let auth_host_prefix = ["accounts.", "auth.", "login.", "signin.", "oauth.", "sso.", "id."]
        .iter()
        .any(|prefix| host.starts_with(prefix));
    if auth_host_prefix
        || host == "appleid.apple.com"
        || host == "checkout.stripe.com"
        || (host == "github.com" && (path.starts_with("/login") || path.starts_with("/sessions")))
        || (host.ends_with(".paypal.com") && (path.contains("/checkout") || path.contains("/signin")))
    {
        return true;
    }

    [
        "/oauth",
        "/authorize",
        "/auth/",
        "/signin",
        "/sign-in",
        "/login",
        "/sso",
        "/saml",
        "/oidc",
        "/checkout",
    ]
    .iter()
    .any(|needle| path.contains(needle))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PopupOpenDisposition {
    /// Reject unsafe schemes/hosts (`javascript:`, `data:`, `file:`, reserved `*.localhost`).
    Deny,
    /// Attach a related `WKWebView` using WebKit's `WKWebViewConfiguration` as an inner sub-tab
    /// so `window.opener`, WebRTC Messenger calling, `about:blank` handoffs, and `window.close()` work.
    RelatedSubTab,
    /// Plain `<a target="_blank">` link click without popup features: open as a fresh Tauri child webview sub-tab.
    StandaloneSubTab(tauri::Url),
}

/// Classifies how a popup or `target="_blank"` request should open inside the active browser window.
/// In WebKit `WKNavigationType`, `0` is `LinkActivated`, `1` is `FormSubmitted`, and `-1` is `Other`
/// (which includes programmatic `window.open(...)` calls such as Messenger calls and OAuth popups).
pub fn classify_new_window_request(
    raw_url: &str,
    navigation_type: isize,
    has_window_features: bool,
) -> PopupOpenDisposition {
    let trimmed = raw_url.trim();
    if trimmed.is_empty()
        || trimmed == "about:blank"
        || trimmed.starts_with("about:blank#")
        || trimmed.starts_with("about:blank?")
    {
        return PopupOpenDisposition::RelatedSubTab;
    }
    let Ok(parsed) = validate_web_url(trimmed) else {
        return PopupOpenDisposition::Deny;
    };
    if navigation_type != 0 || has_window_features || should_allow_popup(&parsed, has_window_features)
    {
        PopupOpenDisposition::RelatedSubTab
    } else {
        PopupOpenDisposition::StandaloneSubTab(parsed)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{
        PopupOpenDisposition, SAFARI_MACOS_USER_AGENT, ValidatedTarget, browser_data_store_id,
        classify_new_window_request, default_favicon_url, is_navigation_allowed,
        is_web_artifact_path, should_allow_popup, validate_artifact_path, validate_target,
        validate_web_url,
    };
    use crate::modules::workspace::WorkspaceRegistry;

    #[test]
    fn web_url_validation_allows_http_and_https_only() {
        assert!(validate_web_url("https://example.com/docs?q=1#top").is_ok());
        assert!(validate_web_url("http://localhost:5173/").is_ok());
        assert!(validate_web_url("http://127.0.0.1:3000").is_ok());

        for bad in [
            "",
            "   ",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
            "tauri://localhost/index.html",
            "asset://localhost/file.png",
            "https://user:pass@example.com",
            "https://user@example.com",
            "https://tauri.localhost/secret",
            "http://asset.localhost./foo",
            "http://ipc.localhost/call",
            "http://terax-pty.localhost/1",
        ] {
            assert!(validate_web_url(bad).is_err(), "expected rejection for {bad}");
        }
    }

    #[test]
    fn web_artifact_extension_check_is_case_insensitive() {
        for ok in ["index.html", "report.HTM", "diagram.Svg", "spec.PDF"] {
            assert!(is_web_artifact_path(Path::new(ok)), "{ok}");
        }
        for no in ["main.rs", "notes.md", "image.png", "noext", ""] {
            assert!(!is_web_artifact_path(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn artifact_validation_requires_authorized_workspace_and_allowed_extension() {
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("site");
        fs::create_dir_all(&nested).unwrap();
        let html = nested.join("index.html");
        let txt = nested.join("notes.txt");
        fs::write(&html, "<h1>Hello</h1>").unwrap();
        fs::write(&txt, "plain").unwrap();

        let outside_dir = TempDir::new().unwrap();
        let outside_html = outside_dir.path().join("secret.html");
        fs::write(&outside_html, "<h1>Secret</h1>").unwrap();

        let registry = WorkspaceRegistry::default();
        registry.authorize(dir.path()).unwrap();

        let validated = validate_artifact_path(&html.to_string_lossy(), &registry).unwrap();
        match validated {
            ValidatedTarget::Artifact {
                file_path,
                read_root,
                ..
            } => {
                assert_eq!(file_path, fs::canonicalize(&html).unwrap());
                assert_eq!(read_root, fs::canonicalize(&nested).unwrap());
            }
            ValidatedTarget::Web(_) => panic!("expected artifact target"),
        }

        assert!(validate_artifact_path(&txt.to_string_lossy(), &registry).is_err());
        assert!(validate_artifact_path(&outside_html.to_string_lossy(), &registry).is_err());

        let file_url = tauri::Url::from_file_path(&html).unwrap();
        assert!(matches!(
            validate_target(file_url.as_str(), &registry).unwrap(),
            ValidatedTarget::Artifact { .. }
        ));
    }

    #[test]
    fn expand_home_path_handles_tilde_prefixes_safely() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(
            super::expand_home_path("~/docs/index.html").as_ref(),
            home.join("docs/index.html").to_string_lossy().as_ref()
        );
        assert_eq!(
            super::expand_home_path("/abs/path.html").as_ref(),
            "/abs/path.html"
        );
    }

    #[test]
    fn navigation_policy_scopes_file_urls_to_artifact_parent_directory() {
        let dir = TempDir::new().unwrap();
        let allowed_root = dir.path().join("dist");
        let sibling_dir = dir.path().join("other");
        fs::create_dir_all(&allowed_root).unwrap();
        fs::create_dir_all(&sibling_dir).unwrap();
        let asset_js = allowed_root.join("app.js");
        let outside_html = sibling_dir.join("escape.html");
        fs::write(&asset_js, "console.log(1)").unwrap();
        fs::write(&outside_html, "<h1>No</h1>").unwrap();
        let canon_root = fs::canonicalize(&allowed_root).unwrap();

        assert!(is_navigation_allowed(
            &tauri::Url::parse("about:blank").unwrap(),
            None
        ));
        assert!(is_navigation_allowed(
            &tauri::Url::parse("about:srcdoc").unwrap(),
            None
        ));
        assert!(is_navigation_allowed(
            &tauri::Url::parse("blob:https://accounts.google.com/abc-123").unwrap(),
            None
        ));
        assert!(!is_navigation_allowed(
            &tauri::Url::parse("blob:https://tauri.localhost/abc-123").unwrap(),
            None
        ));
        assert!(!is_navigation_allowed(
            &tauri::Url::parse("data:text/html,<h1>hi</h1>").unwrap(),
            None
        ));
        assert!(is_navigation_allowed(
            &tauri::Url::parse("https://example.com").unwrap(),
            None
        ));
        assert!(!is_navigation_allowed(
            &tauri::Url::parse("javascript:alert(1)").unwrap(),
            Some(&canon_root)
        ));
        assert!(!is_navigation_allowed(
            &tauri::Url::from_file_path(&asset_js).unwrap(),
            None
        ));
        assert!(is_navigation_allowed(
            &tauri::Url::from_file_path(&asset_js).unwrap(),
            Some(&canon_root)
        ));
        assert!(!is_navigation_allowed(
            &tauri::Url::from_file_path(&outside_html).unwrap(),
            Some(&canon_root)
        ));
    }

    #[test]
    fn data_store_ids_and_favicons_are_deterministic_and_isolated() {
        let prod = browser_data_store_id("app.tetra.desktop");
        let dev = browser_data_store_id("app.tetra.dev");
        assert_eq!(prod, browser_data_store_id("app.tetra.desktop"));
        assert_ne!(prod, dev);
        assert_eq!(prod[6] >> 4, 4);
        assert_eq!(prod[8] >> 6, 2);

        assert_eq!(
            default_favicon_url(&tauri::Url::parse("https://example.com/a/b").unwrap()).as_deref(),
            Some("https://example.com/favicon.ico")
        );
        assert_eq!(
            default_favicon_url(&tauri::Url::parse("http://localhost:5173/app").unwrap())
                .as_deref(),
            Some("http://localhost:5173/favicon.ico")
        );
        assert_eq!(
            default_favicon_url(&tauri::Url::parse("file:///tmp/index.html").unwrap()),
            None
        );
    }

    #[test]
    fn safari_user_agent_and_popup_policy_handle_oauth_and_blank_tabs() {
        assert!(SAFARI_MACOS_USER_AGENT.contains("Macintosh"));
        assert!(SAFARI_MACOS_USER_AGENT.contains("Version/"));
        assert!(SAFARI_MACOS_USER_AGENT.contains("Safari/"));

        assert!(should_allow_popup(
            &tauri::Url::parse("about:blank").unwrap(),
            false
        ));
        assert!(should_allow_popup(
            &tauri::Url::parse("https://example.com/share").unwrap(),
            true
        ));
        assert!(should_allow_popup(
            &tauri::Url::parse("https://auth.example.com/callback").unwrap(),
            false
        ));
        assert!(should_allow_popup(
            &tauri::Url::parse("https://github.com/login/oauth/authorize").unwrap(),
            false
        ));
        assert!(should_allow_popup(
            &tauri::Url::parse("https://checkout.stripe.com/c/pay/cs_test").unwrap(),
            false
        ));
        assert!(!should_allow_popup(
            &tauri::Url::parse("https://example.com/docs/getting-started").unwrap(),
            false
        ));
        assert!(!should_allow_popup(
            &tauri::Url::parse("javascript:alert(1)").unwrap(),
            true
        ));
        assert!(!should_allow_popup(
            &tauri::Url::parse("https://tauri.localhost/internal").unwrap(),
            true
        ));
    }

    #[test]
    fn classifies_popups_and_blank_links_for_in_window_subtabs() {
        // Programmatic window.open() (navigation_type = -1), e.g. Messenger group/audio call popup.
        assert_eq!(
            classify_new_window_request("https://www.messenger.com/groupcall/room-1", -1, true),
            PopupOpenDisposition::RelatedSubTab
        );
        assert_eq!(
            classify_new_window_request("https://www.messenger.com/groupcall/room-1", -1, false),
            PopupOpenDisposition::RelatedSubTab
        );
        // Empty / about:blank opener-written popups.
        assert_eq!(
            classify_new_window_request("", -1, false),
            PopupOpenDisposition::RelatedSubTab
        );
        assert_eq!(
            classify_new_window_request("about:blank", -1, false),
            PopupOpenDisposition::RelatedSubTab
        );
        // Plain <a target="_blank"> link click (navigation_type = 0, no popup features).
        assert_eq!(
            classify_new_window_request("https://docs.rs/tauri/latest", 0, false),
            PopupOpenDisposition::StandaloneSubTab(
                tauri::Url::parse("https://docs.rs/tauri/latest").unwrap()
            )
        );
        // OAuth <a target="_blank"> keeps RelatedSubTab when auth policy matches.
        assert_eq!(
            classify_new_window_request("https://accounts.google.com/o/oauth2/auth", 0, false),
            PopupOpenDisposition::RelatedSubTab
        );
        // Unsafe URLs are always denied.
        assert_eq!(
            classify_new_window_request("javascript:alert(1)", -1, true),
            PopupOpenDisposition::Deny
        );
        assert_eq!(
            classify_new_window_request("file:///etc/passwd", 0, false),
            PopupOpenDisposition::Deny
        );
        assert_eq!(
            classify_new_window_request("http://tauri.localhost/secret", -1, true),
            PopupOpenDisposition::Deny
        );
    }
}
