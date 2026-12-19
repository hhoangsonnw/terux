use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Manager};
use terax_state::agents::reducer::{AgentState, Provenance, SignalKind};
use tokio::sync::Notify;

use super::PtyState;
use super::agent_screen::{
    InputAct, ScreenAssessment, ScreenVerdict, classify_screen_tail,
};
use super::foreground;
use crate::modules::agent_state;

const MONITOR_POLL_INTERVAL: Duration = Duration::from_millis(400);
const SETTLE_QUIET_MS: u64 = 1_100;
const POST_SUBMIT_MIN_MS: u64 = 900;
const POST_INTERRUPT_GRACE_MS: u64 = 400;
const TYPING_ECHO_GRACE_MS: u64 = 700;
const EXIT_MIN_ARMED_MS: u64 = 600;
const FG_PROBE_ATTEMPTS: u8 = 8;
const TAIL_LINES: u32 = 24;

#[derive(Default)]
pub(crate) struct InputMetrics {
    pub last_submit_ms: AtomicU64,
    pub last_interrupt_ms: AtomicU64,
    pub last_typing_ms: AtomicU64,
    pub last_choice_ms: AtomicU64,
    pub pending_fg_probes: AtomicU8,
}

impl InputMetrics {
    pub(crate) fn record(&self, act: InputAct, unarmed: bool, now_ms: u64) {
        match act {
            InputAct::None => {}
            InputAct::Typing => {
                self.last_typing_ms.store(now_ms, Ordering::Release);
            }
            InputAct::Choice => {
                self.last_choice_ms.store(now_ms, Ordering::Release);
            }
            InputAct::Submit => {
                self.last_submit_ms.store(now_ms, Ordering::Release);
                if unarmed {
                    self.pending_fg_probes
                        .store(FG_PROBE_ATTEMPTS, Ordering::Release);
                }
            }
            InputAct::Interrupt => {
                self.last_interrupt_ms.store(now_ms, Ordering::Release);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SessionTracker {
    pub initialized: bool,
    pub first_seen_armed_ms: u64,
    pub last_output_seq: u64,
    pub last_fingerprint: u64,
    pub fingerprint_since_ms: u64,
    pub last_handled_submit_ms: u64,
    pub last_handled_choice_ms: u64,
    pub last_handled_interrupt_ms: u64,
    pub active_turn_interrupted: bool,
    pub last_settled_fingerprint: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct MonitorInput {
    pub agent_state: AgentState,
    pub provenance: Provenance,
    pub output_seq: u64,
    pub last_output_ms_ago: u64,
    pub last_submit_ms: u64,
    pub last_interrupt_ms: u64,
    pub last_typing_ms: u64,
    pub last_choice_ms: u64,
    pub tail: String,
}

pub(crate) fn evaluate_armed_tick(
    tracker: &mut SessionTracker,
    input: &MonitorInput,
    now_ms: u64,
) -> Option<(SignalKind, Option<String>)> {
    let assessment: ScreenAssessment =
        classify_screen_tail(&input.tail, tracker.active_turn_interrupted);

    if !tracker.initialized {
        tracker.initialized = true;
        tracker.first_seen_armed_ms = now_ms;
        tracker.last_output_seq = input.output_seq;
        tracker.last_fingerprint = assessment.fingerprint;
        tracker.fingerprint_since_ms = now_ms;
        tracker.last_handled_submit_ms = input.last_submit_ms;
        tracker.last_handled_choice_ms = input.last_choice_ms;
        tracker.last_handled_interrupt_ms = input.last_interrupt_ms;
    }

    let prev_fingerprint = tracker.last_fingerprint;
    if assessment.fingerprint != tracker.last_fingerprint {
        tracker.last_fingerprint = assessment.fingerprint;
        tracker.fingerprint_since_ms = now_ms;
        tracker.last_settled_fingerprint = None;
    }
    tracker.last_output_seq = input.output_seq;

    if input.last_interrupt_ms > tracker.last_handled_interrupt_ms {
        tracker.last_handled_interrupt_ms = input.last_interrupt_ms;
        tracker.active_turn_interrupted = true;
        tracker.last_settled_fingerprint = None;
        tracker.fingerprint_since_ms = now_ms;
    }

    if input.last_submit_ms > tracker.last_handled_submit_ms {
        tracker.last_handled_submit_ms = input.last_submit_ms;
        tracker.active_turn_interrupted = false;
        tracker.last_settled_fingerprint = None;
        tracker.fingerprint_since_ms = now_ms;
        let can_mark_working = input.provenance != Provenance::Hook
            || matches!(
                input.agent_state,
                AgentState::NeedsInput | AgentState::NeedsApproval
            );
        if can_mark_working && input.agent_state != AgentState::Working {
            return Some((SignalKind::Working, None));
        }
        return None;
    }

    if input.last_choice_ms > tracker.last_handled_choice_ms {
        tracker.last_handled_choice_ms = input.last_choice_ms;
        if matches!(
            input.agent_state,
            AgentState::NeedsInput | AgentState::NeedsApproval
        ) {
            tracker.active_turn_interrupted = false;
            tracker.last_settled_fingerprint = None;
            tracker.fingerprint_since_ms = now_ms;
            return Some((SignalKind::Working, None));
        }
    }

    if assessment.verdict == ScreenVerdict::Progressing {
        let within_interrupt_grace = tracker.active_turn_interrupted
            && input.last_interrupt_ms > 0
            && now_ms.saturating_sub(input.last_interrupt_ms) < POST_INTERRUPT_GRACE_MS;
        if within_interrupt_grace {
            return None;
        }
        tracker.active_turn_interrupted = false;
        tracker.last_settled_fingerprint = None;
        let can_mark_working = input.provenance != Provenance::Hook
            || matches!(
                input.agent_state,
                AgentState::NeedsInput | AgentState::NeedsApproval
            );
        if can_mark_working && input.agent_state != AgentState::Working {
            return Some((SignalKind::Working, None));
        }
        return None;
    }

    let stable_ms = now_ms.saturating_sub(tracker.fingerprint_since_ms);
    let submit_ready = input.last_submit_ms == 0
        || now_ms.saturating_sub(input.last_submit_ms) >= POST_SUBMIT_MIN_MS;
    if stable_ms < SETTLE_QUIET_MS || input.last_output_ms_ago < SETTLE_QUIET_MS || !submit_ready {
        if assessment.fingerprint != prev_fingerprint
            && input.provenance != Provenance::Hook
            && input.agent_state != AgentState::Working
        {
            let likely_typing_echo = input.last_typing_ms > 0
                && now_ms.saturating_sub(input.last_typing_ms) < TYPING_ECHO_GRACE_MS
                && (input.last_submit_ms == 0
                    || now_ms.saturating_sub(input.last_submit_ms) > 1_500);
            if !likely_typing_echo {
                return Some((SignalKind::Working, None));
            }
        }
        return None;
    }

    if tracker.last_settled_fingerprint == Some(assessment.fingerprint) {
        return None;
    }

    let (kind, detail) = match assessment.verdict {
        ScreenVerdict::RateLimited(d) => (SignalKind::RateLimited, d),
        ScreenVerdict::Asking {
            approval: true,
            detail: d,
        } => (SignalKind::Approval, d),
        ScreenVerdict::Asking {
            approval: false,
            detail: d,
        } => (SignalKind::Attention, d),
        ScreenVerdict::Canceled(d) => (SignalKind::Canceled, d),
        ScreenVerdict::Failed(d) => (SignalKind::Failed, d),
        ScreenVerdict::Finished => (SignalKind::Finished, None),
        ScreenVerdict::Progressing => unreachable!(),
    };
    tracker.last_settled_fingerprint = Some(assessment.fingerprint);
    tracker.active_turn_interrupted = false;

    if input.provenance == Provenance::Hook {
        let active = matches!(
            input.agent_state,
            AgentState::Starting
                | AgentState::Working
                | AgentState::NeedsInput
                | AgentState::NeedsApproval
        );
        if active && matches!(kind, SignalKind::Canceled | SignalKind::RateLimited) {
            return Some((kind, detail));
        }
        return None;
    }

    Some((kind, detail))
}

struct MonitorResetGuard<'a> {
    flag: &'a AtomicBool,
    armed: bool,
}

impl<'a> MonitorResetGuard<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        Self { flag, armed: true }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for MonitorResetGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(false, Ordering::Release);
        }
    }
}

pub(crate) fn wake(app: &AppHandle) {
    let Some(pty_state) = app.try_state::<PtyState>() else {
        return;
    };
    if pty_state
        .monitor_active
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let app_handle = app.clone();
        let active = pty_state.monitor_active.clone();
        let notify = pty_state.monitor_notify.clone();
        tauri::async_runtime::spawn(async move {
            run_loop(app_handle, active, notify).await;
        });
    } else {
        pty_state.monitor_notify.notify_one();
    }
}

