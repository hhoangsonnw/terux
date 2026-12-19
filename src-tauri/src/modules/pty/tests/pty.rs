use super::session::{Host, spawn_with};
use super::*;
use portable_pty::CommandBuilder;
use std::time::{Duration, Instant};

fn open(state: &Arc<PtyState>, id: u32, owner: &str) -> Arc<Session> {
    open_in_pane(state, id, owner, None)
}

fn open_in_pane(state: &Arc<PtyState>, id: u32, owner: &str, pane_id: Option<u32>) -> Arc<Session> {
    let reaper = state.clone();
    let session = spawn_with(
        Host {
            id,
            owner: Arc::from(owner),
            hub: state.hub.clone(),
            class: PresentationClass::Hidden,
            signal: Arc::new(|_| {}),
            notify: Arc::new(|_| {}),
            pane_id,
            link: agent_detect::AgentLink::new(),
            input_metrics: Arc::new(super::agent_monitor::InputMetrics::default()),
            on_input: None,
            close_agent: None,
            commit_open: None,
            reap: Box::new(move || {
                if let Some(session) = reaper.take(id) {
                    session::drop_session(session);
                }
            }),
            colors: None,
            #[cfg(feature = "native-vt")]
            native: None,
        },
        PtySize::default(),
        || {
            let mut command = CommandBuilder::new("/bin/sh");
            command.arg("-c");
            command.arg("sleep 30");
            Ok(command)
        },
    )
    .unwrap();
    state.sessions.write().unwrap().insert(id, session.clone());
    session
}

fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn presentation_batches_are_bounded_at_the_boundary() {
    assert!(check_presentation_batch(&[]).is_ok());
    assert!(check_presentation_batch(&vec![1; MAX_PRESENTATION_BATCH]).is_ok());
    assert!(check_presentation_batch(&vec![1; MAX_PRESENTATION_BATCH + 1]).is_err());
}

#[test]
fn reloading_a_page_stops_its_terminals_streaming_but_leaves_them_for_pty_close_all() {
    let state = Arc::new(PtyState::default());
    let main = open(&state, 1, "main");
    let other = open(&state, 2, "settings");
    state.reset_webview("main");
    wait_for("main's output to close", || main.queue_closed());
    assert!(!other.queue_closed());
    // Both sessions are still registered: only pty_close_all reaps them.
    assert_eq!(state.sessions.read().unwrap().len(), 2);
    for id in [1, 2] {
        if let Some(session) = state.take(id) {
            reap(id, session, "test cleanup");
        }
    }
}

#[tokio::test]
async fn a_pane_resolves_to_its_newest_live_terminal_only() {
    let state = Arc::new(PtyState::default());
    let first = open_in_pane(&state, 1, "main", Some(7));
    let other = open_in_pane(&state, 2, "main", Some(8));
    let unbound = open(&state, 3, "main");
    assert_eq!(state.pane_target(7, Some(1)).map(|t| t.pty_id), Some(1));
    assert_eq!(state.pane_target(8, Some(2)).map(|t| t.pty_id), Some(2));
    assert!(state.pane_target(9, Some(3)).is_none());

    // A respawn in the same pane wins over the older terminal.
    let respawn = open_in_pane(&state, 4, "main", Some(7));
    let target = state.pane_target(7, Some(4)).unwrap();
    assert_eq!(target.pty_id, 4);
    assert_eq!(&*target.owner, "main");
    assert!(std::sync::Arc::ptr_eq(&target.link, &respawn.link));
    assert!(state.pane_target(7, Some(1)).is_none());

    // Window-local leaf ids can be identical.
    let second_window = open_in_pane(&state, 5, "second", Some(7));
    assert_eq!(&*state.pane_target(7, Some(4)).unwrap().owner, "main");
    assert_eq!(&*state.pane_target(7, Some(5)).unwrap().owner, "second");
    assert_eq!(state.pane_pty("main", 7), Some(4));
    assert_eq!(state.pane_pty("second", 7), Some(5));
    assert_eq!(state.pane_pty("unknown", 7), None);
    let (_stop, cancel) = tokio::sync::watch::channel(false);
    for (pane, pty) in [(7, 1), (7, 5), (8, 4)] {
        assert_eq!(
            state
                .write_owned("main", pane, pty, Vec::new(), cancel.clone())
                .await,
            Err("agent terminal is no longer available".into())
        );
    }

    // A closed or finished terminal is no longer reachable.
    drop(state.take(4));
    assert_eq!(state.pane_target(7, Some(1)).map(|t| t.pty_id), Some(1));
    first.finished.store(true, Ordering::Release);
    assert!(state.pane_target(7, Some(1)).is_none());
    let _ = (other, unbound, second_window);
    for id in [1, 2, 3, 5] {
        if let Some(session) = state.take(id) {
            reap(id, session, "test cleanup");
        }
    }
}

