//! "Does the shell have child processes?" without forking `pgrep`.
//!
//! The close-tab guard asks this on the main thread, so it must be a cheap
//! kernel query: `proc_listchildpids` on macOS, `/proc/<pid>/task/*/children`
//! on Linux (with a `/proc/*/stat` parent scan for kernels built without
//! `CONFIG_PROC_CHILDREN`), and the existing ToolHelp snapshot on Windows.

#[cfg(target_os = "macos")]
pub(super) fn shell_has_children(shell_pid: u32) -> bool {
    // One slot is enough: only existence matters, and the kernel fills what
    // fits and reports the count it wrote.
    let mut child: libc::pid_t = 0;
    let listed = unsafe {
        libc::proc_listchildpids(
            shell_pid as libc::pid_t,
            (&mut child as *mut libc::pid_t).cast(),
            std::mem::size_of::<libc::pid_t>() as libc::c_int,
        )
    };
    listed > 0
}

#[cfg(target_os = "macos")]
fn list_child_pids(pid: u32) -> Vec<u32> {
    let mut children = [0 as libc::pid_t; 32];
    let listed = unsafe {
        libc::proc_listchildpids(
            pid as libc::pid_t,
            children.as_mut_ptr().cast(),
            (children.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
        )
    };
    if listed <= 0 {
        return Vec::new();
    }
    let count = (listed as usize).min(children.len());
    children[..count]
        .iter()
        .copied()
        .filter(|&child| child > 0)
        .map(|child| child as u32)
        .collect()
}

#[cfg(target_os = "macos")]
fn process_command_line(pid: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    let mut size = buf.len();
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && size > 4 {
        if let Some(cmd) = parse_procargs2(&buf[..size]) {
            return Some(cmd);
        }
    }
    let mut path_buf = vec![0u8; 4096];
    let len = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            path_buf.as_mut_ptr().cast(),
            path_buf.len() as u32,
        )
    };
    if len > 0 {
        let end = (len as usize).min(path_buf.len());
        let text = String::from_utf8_lossy(&path_buf[..end]).into_owned();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

#[cfg(any(target_os = "macos", test))]
fn format_argv_tokens<'a>(args: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut parts = Vec::new();
    for arg in args {
        if arg.is_empty() {
            continue;
        }
        if arg.chars().any(char::is_whitespace) && !arg.contains('\'') {
            parts.push(format!("'{arg}'"));
        } else {
            parts.push(arg.to_string());
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(any(target_os = "macos", test))]
fn parse_procargs2(buf: &[u8]) -> Option<String> {
    if buf.len() < 4 {
        return None;
    }
    let argc = i32::from_ne_bytes(buf[..4].try_into().ok()?);
    if argc <= 0 || argc > 128 {
        return None;
    }
    let mut pos = 4usize;
    let exec_nul = buf[pos..].iter().position(|&b| b == 0)?;
    pos += exec_nul + 1;
    while pos < buf.len() && buf[pos] == 0 {
        pos += 1;
    }
    let mut args = Vec::with_capacity((argc as usize).min(16));
    while pos < buf.len() && args.len() < (argc as usize).min(16) {
        let end = buf[pos..]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(buf.len() - pos);
        let arg = String::from_utf8_lossy(&buf[pos..pos + end]).into_owned();
        args.push(arg);
        pos += end + 1;
    }
    format_argv_tokens(args.iter().map(String::as_str))
}

#[cfg(target_os = "linux")]
pub(super) fn shell_has_children(shell_pid: u32) -> bool {
    use std::fs;
    let tasks = format!("/proc/{shell_pid}/task");
    let mut readable = false;
    if let Ok(entries) = fs::read_dir(&tasks) {
        for task in entries.flatten() {
            match fs::read_to_string(task.path().join("children")) {
                Ok(children) => {
                    readable = true;
                    if children_listed(&children) {
                        return true;
                    }
                }
                Err(_) => continue,
            }
        }
    }
    if readable {
        return false;
    }
    // No `children` files (CONFIG_PROC_CHILDREN is off): scan parents.
    fs::read_dir("/proc").is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                name.bytes().all(|b| b.is_ascii_digit())
                    && fs::read_to_string(entry.path().join("stat"))
                        .ok()
                        .and_then(|stat| stat_parent(&stat))
                        == Some(shell_pid)
            })
        })
    })
}

/// A `children` file lists space-separated pids; empty means none.
#[cfg(any(target_os = "linux", test))]
fn children_listed(contents: &str) -> bool {
    contents.split_whitespace().next().is_some()
}

