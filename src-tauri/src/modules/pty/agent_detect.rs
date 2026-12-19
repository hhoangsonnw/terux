use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use memchr::memchr2;
use terax_control_protocol::hook::clean_text;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const OSC_INTRO: u8 = b']';
const ST_FINAL: u8 = b'\\';

const OSC_MAX: usize = 2048;

/// Generic attention (OSC 9, or an OSC 777 that is not ours) repeats while an
/// agent waits: once the status is already `Waiting`, further requests inside
/// this window are the same moment of attention and are not re-emitted.
const ATTENTION_REPEAT: Duration = Duration::from_secs(3);

/// Terminal notifications from any program are limited to a burst per window,
/// and an identical one right after another is the same notification.
const NOTIFY_WINDOW: Duration = Duration::from_secs(10);
const NOTIFY_BURST: u8 = 5;
const NOTIFY_DUPLICATE: Duration = Duration::from_secs(1);
const MAX_NOTIFY_TITLE: usize = 256;
const MAX_NOTIFY_BODY: usize = 1024;
const DEFAULT_LONG_COMMAND_SECS: u64 = 10;
const MAX_COMMAND_LABEL_CHARS: usize = 80;

fn long_command_threshold() -> Option<Duration> {
    match std::env::var("TERAX_LONG_COMMAND_SECS").ok() {
        Some(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(secs) => Some(Duration::from_secs(secs)),
            Err(_) => Some(Duration::from_secs(DEFAULT_LONG_COMMAND_SECS)),
        },
        None => Some(Duration::from_secs(DEFAULT_LONG_COMMAND_SECS)),
    }
}

fn clean_command_label(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    clean_text(&text, MAX_COMMAND_LABEL_CHARS)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Command".to_string())
}

fn format_duration(elapsed: Duration) -> String {
    let total = elapsed.as_secs();
    if total < 60 {
        return format!("{total}s");
    }
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        return format!("{hours}h {mins:02}m");
    }
    format!("{mins}m {secs:02}s")
}

fn parse_osc133_exit_code(pt: &[u8]) -> Option<i32> {
    let tail = pt.strip_prefix(b"D;")?;
    let code_bytes = tail.split(|&b| b == b';').next().unwrap_or(b"");
    std::str::from_utf8(code_bytes)
        .ok()?
        .trim()
        .parse::<i32>()
        .ok()
}

const DEFAULT_AGENTS: &[&str] = &[
    "claude",
    "codex",
    "gemini",
    "pi",
    "opencode",
    "grok",
    "agy",
    "cursor",
    "qwen",
    "copilot",
    "aider",
    "goose",
    "amp",
    "droid",
    "kiro",
    "crush",
    "cline",
    "auggie",
    "kimi",
    "openhands",
    "plandex",
    "kilocode",
];

/// Extensions a launcher shim or native binary carries on Windows.
const LAUNCHER_EXTENSIONS: &[&str] = &[".exe", ".cmd", ".bat", ".ps1", ".com"];
const MAX_SHELL_UNWRAP_DEPTH: usize = 3;

// OSC 777 marker older agent hooks emit. Legacy 3-field `notify;Terax;<event>`
// (Claude) or 4-field `notify;Terax;<agent>;<event>` (Codex/Gemini/Pi).
const TERAX_MARKER: &[u8] = b"notify;Terax;";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Ground,
    Esc,
    Osc,
    OscEsc,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Working,
    Waiting,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Transition {
    Started { agent: String },
    Working,
    Attention,
    Finished,
    Exited,
}

#[derive(Clone, serde::Serialize)]
pub struct AgentSignal {
    pub id: u32,
    pub kind: &'static str,
    pub agent: Option<String>,
}

