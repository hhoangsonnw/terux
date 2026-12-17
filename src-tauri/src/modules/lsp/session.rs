use std::io::{Read, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use shared_child::SharedChild;
use tauri::Manager;
use tauri::ipc::{Channel, Response};

use terax_lsp_codec::{FrameDecoder, LspRouter, RouteAction, encode_frame_into};

const READ_BUF: usize = 32 * 1024;
const STDERR_LINE_CAP: usize = 512;
const STDERR_TAIL_LINES: usize = 8;
const MEM_POLL_INTERVAL: Duration = Duration::from_secs(30);
// Workspace loading transiently peaks far above steady state; only police
// steady state.
const MEM_STARTUP_GRACE: Duration = Duration::from_secs(120);
const DEFAULT_MAX_RSS_MB: u64 = 4096;
// Pipe pumps and the waiter only shuffle bytes, so they need very little stack.
const THREAD_STACK: usize = 256 * 1024;

fn spawn_thread(
    name: String,
    work: impl FnOnce() + Send + 'static,
) -> Result<thread::JoinHandle<()>, String> {
    thread::Builder::new()
        .name(name)
        .stack_size(THREAD_STACK)
        .spawn(work)
        .map_err(|e| e.to_string())
}

/// Resident size in whole MB when it exceeds the budget.
fn over_budget(rss_bytes: u64, cap_mb: u64) -> Option<u64> {
    let rss_mb = rss_bytes / (1024 * 1024);
    (rss_mb > cap_mb).then_some(rss_mb)
}

/// When the next memory check is due: once after the startup grace, then on
/// the steady-state interval.
fn next_memory_check(now: Instant, first: bool) -> Instant {
    now + if first {
        MEM_STARTUP_GRACE
    } else {
        MEM_POLL_INTERVAL
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LspExit {
    pub code: Option<i32>,
    pub stderr_tail: String,
    pub reason: Option<String>,
}

pub struct LspSession {
    #[cfg(windows)]
    job: Mutex<Option<crate::modules::proc::job::ProcessJob>>,
    child: Arc<SharedChild>,
    stdin: Mutex<Option<ChildStdin>>,
    router: Option<Arc<LspRouter>>,
}

impl LspSession {
    fn write_frame(&self, payload: &str) -> Result<(), String> {
        let mut frame = Vec::new();
        encode_frame_into(payload, &mut frame);
        let mut guard = self.stdin.lock().unwrap();
        let stdin = guard.as_mut().ok_or("lsp session stdin closed")?;
        stdin
            .write_all(&frame)
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("lsp write failed: {e}"))
    }

    pub fn write_message(&self, payload: &str) -> Result<(), String> {
        let mut frame = Vec::new();
        encode_frame_into(payload, &mut frame);
        let mut guard = self.stdin.lock().unwrap();
        let stdin = guard.as_mut().ok_or("lsp session stdin closed")?;
        if let Some(router) = &self.router {
            router.observe_outbound(payload);
        }
        stdin
            .write_all(&frame)
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("lsp write failed: {e}"))
    }

    fn dispatch_incoming_frame<F, R>(&self, msg: &str, forward: &mut F, on_reply: &mut R) -> bool
    where
        F: FnMut(&str) -> bool,
        R: FnMut(String),
    {
        if let Some(router) = &self.router {
            match router.route_incoming(msg) {
                RouteAction::Drop => true,
                RouteAction::Reply(reply) => {
                    on_reply(reply);
                    true
                }
                RouteAction::Forward => forward(msg),
            }
        } else {
            forward(msg)
        }
    }

    // Servers fork helpers (cargo check, rustc, proc-macro hosts); killing
    // only the leader leaves them burning CPU. Unix: signal the process
    // group. Windows: the Job Object covers the tree.
    pub fn kill(&self) {
        let _ = self.signal_kill();
    }

    fn signal_kill(&self) -> std::io::Result<()> {
        #[cfg(windows)]
        drop(self.job.lock().unwrap().take());
        #[cfg(unix)]
        if unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        let killed = self.child.kill();
        if killed.is_ok() {
            *self.stdin.lock().unwrap() = None;
        }
        killed
    }

    pub fn kill_and_wait(&self) -> Result<(), String> {
        self.signal_kill()
            .map_err(|e| format!("lsp kill failed: {e}"))?;
        self.child
            .wait()
            .map_err(|e| format!("lsp wait failed: {e}"))?;
        Ok(())
    }
}

impl Drop for LspSession {
    fn drop(&mut self) {
        self.kill();
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spawn(
    id: u32,
    app: tauri::AppHandle,
    binary: &std::path::Path,
    args: &[String],
    extra_env: &std::collections::HashMap<String, String>,
    root: &std::path::Path,
    max_rss_mb: Option<u64>,
    native_filter: bool,
    on_message: Channel<Response>,
    on_exit: Channel<LspExit>,
) -> Result<Arc<LspSession>, String> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .current_dir(root)
        .envs(super::env::server_env_overlay())
        .envs(extra_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::modules::proc::hide_console(&mut cmd);
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }

    let child = Arc::new(
        SharedChild::spawn(&mut cmd)
            .map_err(|e| format!("lsp spawn failed for {}: {e}", binary.display()))?,
    );
    let kill_on_fail = || {
        if child.kill().is_ok() {
            let _ = child.wait();
        }
    };
    let stdin = child.take_stdin().ok_or_else(|| {
        kill_on_fail();
        "lsp: no stdin pipe".to_string()
    })?;
    let mut stdout = child.take_stdout().ok_or_else(|| {
        kill_on_fail();
        "lsp: no stdout pipe".to_string()
    })?;
    let mut stderr = child.take_stderr().ok_or_else(|| {
        kill_on_fail();
        "lsp: no stderr pipe".to_string()
    })?;

    #[cfg(windows)]
    let job = match crate::modules::proc::job::ProcessJob::create_for(child.id()) {
        Ok(j) => Some(j),
        Err(e) => {
            log::warn!("lsp job-object setup failed for pid={}: {e}", child.id());
            None
        }
    };

    let session = Arc::new(LspSession {
        #[cfg(windows)]
        job: Mutex::new(job),
        child: child.clone(),
        stdin: Mutex::new(Some(stdin)),
        router: native_filter.then(|| Arc::new(LspRouter::new())),
    });

    let session_reader = session.clone();
    let reader_thread = spawn_thread(format!("terax-lsp-reader-{id}"), move || {
        let mut decoder = FrameDecoder::default();
        let mut buf = vec![0u8; READ_BUF];
        let mut aborted = false;
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let result = decoder.decode_each(&buf[..n], |msg| {
                        session_reader.dispatch_incoming_frame(
                            msg,
                            &mut |forward_msg| {
                                if on_message
                                    .send(Response::new(forward_msg.as_bytes().to_vec()))
                                    .is_err()
                                {
                                    log::info!("lsp id={id}: channel closed; killing server");
                                    session_reader.kill();
                                    aborted = true;
                                    return false;
                                }
                                true
                            },
                            &mut |reply| {
                                // Never write synchronously to stdin on the stdout reader thread:
                                // if both pipes fill simultaneously, synchronous write_all deadlocks.
                                let writer = session_reader.clone();
                                std::mem::drop(tauri::async_runtime::spawn_blocking(move || {
                                    if let Err(e) = writer.write_frame(&reply) {
                                        log::debug!(
                                            "lsp id={id}: server-request reply failed: {e}"
                                        );
                                    }
                                }));
                            },
                        )
                    });
                    if aborted {
                        return;
                    }
                    if let Err(e) = result {
                        log::error!("lsp id={id}: {e}; killing server");
                        session_reader.kill();
                        return;
                    }
                }
                Err(e) => {
                    log::debug!("lsp id={id} stdout ended: {e}");
                    break;
                }
            }
        }
    })
    .inspect_err(|_| {
        let _ = session.kill_and_wait();
    })?;

    let stderr_tail: Arc<Mutex<std::collections::VecDeque<String>>> =
        Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let stderr_tail_w = stderr_tail.clone();
    spawn_thread(format!("terax-lsp-stderr-{id}"), move || {
        let mut buf = [0u8; 4096];
        let mut line: Vec<u8> = Vec::new();
        let push_line = |line: &mut Vec<u8>| {
            if line.is_empty() {
                return;
            }
            let text = String::from_utf8_lossy(line).into_owned();
            log::debug!("lsp id={id} stderr: {text}");
            let mut tail = stderr_tail_w.lock().unwrap();
            if tail.len() >= STDERR_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(text);
            line.clear();
        };
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                if b == b'\n' {
                    push_line(&mut line);
                } else if line.len() < STDERR_LINE_CAP {
                    line.push(b);
                }
            }
        }
        push_line(&mut line);
    })
    .inspect_err(|_| {
        let _ = session.kill_and_wait();
    })?;

    let kill_reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let cap_mb = max_rss_mb.unwrap_or(DEFAULT_MAX_RSS_MB);
    let pid = child.id();
    let session_w = session.clone();
    let child_waiter = child;
    // One thread both reaps the server and polices its memory: the wait is a
    // timed condvar sleep, so an idle server costs two wakeups per minute and
    // no dedicated polling thread.
    spawn_thread(format!("terax-lsp-waiter-{id}"), move || {
        let mut check_at = next_memory_check(Instant::now(), true);
        let code = loop {
            match child_waiter.wait_deadline(check_at) {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    if let Some(rss) = crate::modules::proc::rss::rss_bytes(pid) {
                        if let Some(rss_mb) = over_budget(rss, cap_mb) {
                            log::warn!(
                                "lsp id={id} rss {rss_mb} MB over budget {cap_mb} MB; killing"
                            );
                            *kill_reason.lock().unwrap() = Some(format!(
                                "Killed after exceeding the {cap_mb} MB memory budget ({rss_mb} MB resident)."
                            ));
                            session_w.kill();
                        }
                    }
                    check_at = next_memory_check(Instant::now(), false);
                }
                Err(e) => {
                    log::warn!("lsp id={id} wait failed: {e}");
                    session_w.kill();
                    break None;
                }
            }
        };
        // Bounded, not join: a grandchild inheriting stdout keeps the
        // pipe open past child exit and would hang us.
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && !reader_thread.is_finished() {
            thread::sleep(Duration::from_millis(10));
        }
        if let Some(state) = app.try_state::<super::LspState>() {
            state.take(id);
        }
        log::info!("lsp id={id} exited code={code:?}");
        let tail: Vec<String> = stderr_tail.lock().unwrap().iter().cloned().collect();
        let exit = LspExit {
            code,
            stderr_tail: tail.join("\n"),
            reason: kill_reason.lock().unwrap().take(),
        };
        if on_exit.send(exit).is_err() {
            log::debug!("lsp id={id} exit send failed (channel closed)");
        }
    })
    .inspect_err(|_| {
        let _ = session.kill_and_wait();
    })?;

    Ok(session)
}

