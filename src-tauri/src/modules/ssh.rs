use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

const SSH_STORE: &str = "terax-ssh-hosts.json";
const HOSTS_KEY: &str = "hosts";
const MAX_HOSTS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SshHostEntry {
    pub id: String,
    pub label: String,
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub remote_cwd: Option<String>,
    pub source: String,
}

fn has_unsafe_ssh_chars(value: &str) -> bool {
    value.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(
                c,
                ';' | '&'
                    | '|'
                    | '`'
                    | '$'
                    | '\''
                    | '"'
                    | '\\'
                    | '('
                    | ')'
                    | '<'
                    | '>'
                    | '{'
                    | '}'
                    | '*'
                    | '?'
            )
    })
}

pub fn validate_ssh_target(
    host: &str,
    user: Option<&str>,
    port: Option<u16>,
) -> Result<(), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("SSH host cannot be empty".into());
    }
    if host.starts_with('-') {
        return Err("SSH host cannot start with '-'".into());
    }
    if has_unsafe_ssh_chars(host) {
        return Err(format!("SSH host `{host}` contains disallowed characters"));
    }
    if let Some(user) = user.map(str::trim).filter(|s| !s.is_empty()) {
        if user.starts_with('-') {
            return Err("SSH username cannot start with '-'".into());
        }
        if has_unsafe_ssh_chars(user) || user.contains('@') {
            return Err(format!(
                "SSH username `{user}` contains disallowed characters"
            ));
        }
    }
    if port == Some(0) {
        return Err("SSH port must be between 1 and 65535".into());
    }
    Ok(())
}

fn strip_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let trimmed = strip_comment(line).trim();
    if trimmed.is_empty() {
        return None;
    }
    let sep = trimmed.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = trimmed[..sep].trim();
    let rest = trimmed[sep..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    let value = rest.trim().trim_matches('"');
    (!key.is_empty() && !value.is_empty()).then_some((key, value))
}

#[derive(Default)]
struct PendingBlock {
    aliases: Vec<String>,
    user: Option<String>,
    port: Option<u16>,
    hostname: Option<String>,
}

impl PendingBlock {
    fn flush(self, out: &mut Vec<SshHostEntry>) {
        for alias in self.aliases {
            if alias.is_empty()
                || alias.contains('*')
                || alias.contains('?')
                || alias.starts_with('!')
                || validate_ssh_target(&alias, self.user.as_deref(), self.port).is_err()
            {
                continue;
            }
            let label = match &self.hostname {
                Some(hn) if hn != &alias => format!("{alias} ({hn})"),
                _ => alias.clone(),
            };
            out.push(SshHostEntry {
                id: format!("config:{alias}"),
                label,
                host: alias,
                user: self.user.clone(),
                port: self.port,
                remote_cwd: None,
                source: "config".into(),
            });
        }
    }
}

pub fn parse_ssh_config_str(content: &str) -> Vec<SshHostEntry> {
    let mut entries = Vec::new();
    let mut current: Option<PendingBlock> = None;

    for raw_line in content.lines() {
        let Some((key, value)) = split_directive(raw_line) else {
            continue;
        };
        if key.eq_ignore_ascii_case("Match") {
            if let Some(block) = current.take() {
                block.flush(&mut entries);
            }
            continue;
        }
        if key.eq_ignore_ascii_case("Host") {
            if let Some(block) = current.take() {
                block.flush(&mut entries);
            }
            let aliases = value
                .split_whitespace()
                .map(|part| part.trim_matches('"').to_owned())
                .collect();
            current = Some(PendingBlock {
                aliases,
                ..Default::default()
            });
            continue;
        }
        let Some(block) = current.as_mut() else {
            continue;
        };
        if key.eq_ignore_ascii_case("User") && block.user.is_none() {
            block.user = Some(value.to_owned());
        } else if key.eq_ignore_ascii_case("HostName") && block.hostname.is_none() {
            block.hostname = Some(value.to_owned());
        } else if key.eq_ignore_ascii_case("Port") && block.port.is_none() {
            if let Ok(port) = value.parse::<u16>() {
                if port > 0 {
                    block.port = Some(port);
                }
            }
        }
    }
    if let Some(block) = current {
        block.flush(&mut entries);
    }
    entries
}

pub fn discover_ssh_config_hosts() -> Vec<SshHostEntry> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let ssh_dir = home.join(".ssh");
    let config_path = ssh_dir.join("config");
    let Ok(content) = std::fs::read_to_string(&config_path) else {
        return Vec::new();
    };
    let mut entries = parse_ssh_config_str(&content);
    // Parse one level of Include directives relative to ~/.ssh without loops.
    for raw_line in content.lines() {
        let Some((key, value)) = split_directive(raw_line) else {
            continue;
        };
        if !key.eq_ignore_ascii_case("Include") {
            continue;
        }
        for pattern in value.split_whitespace() {
            if let Some(path) = expand_include_path(&ssh_dir, pattern) {
                if let Ok(included) = std::fs::read_to_string(path) {
                    entries.extend(parse_ssh_config_str(&included));
                }
            }
        }
    }
    dedupe_hosts(entries)
}

