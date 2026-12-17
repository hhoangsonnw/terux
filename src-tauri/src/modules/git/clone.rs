use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::errors::{GitError, Result};
use super::process::inherited_git_env_to_strip;

const MAX_URL_LEN: usize = 2048;
const MAX_FOLDER_LEN: usize = 255;
const MAX_STDERR_TAIL_BYTES: usize = 8192;
const MAX_ERROR_CHARS: usize = 500;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CloneProgress {
    pub phase: String,
    pub percent: Option<u8>,
}

pub fn validate_clone_url(url: &str) -> Result<String> {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_URL_LEN
        || trimmed.starts_with('-')
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(GitError::command("git clone", "invalid repository URL"));
    }

    for scheme in ["https://", "http://", "ssh://", "git://"] {
        if let Some(rest) = trimmed.strip_prefix(scheme) {
            if rest.is_empty() || rest.starts_with('/') || rest.starts_with(':') {
                return Err(GitError::command("git clone", "invalid repository URL"));
            }
            return Ok(trimmed.to_owned());
        }
    }

    if trimmed.contains("://") {
        return Err(GitError::command(
            "git clone",
            "only https, http, ssh, git, and SCP repository URLs are supported",
        ));
    }

    let Some((user, host_and_path)) = trimmed.split_once('@') else {
        return Err(GitError::command("git clone", "invalid repository URL"));
    };
    let valid_user = !user.is_empty()
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    let Some((host, path)) = host_and_path.split_once(':') else {
        return Err(GitError::command("git clone", "invalid repository URL"));
    };
    let valid_host = !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    let valid_path = !path.is_empty() && !path.starts_with(':');

    if valid_user && valid_host && valid_path {
        Ok(trimmed.to_owned())
    } else {
        Err(GitError::command("git clone", "invalid repository URL"))
    }
}

pub fn validate_folder_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_FOLDER_LEN
        || matches!(trimmed, "." | "..")
        || trimmed
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | '\0') || ch.is_control())
    {
        return Err(GitError::InvalidPath(name.to_owned()));
    }
    Ok(trimmed.to_owned())
}

pub fn parse_progress(line: &str) -> Option<CloneProgress> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let line = line.strip_prefix("remote:").map_or(line, str::trim);
    if line.starts_with("Cloning into ") {
        return Some(CloneProgress {
            phase: "Cloning repository".to_owned(),
            percent: None,
        });
    }
    let (phase, rest) = line.split_once(':')?;
    let phase = phase.trim();
    if phase.is_empty() {
        return None;
    }
    let after = rest.trim_start();
    let pct_pos = after.find('%')?;
    if pct_pos == 0 || !after[..pct_pos].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let percent = after[..pct_pos].parse::<u8>().ok().filter(|&p| p <= 100)?;
    Some(CloneProgress {
        phase: phase.to_owned(),
        percent: Some(percent),
    })
}

pub fn clone_repo(
    url: &str,
    target: &Path,
    allow_local_for_tests: bool,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(CloneProgress),
) -> Result<()> {
    let clean_url = if allow_local_for_tests {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('\0') {
            return Err(GitError::command("git clone", "invalid repository URL"));
        }
        trimmed.to_owned()
    } else {
        validate_clone_url(url)?
    };

    if cancel.load(Ordering::Relaxed) {
        return Err(GitError::command("git clone", "Clone cancelled"));
    }
    if target.exists() || std::fs::symlink_metadata(target).is_ok() {
        return Err(GitError::command(
            "git clone",
            format!("destination already exists: {}", target.display()),
        ));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.fsmonitor=",
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "protocol.fd.allow=never",
        "clone",
        "--progress",
        "--",
    ])
    .arg(clean_url)
    .arg(target)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_ASKPASS", "")
    .env("SSH_ASKPASS", "")
    .env("GIT_OPTIONAL_LOCKS", "0")
    .env("GCM_INTERACTIVE", "Never")
    .env("GCM_PROVIDER", "")
    .env("LC_ALL", "C")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    for name in inherited_git_env_to_strip(std::env::vars_os().map(|(key, _)| key)) {
        cmd.env_remove(name);
    }
    if !has_env("GIT_SSH_COMMAND") && !has_env("GIT_SSH") {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    crate::modules::proc::hide_console(&mut cmd);

    let mut child = cmd.spawn().map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied => {
            GitError::Spawn(err.to_string())
        }
        _ => GitError::Io(err),
    })?;

    let stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel::<CloneProgress>();
    let reader = std::thread::spawn(move || read_stderr(stderr, tx));

    let outcome = loop {
        while let Ok(progress) = rx.try_recv() {
            on_progress(progress);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break Err(GitError::command("git clone", "Clone cancelled"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(WAIT_POLL_INTERVAL),
            Err(err) => break Err(GitError::Io(err)),
        }
    };

    while let Ok(progress) = rx.try_recv() {
        on_progress(progress);
    }
    let stderr_tail = reader.join().unwrap_or_default();

    let status = match outcome {
        Ok(status) => status,
        Err(err) => {
            cleanup_target(target);
            return Err(err);
        }
    };

    if cancel.load(Ordering::Relaxed) {
        cleanup_target(target);
        return Err(GitError::command("git clone", "Clone cancelled"));
    }
    if !status.success() {
        cleanup_target(target);
        let detail = tail_chars(stderr_tail.trim(), MAX_ERROR_CHARS);
        let detail = if detail.is_empty() {
            format!("exit status {status}")
        } else {
            detail
        };
        return Err(GitError::command("git clone", detail));
    }

    Ok(())
}

fn has_env(name: &str) -> bool {
    std::env::var_os(OsString::from(name)).is_some_and(|v| !v.is_empty())
}

fn cleanup_target(target: &Path) {
    if std::fs::symlink_metadata(target).is_ok() {
        let _ = std::fs::remove_dir_all(target);
    }
}

fn read_stderr(mut stderr: impl Read, tx: mpsc::Sender<CloneProgress>) -> String {
    let mut chunk = [0u8; 4096];
    let mut line_bytes = Vec::new();
    let mut tail = String::new();
    let mut last_phase: Option<String> = None;
    let mut last_emit: Option<Instant> = None;

    let mut handle_line = |raw: &[u8]| {
        if raw.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(raw);
        if let Some(progress) = parse_progress(&text) {
            let phase_changed = last_phase.as_deref() != Some(progress.phase.as_str());
            let interval_elapsed = last_emit.is_none_or(|t| t.elapsed() >= PROGRESS_INTERVAL);
            if phase_changed || interval_elapsed {
                last_phase = Some(progress.phase.clone());
                last_emit = Some(Instant::now());
                let _ = tx.send(progress);
            }
        } else {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if !tail.is_empty() {
                    tail.push('\n');
                }
                tail.push_str(trimmed);
                if tail.len() > MAX_STDERR_TAIL_BYTES {
                    let keep_from = tail.len() - MAX_STDERR_TAIL_BYTES;
                    let mut boundary = keep_from;
                    while boundary < tail.len() && !tail.is_char_boundary(boundary) {
                        boundary += 1;
                    }
                    tail.drain(..boundary);
                }
            }
        }
    };

    loop {
        match stderr.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                for &byte in &chunk[..n] {
                    if byte == b'\r' || byte == b'\n' {
                        handle_line(&line_bytes);
                        line_bytes.clear();
                    } else {
                        line_bytes.push(byte);
                    }
                }
            }
            Err(_) => break,
        }
    }
    handle_line(&line_bytes);
    tail
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    text.chars().skip(total - max_chars).collect()
}