#[cfg(all(test, unix))]
#[path = "tests/late_publication.rs"]
mod late_publication_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn dummy_session(child: Arc<SharedChild>, stdin: Option<ChildStdin>) -> LspSession {
        LspSession {
            child,
            stdin: Mutex::new(stdin),
            router: None,
        }
    }

    fn filtered_session(child: Arc<SharedChild>, stdin: Option<ChildStdin>) -> LspSession {
        LspSession {
            child,
            stdin: Mutex::new(stdin),
            router: Some(Arc::new(LspRouter::new())),
        }
    }

    #[test]
    fn native_router_answers_server_requests_and_filters_notifications() {
        let mut cmd = Command::new("/bin/cat");
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let stdin = child.take_stdin();
        let mut stdout = child.take_stdout().expect("stdout");
        let session = filtered_session(child.clone(), stdin);

        let mut forwarded = Vec::new();
        let req = r#"{"jsonrpc":"2.0","id":0,"method":"workspace/configuration","params":{"items":[{"section":"rust"}]}}"#;
        let progress = r#"{"jsonrpc":"2.0","method":"$/progress","params":{"token":1}}"#;
        let closed_diag = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///closed.rs","diagnostics":[]}}"#;
        let open_diag = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///open.rs","diagnostics":[]}}"#;

        session
            .write_message(r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///open.rs","languageId":"rust","version":0,"text":"fn f(){}"}}}"#)
            .unwrap();

        for msg in [req, progress, closed_diag, open_diag] {
            session.dispatch_incoming_frame(
                msg,
                &mut |f| {
                    forwarded.push(f.to_owned());
                    true
                },
                &mut |reply| {
                    session.write_frame(&reply).unwrap();
                },
            );
        }
        assert_eq!(forwarded, vec![open_diag]);

        // Close stdin so `/bin/cat` exits and flushes both outbound frames to stdout.
        *session.stdin.lock().unwrap() = None;
        let mut echoed = Vec::new();
        stdout.read_to_end(&mut echoed).unwrap();
        let _ = child.wait();

        let mut dec = FrameDecoder::default();
        let frames = dec.push(&echoed).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1], r#"{"jsonrpc":"2.0","id":0,"result":[null]}"#);
    }

    #[test]
    fn fallback_mode_forwards_all_frames_without_replying_natively() {
        let mut cmd = Command::new("/bin/cat");
        cmd.stdin(Stdio::piped()).stdout(Stdio::null());
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let session = dummy_session(child.clone(), child.take_stdin());

        let req =
            r#"{"jsonrpc":"2.0","id":0,"method":"workspace/configuration","params":{"items":[]}}"#;
        let progress = r#"{"jsonrpc":"2.0","method":"$/progress","params":{}}"#;
        let mut forwarded = Vec::new();
        for msg in [req, progress] {
            session.dispatch_incoming_frame(
                msg,
                &mut |f| {
                    forwarded.push(f.to_owned());
                    true
                },
                &mut |_| panic!("fallback mode must not emit native replies"),
            );
        }
        assert_eq!(forwarded, vec![req, progress]);
        session.kill_and_wait().unwrap();
    }

    #[test]
    fn memory_checks_wait_out_the_grace_then_settle_to_the_slow_interval() {
        let now = Instant::now();
        assert_eq!(next_memory_check(now, true), now + MEM_STARTUP_GRACE);
        assert_eq!(next_memory_check(now, false), now + MEM_POLL_INTERVAL);
        assert!(MEM_STARTUP_GRACE > MEM_POLL_INTERVAL);
    }

    #[test]
    fn budget_is_enforced_in_whole_megabytes() {
        let mb = 1024 * 1024;
        assert_eq!(over_budget(4096 * mb, 4096), None);
        assert_eq!(over_budget(4096 * mb + mb - 1, 4096), None);
        assert_eq!(over_budget(4097 * mb, 4096), Some(4097));
    }

    #[test]
    fn a_deadline_wait_returns_at_the_deadline_without_a_polling_loop() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30"]);
        let child = SharedChild::spawn(&mut cmd).expect("spawn");
        let started = Instant::now();
        let waited = child
            .wait_deadline(started + Duration::from_millis(150))
            .expect("wait");
        assert!(waited.is_none());
        assert!(started.elapsed() >= Duration::from_millis(140));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn drop_kills_child() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30"]).stdin(Stdio::piped());
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let stdin = child.take_stdin();
        let session = dummy_session(child.clone(), stdin);

        assert!(child.try_wait().expect("try_wait").is_none());
        drop(session);

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if child.try_wait().expect("try_wait").is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "child alive 2s after drop");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn kill_takes_down_process_group() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 30 & echo $!; wait"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let stdin = child.take_stdin();
        let mut stdout = child.take_stdout().expect("stdout");

        let mut buf = [0u8; 32];
        let n = stdout.read(&mut buf).expect("read grandchild pid");
        let grandchild: i32 = String::from_utf8_lossy(&buf[..n])
            .trim()
            .parse()
            .expect("pid");

        let session = dummy_session(child.clone(), stdin);
        session.kill();
        let _ = child.wait();

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let alive = unsafe { libc::kill(grandchild, 0) } == 0;
            if !alive {
                break;
            }
            assert!(Instant::now() < deadline, "grandchild survived group kill",);
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn explicit_shutdown_confirms_exit_before_returning() {
        let mut cmd = Command::new("/bin/cat");
        cmd.stdin(Stdio::piped()).stdout(Stdio::null());
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let session = dummy_session(child.clone(), child.take_stdin());
        session.kill_and_wait().expect("shutdown");
        assert!(child.try_wait().expect("try_wait").is_some());
        session.kill_and_wait().expect("already exited");
    }

    #[test]
    fn write_after_kill_errors() {
        let mut cmd = Command::new("/bin/cat");
        cmd.stdin(Stdio::piped()).stdout(Stdio::null());
        let child = Arc::new(SharedChild::spawn(&mut cmd).expect("spawn"));
        let stdin = child.take_stdin();
        let session = dummy_session(child, stdin);

        session.kill();
        assert!(session.write_message("{}").is_err());
    }
}