fn expand_include_path(ssh_dir: &Path, raw: &str) -> Option<PathBuf> {
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        dirs::home_dir()?.join(rest)
    } else {
        let candidate = Path::new(raw);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            ssh_dir.join(candidate)
        }
    };
    path.is_file().then_some(path)
}

fn dedupe_hosts(entries: Vec<SshHostEntry>) -> Vec<SshHostEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        if seen.insert((entry.host.clone(), entry.user.clone(), entry.port)) {
            out.push(entry);
            if out.len() >= MAX_HOSTS {
                break;
            }
        }
    }
    out
}

fn load_saved_hosts(app: &AppHandle) -> Result<Vec<SshHostEntry>, String> {
    let store = app.store(SSH_STORE).map_err(|error| error.to_string())?;
    match store.get(HOSTS_KEY) {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value).map_err(|error| error.to_string()),
    }
}

fn write_saved_hosts(app: &AppHandle, hosts: &[SshHostEntry]) -> Result<(), String> {
    let store = app.store(SSH_STORE).map_err(|error| error.to_string())?;
    let serialized = serde_json::to_value(hosts).map_err(|error| error.to_string())?;
    store.set(HOSTS_KEY, serialized);
    store.save().map_err(|error| error.to_string())
}

fn merge_hosts(saved: Vec<SshHostEntry>, discovered: Vec<SshHostEntry>) -> Vec<SshHostEntry> {
    let mut combined = saved;
    combined.extend(discovered);
    dedupe_hosts(combined)
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(run)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
#[specta::specta]
pub async fn ssh_list_hosts(app: AppHandle) -> Result<Vec<SshHostEntry>, String> {
    blocking(move || {
        let saved = load_saved_hosts(&app)?;
        let discovered = discover_ssh_config_hosts();
        Ok(merge_hosts(saved, discovered))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn ssh_save_host(
    app: AppHandle,
    mut entry: SshHostEntry,
) -> Result<Vec<SshHostEntry>, String> {
    entry.host = entry.host.trim().to_owned();
    entry.user = entry
        .user
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty());
    entry.remote_cwd = entry
        .remote_cwd
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty());
    entry.label = if entry.label.trim().is_empty() {
        match &entry.user {
            Some(user) => format!("{user}@{}", entry.host),
            None => entry.host.clone(),
        }
    } else {
        entry.label.trim().to_owned()
    };
    entry.source = "saved".into();
    validate_ssh_target(&entry.host, entry.user.as_deref(), entry.port)?;
    if entry.id.trim().is_empty() {
        entry.id = format!(
            "saved:{}:{}:{}",
            entry.user.as_deref().unwrap_or(""),
            entry.host,
            entry.port.unwrap_or(22)
        );
    }

    blocking(move || {
        let mut saved = load_saved_hosts(&app)?;
        if let Some(pos) = saved.iter().position(|item| item.id == entry.id) {
            saved[pos] = entry;
        } else {
            saved.push(entry);
        }
        write_saved_hosts(&app, &saved)?;
        let discovered = discover_ssh_config_hosts();
        Ok(merge_hosts(saved, discovered))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn ssh_delete_host(app: AppHandle, id: String) -> Result<Vec<SshHostEntry>, String> {
    blocking(move || {
        let mut saved = load_saved_hosts(&app)?;
        saved.retain(|item| item.id != id);
        write_saved_hosts(&app, &saved)?;
        let discovered = discover_ssh_config_hosts();
        Ok(merge_hosts(saved, discovered))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ssh_config_extracts_hosts_and_skips_wildcards() {
        let config = r#"
# Top comment
Host prod
  HostName 203.0.113.10
  User deploy
  Port 2222

Host staging qa
  User ci # inline comment
  Port 2200

Host *
  ServerAliveInterval 60
  User ignored
"#;
        let hosts = parse_ssh_config_str(config);
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].host, "prod");
        assert_eq!(hosts[0].label, "prod (203.0.113.10)");
        assert_eq!(hosts[0].user.as_deref(), Some("deploy"));
        assert_eq!(hosts[0].port, Some(2222));
        assert_eq!(hosts[0].source, "config");

        assert_eq!(hosts[1].host, "staging");
        assert_eq!(hosts[1].user.as_deref(), Some("ci"));
        assert_eq!(hosts[1].port, Some(2200));

        assert_eq!(hosts[2].host, "qa");
    }

    #[test]
    fn validate_ssh_target_blocks_option_injection_and_metacharacters() {
        assert!(validate_ssh_target("prod.example.com", Some("ubuntu"), Some(22)).is_ok());
        assert!(validate_ssh_target("-oProxyCommand=sh", None, None).is_err());
        assert!(validate_ssh_target("example.com", Some("-baduser"), None).is_err());
        assert!(validate_ssh_target("example.com;rm -rf /", None, None).is_err());
        assert!(validate_ssh_target("   ", None, None).is_err());
        assert!(validate_ssh_target("example.com", None, Some(0)).is_err());
    }
}