/// Parent pid from `/proc/<pid>/stat`: `pid (comm) state ppid ...` where
/// `comm` may itself contain spaces and parentheses, so anchor on the last `)`.
#[cfg(any(target_os = "linux", test))]
fn stat_parent(stat: &str) -> Option<u32> {
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
pub(super) fn shell_has_children(shell_pid: u32) -> bool {
    // pgrep -P exits 0 when shell_pid has at least one child, 1 when none.
    std::process::Command::new("pgrep")
        .args(["-P", &shell_pid.to_string()])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
pub(super) fn shell_has_children(shell_pid: u32) -> bool {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32, Process32First, Process32Next, TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32 = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32>() as u32;
        let mut found = false;
        if Process32First(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32ParentProcessID == shell_pid {
                    found = true;
                    break;
                }
                if Process32Next(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        found
    }
}

#[cfg(target_os = "linux")]
fn list_child_pids(pid: u32) -> Vec<u32> {
    use std::fs;
    let mut out = Vec::new();
    let tasks = format!("/proc/{pid}/task");
    let mut readable = false;
    if let Ok(entries) = fs::read_dir(&tasks) {
        for task in entries.flatten() {
            if let Ok(children) = fs::read_to_string(task.path().join("children")) {
                readable = true;
                for tok in children.split_whitespace() {
                    if let Ok(child) = tok.parse::<u32>() {
                        if child > 0 {
                            out.push(child);
                        }
                    }
                }
            }
        }
    }
    if readable {
        return out;
    }
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(child) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if fs::read_to_string(entry.path().join("stat"))
                .ok()
                .and_then(|stat| stat_parent(&stat))
                == Some(pid)
            {
                out.push(child);
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn process_command_line(pid: u32) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<_> = raw
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .take(16)
        .map(|slice| String::from_utf8_lossy(slice))
        .collect();
    let mut parts = Vec::with_capacity(args.len());
    for arg in &args {
        if arg.chars().any(char::is_whitespace) && !arg.contains('\'') {
            parts.push(format!("'{arg}'"));
        } else {
            parts.push(arg.as_ref().to_string());
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn list_child_pids(_pid: u32) -> Vec<u32> {
    Vec::new()
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn process_command_line(_pid: u32) -> Option<String> {
    None
}

/// Inspects direct children and grandchildren of `shell_pid` (up to 16 PIDs,
/// depth 2, zero subprocess forks) for a known AI CLI executable.
pub(crate) fn detect_foreground_agent(shell_pid: u32) -> Option<String> {
    if shell_pid == 0 {
        return None;
    }
    #[cfg(windows)]
    {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32, Process32First, Process32Next,
            TH32CS_SNAPPROCESS,
        };
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut entry: PROCESSENTRY32 = zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32>() as u32;
            let mut found = None;
            let mut children = Vec::new();
            let mut all_entries = Vec::new();
            if Process32First(snapshot, &mut entry) != 0 {
                loop {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe = String::from_utf8_lossy(&entry.szExeFile[..end]).into_owned();
                    all_entries.push((entry.th32ProcessID, entry.th32ParentProcessID, exe));
                    if Process32Next(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
            for (pid, ppid, exe) in &all_entries {
                if *ppid == shell_pid {
                    if let Some(agent) = super::agent_detect::detect_agent_command(exe) {
                        return Some(agent);
                    }
                    children.push(*pid);
                }
            }
            for (pid, ppid, exe) in &all_entries {
                if children.contains(ppid) {
                    if let Some(agent) = super::agent_detect::detect_agent_command(exe) {
                        found = Some(agent);
                        break;
                    }
                }
            }
            return found;
        }
    }
    #[cfg(not(windows))]
    {
        let mut queue: Vec<(u32, u8)> = list_child_pids(shell_pid)
            .into_iter()
            .take(16)
            .map(|pid| (pid, 1))
            .collect();
        let mut seen = Vec::with_capacity(16);
        let mut idx = 0usize;
        while idx < queue.len() && seen.len() < 16 {
            let (pid, depth) = queue[idx];
            idx += 1;
            if seen.contains(&pid) {
                continue;
            }
            seen.push(pid);
            if let Some(cmd) = process_command_line(pid) {
                if let Some(agent) = super::agent_detect::detect_agent_command(&cmd) {
                    return Some(agent);
                }
            }
            if depth < 2 {
                for grand in list_child_pids(pid) {
                    if queue.len() < 16 {
                        queue.push((grand, depth + 1));
                    }
                }
            }
        }
        None
    }
}

pub(crate) fn pid_is_agent(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(not(windows))]
    {
        process_command_line(pid)
            .is_some_and(|cmd| super::agent_detect::detect_agent_command(&cmd).is_some())
    }
    #[cfg(windows)]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn children_files_list_pids_or_nothing() {
        assert!(!children_listed(""));
        assert!(!children_listed("  \n"));
        assert!(children_listed("1234 "));
        assert!(children_listed("1 2 3\n"));
    }

    #[test]
    fn stat_parent_survives_awkward_command_names() {
        assert_eq!(stat_parent("42 (zsh) S 7 42 42 0 -1"), Some(7));
        assert_eq!(stat_parent("42 (a b) c) S 9 42"), Some(9));
        assert_eq!(stat_parent("42 (x) S"), None);
        assert_eq!(stat_parent("garbage"), None);
    }

    #[cfg(unix)]
    #[test]
    fn detects_real_children_without_forking_a_helper() {
        let me = std::process::id();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        assert!(shell_has_children(me), "the sleeping child is visible");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert!(list_child_pids(me).contains(&child.id()));
        let _ = child.kill();
        let _ = child.wait();
        // A leaf process (the child itself) has none.
        let leaf = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn leaf");
        assert!(!shell_has_children(leaf.id()));
        assert!(list_child_pids(leaf.id()).is_empty());
        let mut leaf = leaf;
        let _ = leaf.kill();
        let _ = leaf.wait();
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_process_has_no_children() {
        // PID 0x7fff_fff0 is far above any real pid on supported systems.
        assert!(!shell_has_children(0x7fff_fff0));
        assert_eq!(detect_foreground_agent(0), None);
        assert_eq!(detect_foreground_agent(0x7fff_fff0), None);
    }

    #[test]
    fn parses_procargs2_payload_for_agent_commands() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&2i32.to_ne_bytes());
        payload.extend_from_slice(b"/opt/homebrew/bin/node\0\0");
        payload.extend_from_slice(b"node\0");
        payload.extend_from_slice(b"/usr/local/lib/node_modules/@openai/codex/bin/codex.js\0");
        let cmd = parse_procargs2(&payload).unwrap();
        assert_eq!(
            crate::pty::agent_detect::detect_agent_command(&cmd).as_deref(),
            Some("codex")
        );
    }
}