async fn run_loop(app: AppHandle, active: Arc<AtomicBool>, notify: Arc<Notify>) {
    let mut guard = MonitorResetGuard::new(&active);
    let mut trackers: HashMap<u32, SessionTracker> = HashMap::new();
    loop {
        let app_poll = app.clone();
        let (next_trackers, keep_running) = tauri::async_runtime::spawn_blocking(move || {
            let keep = poll_once(&app_poll, &mut trackers);
            (trackers, keep)
        })
        .await
        .unwrap_or_else(|_| (HashMap::new(), false));
        trackers = next_trackers;

        if !keep_running {
            guard.disarm();
            active.store(false, Ordering::Release);
            if has_pending_work(&app)
                && active
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                guard.arm();
                continue;
            }
            return;
        }

        tokio::select! {
            _ = tokio::time::sleep(MONITOR_POLL_INTERVAL) => {}
            _ = notify.notified() => {}
        }
    }
}

fn has_pending_work(app: &AppHandle) -> bool {
    let Some(pty_state) = app.try_state::<PtyState>() else {
        return false;
    };
    let sessions = pty_state.sessions.read().unwrap();
    sessions.values().any(|s| {
        !s.finished.load(Ordering::Acquire)
            && (s.link.is_armed() || s.input_metrics.pending_fg_probes.load(Ordering::Acquire) > 0)
    })
}