#[test]
fn provisional_pane_cleanup_disarms_only_its_own_pending_opens() {
    let state = PtyState::default();
    state
        .begin_open(1, Arc::from("main"), Some(9), || true)
        .unwrap();
    state
        .begin_open(2, Arc::from("main"), Some(10), || true)
        .unwrap();
    state
        .begin_open(3, Arc::from("other"), Some(9), || true)
        .unwrap();

    state.close_owned_pane("main", 9);
    let pending = state.pending_opens.lock().unwrap();
    assert!(!pending.contains_key(&1));
    assert!(pending.contains_key(&2));
    assert!(pending.contains_key(&3));
}

#[test]
fn destroying_a_webview_invalidates_its_pending_opens_before_publication() {
    let state = Arc::new(PtyState::default());
    let session = open(&state, 1, "survivor");
    state
        .begin_open(2, Arc::from("main"), None, || true)
        .unwrap();
    state
        .begin_open(3, Arc::from("survivor"), None, || true)
        .unwrap();

    state.destroy_webview("main");
    assert!(
        state
            .finish_open(2, &session, || panic!("published after destruction"))
            .is_err()
    );
    assert!(
        state
            .begin_open(4, Arc::from("main"), None, || false)
            .is_err()
    );
    assert!(state.pending_opens.lock().unwrap().contains_key(&3));
    assert!(!state.sessions.read().unwrap().contains_key(&2));

    if let Some(session) = state.take(1) {
        reap(1, session, "test cleanup");
    }
}

#[test]
fn destroying_a_webview_closes_exactly_its_terminals() {
    let state = Arc::new(PtyState::default());
    let doomed = open(&state, 1, "main");
    let survivor = open(&state, 2, "settings");
    let pid = doomed.shell_pid as i32;
    drop(doomed);
    state.destroy_webview("main");
    assert!(state.sessions.read().unwrap().get(&1).is_none());
    assert!(state.sessions.read().unwrap().get(&2).is_some());
    wait_for("the shell to be killed", || unsafe {
        let mut status = 0;
        libc::waitpid(pid, &mut status, libc::WNOHANG) == pid || libc::kill(pid, 0) != 0
    });
    assert!(!survivor.queue_closed());
    if let Some(session) = state.take(2) {
        reap(2, session, "test cleanup");
    }
}

#[test]
fn broadcast_group_normalizes_peers_and_cleans_up_closed_sessions() {
    let state = Arc::new(PtyState::default());
    let first = open(&state, 1, "main");
    let second = open(&state, 2, "main");
    let other_window = open(&state, 3, "settings");

    // Filters duplicates and foreign webviews, requires >= 2 peers
    assert!(
        state
            .normalize_broadcast_ids("main", vec![1, 1, 3])
            .is_empty()
    );
    let group = state.normalize_broadcast_ids("main", vec![1, 2, 1, 3]);
    assert_eq!(group, vec![1, 2]);
    *state.broadcast_group.write().unwrap() = group;

    let peers = state.broadcast_peers(1, Some("main"));
    assert_eq!(peers.len(), 1);
    assert!(Arc::ptr_eq(&peers[0], &second));

    // Closing a session removes it from the broadcast group automatically
    if let Some(taken) = state.take(2) {
        assert!(!state.broadcast_group.read().unwrap().contains(&2));
        assert!(state.broadcast_peers(1, Some("main")).is_empty());
        reap(2, taken, "test cleanup");
    }
    if let Some(taken) = state.take(1) {
        drop(first);
        reap(1, taken, "test cleanup");
    }
    if let Some(taken) = state.take(3) {
        drop(other_window);
        reap(3, taken, "test cleanup");
    }
}

#[test]
fn recent_exits_records_codes_and_caps_at_limit() {
    let state = PtyState::default();
    for id in 1..=(MAX_RECENT_EXITS as u32 + 5) {
        state.record_exit(id, (id % 3) as i32);
    }
    assert_eq!(state.recent_exits.lock().unwrap().len(), MAX_RECENT_EXITS);
    assert_eq!(state.recent_exit_code(1), None);
    assert_eq!(state.recent_exit_code(5), None);
    assert_eq!(state.recent_exit_code(6), Some(0));
    assert_eq!(
        state.recent_exit_code(MAX_RECENT_EXITS as u32 + 5),
        Some(((MAX_RECENT_EXITS as u32 + 5) % 3) as i32)
    );
}

#[test]
fn write_pane_blocking_runs_from_non_tokio_thread() {
    let state = Arc::new(PtyState::default());
    let session = open_in_pane(&state, 1, "main", Some(42));

    let writer_state = Arc::clone(&state);
    let result = std::thread::spawn(move || {
        writer_state.write_pane_blocking(
            "main",
            42,
            Some(1),
            b"hi\n".to_vec(),
            Duration::from_secs(2),
        )
    })
    .join()
    .expect("write_pane_blocking must not panic outside a Tokio runtime");

    assert_eq!(result, Ok(1));

    if let Some(taken) = state.take(1) {
        drop(session);
        reap(1, taken, "test cleanup");
    }
}
