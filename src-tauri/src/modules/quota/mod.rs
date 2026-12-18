pub mod credentials;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MAX_PERCENT: f64 = 999.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ProviderQuotaStatus {
    Ok,
    DetectedNoApi,
    NotLoggedIn,
    AuthExpired,
    ApiKeyOnly,
    RateLimited,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    pub used_percent: f64,
    pub resets_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QuotaCredits {
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub balance: Option<f64>,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuota {
    pub id: String,
    pub name: String,
    pub detected: bool,
    pub live_supported: bool,
    pub status: ProviderQuotaStatus,
    pub plan: Option<String>,
    pub windows: Vec<QuotaWindow>,
    pub credits: Option<QuotaCredits>,
    pub stale: bool,
    pub message: Option<String>,
    pub updated_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub providers: Vec<ProviderQuota>,
    pub fetched_at_ms: i64,
}

/// Normalizes an API percentage value into `[0.0, 999.0]`.
pub fn sanitize_percent(raw: f64) -> f64 {
    if !raw.is_finite() || raw < 0.0 {
        0.0
    } else {
        raw.min(MAX_PERCENT)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub binaries: &'static [&'static str],
    pub live_supported: bool,
}

pub const PROVIDER_SPECS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "claude",
        name: "Claude Code",
        binaries: &["claude"],
        live_supported: true,
    },
    ProviderSpec {
        id: "codex",
        name: "Codex",
        binaries: &["codex"],
        live_supported: true,
    },
    ProviderSpec {
        id: "gemini",
        name: "Gemini",
        binaries: &["gemini"],
        live_supported: false,
    },
    ProviderSpec {
        id: "agy",
        name: "Antigravity",
        binaries: &["agy", "antigravity"],
        live_supported: false,
    },
    ProviderSpec {
        id: "cursor",
        name: "Cursor",
        binaries: &["cursor-agent", "agent"],
        live_supported: false,
    },
    ProviderSpec {
        id: "opencode",
        name: "OpenCode",
        binaries: &["opencode"],
        live_supported: false,
    },
    ProviderSpec {
        id: "qwen",
        name: "Qwen",
        binaries: &["qwen"],
        live_supported: false,
    },
    ProviderSpec {
        id: "copilot",
        name: "Copilot",
        binaries: &["copilot", "github-copilot-cli"],
        live_supported: false,
    },
];

/// Builds an ordered, deduplicated list of directories to scan for agent CLIs.
/// Standard user-local directories are included so GUI launches without login shell
/// PATH initialization still detect installed binaries.
pub fn build_search_dirs(path_env: Option<&OsStr>, home_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
            dirs.push(dir);
        }
    };

    if let Some(raw_path) = path_env {
        for entry in std::env::split_paths(raw_path) {
            push(entry);
        }
    }

    if let Some(home) = home_dir {
        push(home.join(".local/bin"));
        push(home.join(".npm-global/bin"));
        push(home.join(".opencode/bin"));
        push(home.join(".cargo/bin"));
        push(home.join(".bun/bin"));
        push(home.join(".volta/bin"));
        #[cfg(target_os = "macos")]
        push(home.join("Library/pnpm"));
        #[cfg(all(unix, not(target_os = "macos")))]
        push(home.join(".local/share/pnpm"));
    }

    #[cfg(unix)]
    {
        for sys in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
            push(PathBuf::from(sys));
        }
    }

    dirs
}

/// Resolves an executable binary inside `dirs`, verifying executable permissions on Unix.
pub fn find_binary_in_dirs(bin: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    if bin.trim().is_empty() || bin.contains('/') || bin.contains('\\') {
        return None;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        for dir in dirs {
            let candidate = dir.join(bin);
            let Ok(meta) = std::fs::metadata(&candidate) else {
                continue;
            };
            if meta.is_file() && (meta.permissions().mode() & 0o111 != 0) {
                return Some(candidate);
            }
        }
        None
    }

    #[cfg(windows)]
    {
        for dir in dirs {
            for ext in ["", ".exe", ".cmd", ".bat", ".com"] {
                let candidate = dir.join(format!("{bin}{ext}"));
                if std::fs::metadata(&candidate).is_ok_and(|meta| meta.is_file()) {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

/// Detects whether each known provider CLI binary exists in `dirs`.
pub fn detect_installed_providers_in(dirs: &[PathBuf]) -> Vec<(&'static ProviderSpec, bool)> {
    PROVIDER_SPECS
        .iter()
        .map(|spec| {
            let found = spec
                .binaries
                .iter()
                .any(|bin| find_binary_in_dirs(bin, dirs).is_some());
            (spec, found)
        })
        .collect()
}

/// Detects installed provider CLIs on the host machine using PATH plus standard user bins.
pub fn detect_installed_providers() -> Vec<(&'static ProviderSpec, bool)> {
    let path_env = std::env::var_os("PATH");
    let home = dirs::home_dir();
    let dirs = build_search_dirs(path_env.as_deref(), home.as_deref());
    detect_installed_providers_in(&dirs)
}