impl Transition {
    pub fn into_signal(self, id: u32) -> AgentSignal {
        match self {
            Transition::Started { agent } => AgentSignal {
                id,
                kind: "started",
                agent: Some(agent),
            },
            Transition::Working => AgentSignal {
                id,
                kind: "working",
                agent: None,
            },
            Transition::Attention => AgentSignal {
                id,
                kind: "attention",
                agent: None,
            },
            Transition::Finished => AgentSignal {
                id,
                kind: "finished",
                agent: None,
            },
            Transition::Exited => AgentSignal {
                id,
                kind: "exited",
                agent: None,
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NotificationKind {
    Bell,
    Osc9,
    Osc99,
    Osc777,
    CommandDone,
}

/// A notification a program asked the terminal to show (bell, OSC 9, OSC 99 or
/// OSC 777), from any program rather than a known agent.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TerminalNotification {
    pub kind: NotificationKind,
    pub title: Option<String>,
    pub body: String,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalNotificationEvent {
    pub pty_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub body: String,
    pub kind: NotificationKind,
}

impl TerminalNotification {
    pub fn into_event(self, pty_id: u32) -> TerminalNotificationEvent {
        TerminalNotificationEvent {
            pty_id,
            title: self.title,
            body: self.body,
            kind: self.kind,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Signal {
    Transition(Transition),
    Notification(TerminalNotification),
}

/// What a structured agent hook means for the legacy state machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HookIntent {
    Start,
    Working,
    /// Tool and subagent traffic. Background hooks race the synchronous ones, so
    /// it can trail the request it belongs to and never changes the status.
    Activity,
    Attention,
    Finished,
    Quiet,
}

/// State shared between a PTY's reader thread (OSC detection) and the control
/// server (structured hooks), so the two sources agree on one agent per PTY.
#[derive(Default)]
pub struct AgentLink {
    run: Mutex<u64>,
    armed: AtomicBool,
    hooked: AtomicBool,
    waiting: AtomicBool,
    cwd: Mutex<Option<String>>,
}

impl AgentLink {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    /// True once a structured hook has reported for the running agent; OSC
    /// state hints are redundant from then on.
    pub fn is_hooked(&self) -> bool {
        self.hooked.load(Ordering::Acquire)
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::Acquire)
    }

    pub(crate) fn cwd(&self) -> Option<String> {
        self.cwd
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn set_cwd(&self, cwd: String) {
        if !cwd.is_empty() {
            *self.cwd.lock().unwrap_or_else(|e| e.into_inner()) = Some(cwd);
        }
    }

    pub(crate) fn arm_process(&self) -> bool {
        self.arm()
    }

    fn arm(&self) -> bool {
        self.arm_run(&mut self.run.lock().unwrap())
    }

    fn arm_run(&self, run: &mut u64) -> bool {
        if self.is_armed() {
            return false;
        }
        *run += 1;
        self.hooked.store(false, Ordering::Release);
        self.waiting.store(false, Ordering::Release);
        self.armed.store(true, Ordering::Release);
        true
    }

    pub(crate) fn disarm_process(&self) -> bool {
        self.disarm()
    }

    fn disarm(&self) -> bool {
        let _run = self.run.lock().unwrap();
        let was_armed = self.armed.swap(false, Ordering::AcqRel);
        self.hooked.store(false, Ordering::Release);
        self.waiting.store(false, Ordering::Release);
        was_armed
    }

    pub fn is_current_run(&self, run: u64) -> bool {
        let current = self.run.lock().unwrap();
        *current == run && self.is_armed()
    }

    /// Records a structured hook and returns the legacy transitions it implies.
    pub fn apply_hook(&self, agent: &str, intent: HookIntent) -> (Vec<Transition>, Option<u64>) {
        let mut run = self.run.lock().unwrap();
        let mut out = Vec::new();
        // Tool and notification hooks can trail the process exit; only hooks
        // that mark real agent state may start an agent.
        let starts = matches!(
            intent,
            HookIntent::Start | HookIntent::Working | HookIntent::Attention | HookIntent::Finished
        );
        if !starts && !self.is_armed() {
            return (out, None);
        }
        if self.arm_run(&mut run) {
            out.push(Transition::Started {
                agent: agent.to_string(),
            });
        }
        self.hooked.store(true, Ordering::Release);
        match intent {
            HookIntent::Quiet | HookIntent::Start | HookIntent::Activity => {}
            HookIntent::Working => {
                if self.waiting.swap(false, Ordering::AcqRel) {
                    out.push(Transition::Working);
                }
            }
            HookIntent::Attention => {
                if !self.waiting.swap(true, Ordering::AcqRel) {
                    out.push(Transition::Attention);
                }
            }
            HookIntent::Finished => {
                self.waiting.store(true, Ordering::Release);
                out.push(Transition::Finished);
            }
        }
        (out, Some(*run))
    }
}

struct NotificationLimiter {
    window_start: Option<Instant>,
    count: u8,
    last: Option<(Instant, TerminalNotification)>,
}

impl NotificationLimiter {
    fn new() -> Self {
        Self {
            window_start: None,
            count: 0,
            last: None,
        }
    }

    fn allow(&mut self, now: Instant, notification: &TerminalNotification) -> bool {
        if let Some((at, previous)) = &self.last {
            if previous == notification && now.saturating_duration_since(*at) < NOTIFY_DUPLICATE {
                return false;
            }
        }
        let fresh = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= NOTIFY_WINDOW);
        if fresh {
            self.window_start = Some(now);
            self.count = 0;
        }
        if self.count >= NOTIFY_BURST {
            return false;
        }
        self.count += 1;
        self.last = Some((now, notification.clone()));
        true
    }
}

#[derive(Default)]
struct KittyPending {
    id: Option<String>,
    title: String,
    body: String,
}

pub struct AgentDetector {
    agents: Vec<String>,
    state: State,
    osc: Vec<u8>,
    link: Arc<AgentLink>,
    status: Status,
    /// When generic attention was last emitted; consulted only while armed.
    last_attention: Option<Instant>,
    running_command: Option<(String, Instant)>,
    long_command_threshold: Option<Duration>,
    limiter: NotificationLimiter,
    kitty: KittyPending,
    clock: fn() -> Instant,
}

impl AgentDetector {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_link(AgentLink::new())
    }

    pub fn with_link(link: Arc<AgentLink>) -> Self {
        Self::with_clock(
            DEFAULT_AGENTS.iter().map(|s| s.to_string()).collect(),
            link,
            Instant::now,
        )
    }

    fn with_clock(agents: Vec<String>, link: Arc<AgentLink>, clock: fn() -> Instant) -> Self {
        Self {
            agents,
            state: State::Ground,
            osc: Vec::new(),
            link,
            status: Status::Working,
            last_attention: None,
            running_command: None,
            long_command_threshold: long_command_threshold(),
            limiter: NotificationLimiter::new(),
            kitty: KittyPending::default(),
            clock,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_long_command_threshold(mut self, threshold: Option<Duration>) -> Self {
        self.long_command_threshold = threshold;
        self
    }

    /// Feed a chunk of raw PTY output. Agent transitions come only from OSC
    /// sequences (`133` prompt boundaries, hook markers, notifications), never
    /// from raw output, so a TUI agent that repaints continuously never flaps
    /// working/waiting. A bare BEL is reported as a terminal notification.
    pub fn process<F: FnMut(Signal)>(&mut self, input: &[u8], mut emit: F) {
        let mut i = 0;
        while i < input.len() {
            match self.state {
                State::Ground => {
                    // Output without an escape or bell is never interesting.
                    let Some(at) = memchr2(ESC, BEL, &input[i..]) else {
                        return;
                    };
                    i += at + 1;
                    if input[i - 1] == BEL {
                        self.bell(&mut emit);
                    } else {
                        self.state = State::Esc;
                    }
                }
                State::Esc => {
                    let b = input[i];
                    i += 1;
                    match b {
                        OSC_INTRO => {
                            self.state = State::Osc;
                            self.osc.clear();
                        }
                        ESC => {}
                        _ => self.state = State::Ground,
                    }
                }
                State::Osc => {
                    // The body runs to BEL or ESC; copy it as one run.
                    let rest = &input[i..];
                    let end = memchr2(BEL, ESC, rest).unwrap_or(rest.len());
                    let room = OSC_MAX - self.osc.len();
                    if end > room {
                        // Oversized: drop it and resume plain scanning after
                        // the byte that overflowed.
                        self.osc.clear();
                        self.state = State::Ground;
                        i += room + 1;
                        continue;
                    }
                    self.osc.extend_from_slice(&rest[..end]);
                    i += end;
                    match rest.get(end) {
                        Some(&BEL) => {
                            i += 1;
                            self.finish_osc(&mut emit);
                            self.state = State::Ground;
                        }
                        Some(_) => {
                            i += 1;
                            self.state = State::OscEsc;
                        }
                        None => {}
                    }
                }
                State::OscEsc => {
                    let b = input[i];
                    i += 1;
                    match b {
                        ST_FINAL => {
                            self.finish_osc(&mut emit);
                            self.state = State::Ground;
                        }
                        ESC => {}
                        _ => {
                            self.osc.clear();
                            self.state = State::Ground;
                        }
                    }
                }
            }
        }
    }

    /// Called when the underlying PTY closes. Reports the agent as exited so the
    /// UI doesn't leave a stale entry if the shell died mid-command.
    pub fn finish<F: FnMut(Signal)>(&mut self, mut emit: F) {
        self.running_command = None;
        if self.disarm() {
            emit(Signal::Transition(Transition::Exited));
        }
    }

    fn disarm(&mut self) -> bool {
        self.status = Status::Working;
        self.last_attention = None;
        self.link.disarm()
    }

    fn note_attention(&mut self) {
        self.last_attention = Some((self.clock)());
    }

    fn finish_osc<F: FnMut(Signal)>(&mut self, emit: &mut F) {
        let body = std::mem::take(&mut self.osc);
        let (ps, pt) = match body.iter().position(|&c| c == b';') {
            Some(i) => (&body[..i], &body[i + 1..]),
            None => (&body[..], &body[0..0]),
        };
        match ps {
            b"7" => {
                if let Some(cwd) = parse_osc7_cwd(pt) {
                    self.link.set_cwd(cwd);
                }
            }
            b"133" => self.handle_osc133(pt, emit),
            // OSC 9;4 is taskbar progress and 9;<n>; are ConEmu commands.
            b"9" if !is_conemu_command(pt) => {
                let notification = notification(NotificationKind::Osc9, None, pt);
                self.generic_notification(notification, emit);
            }
            b"99" => {
                let notification = self.handle_osc99(pt);
                self.generic_notification(notification, emit);
            }
            b"777" => self.handle_osc777(pt, emit),
            _ => {}
        }
    }

    fn handle_osc777<F: FnMut(Signal)>(&mut self, pt: &[u8], emit: &mut F) {
        if let Some(tail) = pt.strip_prefix(TERAX_MARKER) {
            // PTY output is untrusted: only self-arm for known agents.
            let (agent, event) = match tail.iter().position(|&c| c == b';') {
                Some(i) => {
                    let Ok(raw_name) = std::str::from_utf8(&tail[..i]) else {
                        return;
                    };
                    let name = normalize_osc777_agent(raw_name);
                    if !self.agents.iter().any(|a| a == name) {
                        return;
                    }
                    (name, &tail[i + 1..])
                }
                None => ("claude", tail),
            };
            if self.link.is_hooked() {
                return;
            }
            // Self-arms when no shell preexec fired (bash, Windows, tmux).
            match event {
                b"working" => {
                    self.ensure_armed(agent, emit);
                    self.set_working(emit);
                }
                b"attention" => {
                    self.ensure_armed(agent, emit);
                    self.status = Status::Waiting;
                    self.note_attention();
                    emit(Signal::Transition(Transition::Attention));
                }
                b"finished" => {
                    self.ensure_armed(agent, emit);
                    self.status = Status::Waiting;
                    self.note_attention();
                    emit(Signal::Transition(Transition::Finished));
                }
                _ => {}
            }
            return;
        }
        let notification = pt.strip_prefix(b"notify;").and_then(|rest| {
            let (title, body) = match rest.iter().position(|&c| c == b';') {
                Some(i) => (&rest[..i], &rest[i + 1..]),
                None => (&rest[0..0], rest),
            };
            notification(NotificationKind::Osc777, Some(title), body)
        });
        self.generic_notification(notification, emit);
    }

    fn handle_osc133<F: FnMut(Signal)>(&mut self, pt: &[u8], emit: &mut F) {
        match pt.first() {
            Some(b'C') => {
                if self.link.is_armed() {
                    self.running_command = None;
                    return;
                }
                let cmd = pt.strip_prefix(b"C;").unwrap_or(b"");
                if let Some(agent) = self.match_agent(cmd) {
                    self.running_command = None;
                    self.ensure_armed(&agent, emit);
                } else {
                    self.running_command = Some((clean_command_label(cmd), (self.clock)()));
                }
            }
            Some(b'D') => {
                if self.link.is_armed() {
                    self.running_command = None;
                    self.disarm();
                    emit(Signal::Transition(Transition::Exited));
                } else if let Some((cmd, started)) = self.running_command.take() {
                    if let Some(threshold) = self.long_command_threshold {
                        let elapsed = (self.clock)().saturating_duration_since(started);
                        if elapsed >= threshold {
                            let title = match parse_osc133_exit_code(pt) {
                                Some(code) if code != 0 => format!("Command failed (exit {code})"),
                                _ => "Command finished".to_string(),
                            };
                            self.notify(
                                TerminalNotification {
                                    kind: NotificationKind::CommandDone,
                                    title: Some(title),
                                    body: format!("{cmd} ({})", format_duration(elapsed)),
                                },
                                emit,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn ensure_armed<F: FnMut(Signal)>(&mut self, agent: &str, emit: &mut F) {
        if self.link.arm() {
            self.status = Status::Working;
            self.last_attention = None;
            emit(Signal::Transition(Transition::Started {
                agent: agent.to_string(),
            }));
        }
    }

    fn set_working<F: FnMut(Signal)>(&mut self, emit: &mut F) {
        if self.status != Status::Working {
            self.status = Status::Working;
            emit(Signal::Transition(Transition::Working));
        }
    }

    /// An OSC notification means attention while an agent runs and a plain
    /// terminal notification otherwise. A hooked agent already reports its own
    /// state, so its OSC notifications are redundant.
    fn generic_notification<F: FnMut(Signal)>(
        &mut self,
        notification: Option<TerminalNotification>,
        emit: &mut F,
    ) {
        if self.link.is_armed() {
            let transition = if is_turn_complete_notification(notification.as_ref()) {
                Transition::Finished
            } else {
                Transition::Attention
            };
            self.generic_attention(transition, emit);
        } else if let Some(notification) = notification {
            self.notify(notification, emit);
        }
    }

    fn bell<F: FnMut(Signal)>(&mut self, emit: &mut F) {
        // A running agent has its own entry; its bell is not a second notification.
        if self.link.is_armed() {
            return;
        }
        let bell = TerminalNotification {
            kind: NotificationKind::Bell,
            title: None,
            body: String::new(),
        };
        self.notify(bell, emit);
    }

    fn notify<F: FnMut(Signal)>(&mut self, notification: TerminalNotification, emit: &mut F) {
        if self.limiter.allow((self.clock)(), &notification) {
            emit(Signal::Notification(notification));
        }
    }

    /// Emits on the transition into `Waiting`. While already waiting, a repeat
    /// is the same moment of attention unless enough time has passed for it to
    /// plausibly be the next turn (agents without hooks never report
    /// `working`, so the status alone cannot tell the two apart).
    fn generic_attention<F: FnMut(Signal)>(&mut self, transition: Transition, emit: &mut F) {
        if !self.link.is_armed() || self.link.is_hooked() {
            return;
        }
        let now = (self.clock)();
        let repeat = self.status == Status::Waiting
            && self
                .last_attention
                .is_some_and(|last| now.saturating_duration_since(last) < ATTENTION_REPEAT);
        if repeat {
            return;
        }
        self.status = Status::Waiting;
        self.last_attention = Some(now);
        emit(Signal::Transition(transition));
    }

    /// Kitty notification protocol: `99;<metadata>;<payload>`, possibly sent
    /// in chunks that share an `i=` id until a chunk with `d=1` (the default).
    fn handle_osc99(&mut self, pt: &[u8]) -> Option<TerminalNotification> {
        let (meta, payload) = match pt.iter().position(|&c| c == b';') {
            Some(i) => (&pt[..i], &pt[i + 1..]),
            None => (pt, &pt[0..0]),
        };
        let meta = std::str::from_utf8(meta).ok()?;
        let part = kitty_field(meta, "p").unwrap_or("title");
        if part != "title" && part != "body" {
            return None;
        }
        let id = kitty_field(meta, "i").map(str::to_string);
        let done = kitty_field(meta, "d") != Some("0");
        let bytes = if kitty_field(meta, "e") == Some("1") {
            decode_base64(payload)?
        } else {
            payload.to_vec()
        };
        let text = String::from_utf8_lossy(&bytes);
        if self.kitty.id != id {
            self.kitty = KittyPending {
                id,
                ..KittyPending::default()
            };
        }
        let target = if part == "body" {
            &mut self.kitty.body
        } else {
            &mut self.kitty.title
        };
        if target.len() < MAX_NOTIFY_BODY {
            target.push_str(&text);
        }
        if !done {
            return None;
        }
        let KittyPending { title, body, .. } = std::mem::take(&mut self.kitty);
        notification(
            NotificationKind::Osc99,
            Some(title.as_bytes()),
            body.as_bytes(),
        )
    }

    fn match_agent(&self, cmd: &[u8]) -> Option<String> {
        let cmd = std::str::from_utf8(cmd).ok()?;
        detect_agent_in_command(cmd, &self.agents, 0)
    }
}

pub(crate) fn detect_agent_command(cmd: &str) -> Option<String> {
    static AGENTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let allowed = AGENTS.get_or_init(|| DEFAULT_AGENTS.iter().map(|s| (*s).to_string()).collect());
    detect_agent_in_command(cmd, allowed, 0)
}

fn parse_osc7_cwd(pt: &[u8]) -> Option<String> {
    let raw = std::str::from_utf8(pt).ok()?.trim();
    let without_scheme = raw.strip_prefix("file://")?;
    let slash = without_scheme.find('/')?;
    let encoded_path = &without_scheme[slash..];
    let decoded = percent_decode(encoded_path);
    let bytes = decoded.as_bytes();
    let normalized = if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        &decoded[1..]
    } else {
        decoded.as_str()
    };
    let trimmed = if normalized.len() > 1 && !(normalized.len() == 3 && normalized.ends_with(":/"))
    {
        normalized.trim_end_matches('/')
    } else {
        normalized
    };
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn normalize_osc777_agent(raw: &str) -> &str {
    match raw {
        "antigravity" => "agy",
        "cursor-agent" | "agent" => "cursor",
        other => other,
    }
}

#[derive(Clone, Debug)]
struct CmdToken {
    text: String,
    quoted: bool,
}

fn split_command_segments(cmd: &str) -> Vec<&str> {
    let bytes = cmd.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' && matches!(bytes.get(i + 1), Some(b'"' | b'\\')) {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if b == b'\\'
            && matches!(
                bytes.get(i + 1),
                Some(b'\\' | b'"' | b'\'' | b';' | b'|' | b'&' | b'\n')
            )
        {
            i += 2;
            continue;
        }
        match b {
            b'\'' => {
                in_single = true;
                i += 1;
            }
            b'"' => {
                in_double = true;
                i += 1;
            }
            b';' | b'\n' => {
                segments.push(&cmd[start..i]);
                i += 1;
                start = i;
            }
            b'|' => {
                segments.push(&cmd[start..i]);
                i += if bytes.get(i + 1) == Some(&b'|') { 2 } else { 1 };
                start = i;
            }
            b'&' => {
                if bytes.get(i + 1) == Some(&b'&') {
                    segments.push(&cmd[start..i]);
                    i += 2;
                    start = i;
                } else {
                    let prev_gt = i > 0 && bytes[i - 1] == b'>';
                    let next_gt = bytes.get(i + 1) == Some(&b'>');
                    if !prev_gt && !next_gt {
                        segments.push(&cmd[start..i]);
                        i += 1;
                        start = i;
                    } else {
                        i += 1;
                    }
                }
            }
            _ => i += 1,
        }
    }
    if start <= cmd.len() {
        segments.push(&cmd[start..]);
    }
    segments
}

fn tokenize_segment(segment: &str) -> Vec<CmdToken> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut was_quoted = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = segment.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
                continue;
            }
            if ch == '"' {
                in_double = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if ch.is_whitespace() {
            if has_token {
                tokens.push(CmdToken {
                    text: std::mem::take(&mut cur),
                    quoted: was_quoted,
                });
                has_token = false;
                was_quoted = false;
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                has_token = true;
                was_quoted = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
                was_quoted = true;
            }
            _ => {
                cur.push(ch);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(CmdToken {
            text: cur,
            quoted: was_quoted,
        });
    }
    tokens
}

fn is_env_assignment(token: &CmdToken) -> bool {
    if token.quoted {
        return false;
    }
    let Some((name, _)) = token.text.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn detect_agent_in_command(cmd: &str, allowed: &[String], depth: usize) -> Option<String> {
    if depth > MAX_SHELL_UNWRAP_DEPTH {
        return None;
    }
    for segment in split_command_segments(cmd) {
        let tokens = tokenize_segment(segment);
        if let Some(agent) = detect_agent_in_tokens(&tokens, allowed, depth) {
            return Some(agent);
        }
    }
    None
}

fn detect_agent_in_tokens(
    tokens: &[CmdToken],
    allowed: &[String],
    depth: usize,
) -> Option<String> {
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.text.is_empty() {
            i += 1;
            continue;
        }
        if is_env_assignment(tok) {
            i += 1;
            continue;
        }
        if !tok.quoted && matches!(tok.text.as_str(), "(" | "{" | "!") {
            i += 1;
            continue;
        }

        let base_raw = tok.text.rsplit(['/', '\\']).next().unwrap_or(&tok.text);
        let base_no_ext = strip_launcher_extension(base_raw).to_ascii_lowercase();

        // Transparent command prefixes
        if !tok.quoted
            && matches!(
                base_no_ext.as_str(),
                "time" | "builtin" | "command" | "exec" | "nohup" | "setsid"
            )
        {
            i += 1;
            if base_no_ext == "command" {
                while i < tokens.len() && tokens[i].text.starts_with('-') {
                    if matches!(tokens[i].text.as_str(), "-v" | "-V") {
                        return None;
                    }
                    i += 1;
                }
            }
            continue;
        }

        if base_no_ext == "env" {
            i += 1;
            while i < tokens.len() {
                if is_env_assignment(&tokens[i]) {
                    i += 1;
                    continue;
                }
                if tokens[i].text.starts_with('-') {
                    let takes_arg = matches!(tokens[i].text.as_str(), "-u" | "-C" | "-S" | "--unset" | "--chdir");
                    i += 1;
                    if takes_arg && i < tokens.len() {
                        i += 1;
                    }
                    continue;
                }
                break;
            }
            continue;
        }

        if matches!(base_no_ext.as_str(), "sudo" | "doas") {
            i += 1;
            while i < tokens.len() && tokens[i].text.starts_with('-') {
                let takes_arg = matches!(tokens[i].text.as_str(), "-u" | "-g" | "-C" | "-p" | "-r" | "-t");
                i += 1;
                if takes_arg && i < tokens.len() {
                    i += 1;
                }
            }
            continue;
        }

        if base_no_ext == "nice" {
            i += 1;
            while i < tokens.len() && tokens[i].text.starts_with('-') {
                let takes_arg = tokens[i].text == "-n";
                i += 1;
                if takes_arg && i < tokens.len() {
                    i += 1;
                }
            }
            continue;
        }

        if base_no_ext == "caffeinate" {
            i += 1;
            while i < tokens.len() && tokens[i].text.starts_with('-') {
                let takes_arg = matches!(tokens[i].text.as_str(), "-w" | "-t");
                i += 1;
                if takes_arg && i < tokens.len() {
                    i += 1;
                }
            }
            continue;
        }

        // Package runners: npx, bunx, pnpx, uvx, pnpm dlx/exec, yarn dlx/exec, pipx run
        if matches!(base_no_ext.as_str(), "npx" | "bunx" | "pnpx" | "uvx") {
            i += 1;
            while i < tokens.len() && tokens[i].text.starts_with('-') {
                if matches!(tokens[i].text.as_str(), "-p" | "--package" | "--from") {
                    if let Some(pkg) = tokens.get(i + 1) {
                        if let Some(found) = match_package_or_binary(&pkg.text, allowed, true) {
                            return Some(found);
                        }
                    }
                    i += 2;
                    continue;
                }
                i += 1;
            }
            return tokens
                .get(i)
                .and_then(|next| match_package_or_binary(&next.text, allowed, true));
        }

        if matches!(base_no_ext.as_str(), "pnpm" | "yarn") {
            let sub = tokens.get(i + 1)?;
            if matches!(sub.text.as_str(), "dlx" | "exec") {
                i += 2;
                while i < tokens.len() && tokens[i].text.starts_with('-') {
                    i += 1;
                }
                return tokens
                    .get(i)
                    .and_then(|next| match_package_or_binary(&next.text, allowed, true));
            }
            return None;
        }

        if base_no_ext == "pipx" {
            if tokens.get(i + 1).is_some_and(|t| t.text == "run") {
                i += 2;
                while i < tokens.len() && tokens[i].text.starts_with('-') {
                    i += 1;
                }
                return tokens
                    .get(i)
                    .and_then(|next| match_package_or_binary(&next.text, allowed, true));
            }
            return None;
        }

        // Script runtimes: node, bun, deno, tsx
        if matches!(base_no_ext.as_str(), "node" | "bun" | "deno" | "tsx") {
            i += 1;
            while i < tokens.len() && tokens[i].text.starts_with('-') {
                if matches!(tokens[i].text.as_str(), "-e" | "--eval" | "-p" | "--print") {
                    return None;
                }
                i += 1;
            }
            if matches!(base_no_ext.as_str(), "bun" | "deno")
                && tokens.get(i).is_some_and(|t| t.text == "run")
            {
                i += 1;
                while i < tokens.len() && tokens[i].text.starts_with('-') {
                    i += 1;
                }
            }
            return tokens
                .get(i)
                .and_then(|script| match_runtime_script_path(&script.text, allowed));
        }

        // POSIX / Windows / PowerShell wrappers
        if base_no_ext == "cmd" {
            i += 1;
            while i < tokens.len() && tokens[i].text.starts_with('/') {
                i += 1;
            }
            if i >= tokens.len() {
                return None;
            }
            if tokens.len() - i == 1 {
                return detect_agent_in_command(&tokens[i].text, allowed, depth + 1);
            }
            return detect_agent_in_tokens(&tokens[i..], allowed, depth + 1);
        }

        if matches!(base_no_ext.as_str(), "pwsh" | "powershell") {
            i += 1;
            while i < tokens.len() {
                let flag = tokens[i].text.to_ascii_lowercase();
                if matches!(flag.as_str(), "-command" | "-c") {
                    i += 1;
                    break;
                }
                if flag.starts_with('-') {
                    let takes_arg = matches!(
                        flag.as_str(),
                        "-executionpolicy" | "-ep" | "-inputformat" | "-outputformat" | "-workingdirectory" | "-wd"
                    );
                    i += 1;
                    if takes_arg && i < tokens.len() {
                        i += 1;
                    }
                    continue;
                }
                break;
            }
            if i >= tokens.len() {
                return None;
            }
            if tokens.len() - i == 1 && tokens[i].quoted {
                return detect_agent_in_command(&tokens[i].text, allowed, depth + 1);
            }
            return detect_agent_in_tokens(&tokens[i..], allowed, depth + 1);
        }

        if matches!(base_no_ext.as_str(), "sh" | "bash" | "zsh" | "fish" | "dash") {
            i += 1;
            let mut found_c = false;
            while i < tokens.len() && tokens[i].text.starts_with('-') {
                let flag = tokens[i].text.as_str();
                if flag == "-c"
                    || (!flag.starts_with("--") && flag[1..].contains('c'))
                {
                    found_c = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            if found_c {
                return tokens
                    .get(i)
                    .and_then(|script| detect_agent_in_command(&script.text, allowed, depth + 1));
            }
            return None;
        }

        // Two-token CLI subcommands (skipping flags between command and subcommand)
        if base_no_ext == "gh" {
            let sub = tokens[i + 1..]
                .iter()
                .find(|t| !t.text.starts_with('-'))
                .map(|t| t.text.to_ascii_lowercase());
            if sub.as_deref() == Some("copilot") {
                return allowed_agent("copilot", allowed);
            }
            return None;
        }

        if base_no_ext == "cursor" {
            let sub = tokens[i + 1..]
                .iter()
                .find(|t| !t.text.starts_with('-'))
                .map(|t| t.text.to_ascii_lowercase());
            if sub.as_deref() == Some("agent") {
                return allowed_agent("cursor", allowed);
            }
            return None;
        }

        // Primary executable token in command position
        return match_package_or_binary(&tok.text, allowed, false);
    }
    None
}

fn allowed_agent(canonical: &str, allowed: &[String]) -> Option<String> {
    if allowed.iter().any(|a| a == canonical) {
        Some(canonical.to_string())
    } else {
        None
    }
}

fn strip_npm_version(token: &str) -> &str {
    let tail_start = token.rfind(['/', '\\']).map_or(0, |idx| idx + 1);
    if let Some(at_rel) = token[tail_start..].rfind('@') {
        if at_rel > 0 {
            return &token[..tail_start + at_rel];
        }
    }
    token
}

fn match_runtime_script_path(path: &str, allowed: &[String]) -> Option<String> {
    if let Some(found) = match_package_or_binary(path, allowed, true) {
        return Some(found);
    }
    for component in path.split(['/', '\\']).rev() {
        if let Some(found) = canonical_agent_from_name(component, false) {
            return allowed_agent(found, allowed);
        }
    }
    None
}

fn match_package_or_binary(
    raw: &str,
    allowed: &[String],
    allow_package_spec: bool,
) -> Option<String> {
    let clean = if allow_package_spec {
        strip_npm_version(raw)
    } else {
        raw
    };
    let lower = clean.to_ascii_lowercase();
    if let Some((scope, _pkg)) = lower.split_once('/') {
        if allow_package_spec && scope == "@kilocode" {
            return allowed_agent("kilocode", allowed);
        }
    }

    let base = clean.rsplit(['/', '\\']).next().unwrap_or(clean);
    let base_no_ext = strip_launcher_extension(base);
    let base_lower = base_no_ext.to_ascii_lowercase();

    // Reject files with non-launcher extensions (e.g. `claude.txt`, `agent.md`, `pi.py`).
    if base_lower.contains('.') && !allow_package_spec {
        return None;
    }

    if let Some(canonical) = canonical_agent_from_name(&base_lower, allow_package_spec) {
        return allowed_agent(canonical, allowed);
    }

    // Fallback for callers using custom `AgentDetector::with_clock(custom_agents, ...)`.
    for candidate in allowed {
        if base_lower
            .strip_prefix(candidate.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        {
            return Some(candidate.clone());
        }
    }
    None
}

fn canonical_agent_from_name(lower: &str, allow_package_spec: bool) -> Option<&'static str> {
    let matches_prefix = |prefix: &str| {
        lower
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    };

    if matches_prefix("claude") {
        Some("claude")
    } else if matches_prefix("codex") {
        Some("codex")
    } else if matches_prefix("gemini") {
        Some("gemini")
    } else if matches_prefix("opencode") {
        Some("opencode")
    } else if matches_prefix("grok") {
        Some("grok")
    } else if matches_prefix("pi") {
        Some("pi")
    } else if matches_prefix("agy") || matches_prefix("antigravity") {
        Some("agy")
    } else if lower == "agent" || matches_prefix("cursor-agent") {
        Some("cursor")
    } else if matches_prefix("qwen") {
        Some("qwen")
    } else if matches_prefix("copilot") || lower == "github-copilot-cli" {
        Some("copilot")
    } else if matches_prefix("aider") {
        Some("aider")
    } else if lower == "goose" || lower == "goose-cli" {
        Some("goose")
    } else if matches_prefix("amp") && (lower == "amp" || !allow_package_spec) {
        Some("amp")
    } else if matches_prefix("droid") {
        Some("droid")
    } else if lower == "kiro" || lower == "kiro-cli" {
        Some("kiro")
    } else if lower == "crush" {
        Some("crush")
    } else if matches_prefix("cline") {
        Some("cline")
    } else if matches_prefix("auggie") {
        Some("auggie")
    } else if lower == "kimi" || lower == "kimi-cli" {
        Some("kimi")
    } else if lower == "openhands" {
        Some("openhands")
    } else if lower == "plandex" {
        Some("plandex")
    } else if matches_prefix("kilocode") || lower == "kilo" {
        Some("kilocode")
    } else {
        None
    }
}

fn strip_launcher_extension(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for extension in LAUNCHER_EXTENSIONS {
        if lower.ends_with(extension) {
            return &name[..name.len() - extension.len()];
        }
    }
    name
}

fn is_turn_complete_notification(notification: Option<&TerminalNotification>) -> bool {
    let Some(notification) = notification else {
        return false;
    };
    let matches_phrase = |raw: &str| {
        let lower = raw.trim().to_ascii_lowercase();
        lower == "agent turn complete"
            || lower.starts_with("agent turn complete:")
            || lower == "turn complete"
            || lower.starts_with("turn complete:")
            || lower == "task complete"
            || lower.starts_with("task complete:")
            || lower == "response complete"
            || lower.starts_with("response complete:")
    };
    notification.title.as_deref().is_some_and(matches_phrase)
        || matches_phrase(&notification.body)
}

fn is_conemu_command(pt: &[u8]) -> bool {
    let digits = pt.iter().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && (digits == pt.len() || pt[digits] == b';')
}

fn notification(
    kind: NotificationKind,
    title: Option<&[u8]>,
    body: &[u8],
) -> Option<TerminalNotification> {
    let text = |bytes: &[u8], max: usize| clean_text(&String::from_utf8_lossy(bytes), max);
    let title = title.and_then(|title| text(title, MAX_NOTIFY_TITLE));
    let body = text(body, MAX_NOTIFY_BODY);
    match (title, body) {
        (None, None) => None,
        (Some(only), None) => Some(TerminalNotification {
            kind,
            title: None,
            body: only,
        }),
        (title, Some(body)) => Some(TerminalNotification { kind, title, body }),
    }
}

fn kitty_field<'a>(meta: &'a str, key: &str) -> Option<&'a str> {
    meta.split(':')
        .filter_map(|field| field.split_once('='))
        .find_map(|(name, value)| (name == key).then_some(value))
}

fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut bits = 0u32;
    let mut count = 0u8;
    for &byte in input {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 1;
        if count == 4 {
            out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
            bits = 0;
            count = 0;
        }
    }
    match count {
        0 => {}
        2 => out.push((bits >> 4) as u8),
        3 => out.extend_from_slice(&[(bits >> 10) as u8, (bits >> 2) as u8]),
        _ => return None,
    }
    Some(out)
}
#[cfg(test)]
#[path = "tests/agent_detect.rs"]
mod tests;

#[cfg(test)]
#[test]
fn delayed_hook_is_invalidated_by_exit_and_stays_invalid_after_restart() {
    let link = AgentLink::new();
    let (_, old) = link.apply_hook("claude", HookIntent::Finished);
    let old = old.unwrap();
    assert!(link.is_current_run(old));
    assert!(link.disarm());
    assert!(!link.is_current_run(old));
    let (_, new) = link.apply_hook("claude", HookIntent::Finished);
    assert!(link.is_current_run(new.unwrap()));
    assert!(!link.is_current_run(old));
}