fn poll_once(app: &AppHandle, trackers: &mut HashMap<u32, SessionTracker>) -> bool {
    let Some(pty_state) = app.try_state::<PtyState>() else {
        return false;
    };
    let live: Vec<(u32, Arc<super::session::Session>)> = {
        let sessions = pty_state.sessions.read().unwrap();
        sessions
            .iter()
            .filter(|(_, s)| !s.finished.load(Ordering::Acquire))
            .map(|(id, s)| (*id, Arc::clone(s)))
            .collect()
    };

    let mut active_ids = HashSet::with_capacity(live.len());
    let mut keep_running = false;
    let now_ms = super::session::monotonic_ms();

    for (pty_id, session) in live {
        if !session.link.is_armed() {
            let probes = session
                .input_metrics
                .pending_fg_probes
                .load(Ordering::Acquire);
            if probes == 0 {
                continue;
            }
            keep_running = true;
            if session.shell_pid != 0 {
                if let Some(agent) = foreground::detect_foreground_agent(session.shell_pid) {
                    if session.link.arm_process() {
                        session
                            .input_metrics
                            .pending_fg_probes
                            .store(0, Ordering::Release);
                        let cwd = session.link.cwd();
                        agent_state::terminal_sync(
                            app,
                            pty_id,
                            SignalKind::Started,
                            Some(&agent),
                            cwd.as_deref(),
                            None,
                        );
                        active_ids.insert(pty_id);
                        trackers.entry(pty_id).or_default();
                        continue;
                    }
                }
            }
            session
                .input_metrics
                .pending_fg_probes
                .store(probes.saturating_sub(1), Ordering::Release);
            continue;
        }

        if session.input_metrics.pending_fg_probes.load(Ordering::Relaxed) != 0 {
            session
                .input_metrics
                .pending_fg_probes
                .store(0, Ordering::Release);
        }
        keep_running = true;
        active_ids.insert(pty_id);
        let tracker = trackers.entry(pty_id).or_default();

        if session.shell_pid != 0
            && tracker.initialized
            && now_ms.saturating_sub(tracker.first_seen_armed_ms) >= EXIT_MIN_ARMED_MS
            && !foreground::shell_has_children(session.shell_pid)
            && !foreground::pid_is_agent(session.shell_pid)
        {
            session.link.disarm_process();
            session
                .input_metrics
                .pending_fg_probes
                .store(0, Ordering::Release);
            agent_state::terminal_sync(app, pty_id, SignalKind::Exited, None, None, None);
            active_ids.remove(&pty_id);
            trackers.remove(&pty_id);
            continue;
        }

        let Some(snapshot) = agent_state::pty_monitor_snapshot(app, &session.owner, pty_id)
        else {
            let cwd = session.link.cwd();
            agent_state::terminal_sync(
                app,
                pty_id,
                SignalKind::Started,
                None,
                cwd.as_deref(),
                None,
            );
            continue;
        };

        let tail = session.read_monitor_tail(TAIL_LINES).unwrap_or_default();
        let monitor_input = MonitorInput {
            agent_state: snapshot.state,
            provenance: snapshot.provenance,
            output_seq: session.output_seq(),
            last_output_ms_ago: session.last_output_ms_ago(),
            last_submit_ms: session.input_metrics.last_submit_ms.load(Ordering::Acquire),
            last_interrupt_ms: session
                .input_metrics
                .last_interrupt_ms
                .load(Ordering::Acquire),
            last_typing_ms: session.input_metrics.last_typing_ms.load(Ordering::Acquire),
            last_choice_ms: session.input_metrics.last_choice_ms.load(Ordering::Acquire),
            tail,
        };

        if let Some((kind, detail)) = evaluate_armed_tick(tracker, &monitor_input, now_ms) {
            let cwd = session.link.cwd();
            agent_state::terminal_sync(
                app,
                pty_id,
                kind,
                None,
                cwd.as_deref(),
                detail.as_deref(),
            );
        }
    }

    trackers.retain(|id, _| active_ids.contains(id));
    keep_running
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(
        state: AgentState,
        provenance: Provenance,
        tail: &str,
        submit_ms: u64,
        output_ms_ago: u64,
    ) -> MonitorInput {
        MonitorInput {
            agent_state: state,
            provenance,
            output_seq: 1,
            last_output_ms_ago: output_ms_ago,
            last_submit_ms: submit_ms,
            last_interrupt_ms: 0,
            last_typing_ms: 0,
            last_choice_ms: 0,
            tail: tail.to_string(),
        }
    }

    #[test]
    fn transitions_immediately_on_submit_suppresses_typing_echo_and_settles_on_idle_prompt() {
        let mut tracker = SessionTracker::default();
        let initial = input(AgentState::Done, Provenance::Process, "> ", 100, 2_000);
        assert_eq!(evaluate_armed_tick(&mut tracker, &initial, 500), None);

        let mut submitted = initial.clone();
        submitted.last_submit_ms = 600;
        submitted.last_output_ms_ago = 10;
        assert_eq!(
            evaluate_armed_tick(&mut tracker, &submitted, 600),
            Some((SignalKind::Working, None))
        );

        let spinning = input(
            AgentState::Working,
            Provenance::Process,
            "Thinking...\nesc to interrupt\n",
            600,
            1_500,
        );
        assert_eq!(evaluate_armed_tick(&mut tracker, &spinning, 2_200), None);

        let settled_first_poll = input(
            AgentState::Working,
            Provenance::Process,
            "Done fixing.\n> ",
            600,
            200,
        );
        assert_eq!(
            evaluate_armed_tick(&mut tracker, &settled_first_poll, 2_600),
            None
        );

        let mut settled_quiet = settled_first_poll.clone();
        settled_quiet.last_output_ms_ago = 1_400;
        assert_eq!(
            evaluate_armed_tick(&mut tracker, &settled_quiet, 3_800),
            Some((SignalKind::Finished, None))
        );
        assert_eq!(evaluate_armed_tick(&mut tracker, &settled_quiet, 4_200), None);

        // User typing at prompt does not bounce Finished -> Working.
        let mut typing_at_prompt = settled_quiet;
        typing_at_prompt.agent_state = AgentState::Done;
        typing_at_prompt.last_typing_ms = 5_000;
        typing_at_prompt.tail = "Done fixing.\n> how do ".to_string();
        typing_at_prompt.last_output_ms_ago = 50;
        assert_eq!(
            evaluate_armed_tick(&mut tracker, &typing_at_prompt, 5_050),
            None
        );
    }

    #[test]
    fn recognizes_asking_choice_resume_interrupt_cancel_and_rate_limit() {
        let mut tracker = SessionTracker::default();
        let ask = input(
            AgentState::Working,
            Provenance::Process,
            "Do you want to proceed? [Y/n]\n",
            100,
            1_500,
        );
        assert_eq!(evaluate_armed_tick(&mut tracker, &ask, 500), None);
        assert!(matches!(
            evaluate_armed_tick(&mut tracker, &ask, 1_700),
            Some((SignalKind::Approval, Some(_)))
        ));

        let mut chose = ask.clone();
        chose.agent_state = AgentState::NeedsApproval;
        chose.last_choice_ms = 1_800;
        assert_eq!(
            evaluate_armed_tick(&mut tracker, &chose, 1_800),
            Some((SignalKind::Working, None))
        );

        let mut interrupt = chose.clone();
        interrupt.agent_state = AgentState::Working;
        interrupt.last_interrupt_ms = 2_000;
        assert_eq!(evaluate_armed_tick(&mut tracker, &interrupt, 2_050), None);

        let mut settled_after_interrupt = interrupt.clone();
        settled_after_interrupt.tail = "Done fixing.\n> ".to_string();
        settled_after_interrupt.last_output_ms_ago = 1_200;
        assert_eq!(evaluate_armed_tick(&mut tracker, &settled_after_interrupt, 2_100), None);
        assert!(matches!(
            evaluate_armed_tick(&mut tracker, &settled_after_interrupt, 3_300),
            Some((SignalKind::Canceled, Some(_)))
        ));

        let mut limited = settled_after_interrupt.clone();
        limited.last_submit_ms = 4_000;
        limited.agent_state = AgentState::Working;
        assert_eq!(evaluate_armed_tick(&mut tracker, &limited, 4_000), None);
        limited.tail = "You've hit your usage limit. Try again later.\n".to_string();
        limited.last_output_ms_ago = 100;
        assert_eq!(evaluate_armed_tick(&mut tracker, &limited, 4_200), None);
        limited.last_output_ms_ago = 1_300;
        assert!(matches!(
            evaluate_armed_tick(&mut tracker, &limited, 5_400),
            Some((SignalKind::RateLimited, Some(_)))
        ));
    }

    #[test]
    fn bridges_hooked_cancel_and_asking_without_overwriting_normal_hook_done() {
        let mut tracker = SessionTracker::default();
        let mut hooked_idle = input(AgentState::Working, Provenance::Hook, "> ", 100, 1_500);
        assert_eq!(evaluate_armed_tick(&mut tracker, &hooked_idle, 500), None);
        // Hooked agent settled at prompt without interrupt/rate-limit returns None.
        assert_eq!(evaluate_armed_tick(&mut tracker, &hooked_idle, 1_700), None);

        // Hooked agent interrupted in terminal bridges Working -> Canceled.
        hooked_idle.last_submit_ms = 2_000;
        assert_eq!(evaluate_armed_tick(&mut tracker, &hooked_idle, 2_000), None);
        hooked_idle.last_interrupt_ms = 2_100;
        assert_eq!(evaluate_armed_tick(&mut tracker, &hooked_idle, 2_150), None);
        hooked_idle.tail = "Interrupted by user\n> ".to_string();
        assert_eq!(evaluate_armed_tick(&mut tracker, &hooked_idle, 2_200), None);
        assert!(matches!(
            evaluate_armed_tick(&mut tracker, &hooked_idle, 3_400),
            Some((SignalKind::Canceled, Some(_)))
        ));
    }
}
