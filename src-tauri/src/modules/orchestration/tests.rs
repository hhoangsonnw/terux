use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use terax_control_protocol::{
    METHOD_ORCH_GATE_CREATE, METHOD_ORCH_GATE_LIST, METHOD_ORCH_GATE_RESOLVE,
    METHOD_ORCH_GATE_WAIT, METHOD_ORCH_MESSAGE_ASK, METHOD_ORCH_MESSAGE_CHECK,
    METHOD_ORCH_MESSAGE_REPLY, METHOD_ORCH_MESSAGE_SEND, METHOD_ORCH_RUN_CLOSE,
    METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST, METHOD_ORCH_RUN_SHOW, METHOD_ORCH_TASK_CREATE,
    METHOD_ORCH_TASK_LIST, METHOD_ORCH_TASK_UPDATE, METHOD_ORCH_WORKER_DONE,
    METHOD_ORCH_WORKER_LIST, METHOD_ORCH_WORKER_READ, METHOD_ORCH_WORKER_RELEASE,
    METHOD_ORCH_WORKER_SHOW, METHOD_ORCH_WORKER_START, METHOD_ORCH_WORKER_STOP,
};
use terax_orchestration::{CreateDispatchInput, DispatchStatus, OrchHub, RegisterWorkerInput, TerminalState};
use terax_state::agents::reducer::AgentState;

use super::handlers::dispatch_core;
use super::launcher::{
    MAX_INLINE_PREAMBLE_BYTES, PreambleContext, build_launch_plan, classify_liveness,
    posix_single_quote,
};
use super::worker_ops::{PaneProbe, SpacePlacement, TerminalSpawned, WorkerHost, dispatch_worker};

#[test]
fn handler_run_task_and_default_run_resolution_flow() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("orch.sqlite3")).unwrap();

    let (created_run, changed) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Build feature X" }),
        Some(10),
    )
    .unwrap();
    let run_id = created_run["run"]["id"].as_str().unwrap().to_owned();
    assert_eq!(changed.as_deref(), Some(run_id.as_str()));

    let (list_res, list_changed) =
        dispatch_core(&hub, METHOD_ORCH_RUN_LIST, Value::Null, Some(10)).unwrap();
    assert_eq!(list_changed, None);
    assert_eq!(list_res["runs"].as_array().unwrap().len(), 1);

    // Omitting runId resolves to pane 10's bound coordinator run
    let (task_res, task_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "Step 1", "spec": "Do step 1" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(task_changed.as_deref(), Some(run_id.as_str()));
    let task_id = task_res["task"]["id"].as_str().unwrap().to_owned();

    let (tasks_res, _) = dispatch_core(&hub, METHOD_ORCH_TASK_LIST, Value::Null, Some(10)).unwrap();
    assert_eq!(tasks_res["tasks"].as_array().unwrap().len(), 1);

    let (updated_res, upd_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_UPDATE,
        json!({ "taskId": task_id, "status": "in_progress", "note": "started" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(upd_changed.as_deref(), Some(run_id.as_str()));
    assert_eq!(updated_res["task"]["status"], "in_progress");

    let (show_res, show_changed) =
        dispatch_core(&hub, METHOD_ORCH_RUN_SHOW, Value::Null, Some(10)).unwrap();
    assert_eq!(show_changed, None);
    assert_eq!(show_res["run"]["id"], run_id);
    assert_eq!(show_res["tasks"].as_array().unwrap().len(), 1);

    let (closed_res, close_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CLOSE,
        json!({ "runId": run_id }),
        Some(10),
    )
    .unwrap();
    assert_eq!(close_changed.as_deref(), Some(run_id.as_str()));
    assert_eq!(closed_res["run"]["status"], "closed");

    let late_err = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": run_id, "title": "Late", "spec": "Fail" }),
        Some(10),
    )
    .unwrap_err();
    assert_eq!(late_err.code(), "run_closed");
}

#[test]
fn handler_enforces_wrong_terminal_and_missing_run() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("auth.sqlite3")).unwrap();

    // Unbound pane calling without runId -> run_not_found
    let missing = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "Orphan", "spec": "S" }),
        Some(99),
    )
    .unwrap_err();
    assert_eq!(missing.code(), "run_not_found");

    let (run_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Auth" }),
        Some(10),
    )
    .unwrap();
    let run_id = run_val["run"]["id"].as_str().unwrap().to_owned();

    let (task_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "Work", "spec": "Do work" }),
        Some(10),
    )
    .unwrap();
    let task_id = task_val["task"]["id"].as_str().unwrap().to_owned();

    let dsp_id = hub
        .write(|store| {
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: task_id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 20,
                tab_id: 2,
                space_id: "sp-1".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: Some("wt".into()),
                project_id: None,
                agent: "claude".into(),
            })?;
            Ok(dsp.id)
        })
        .unwrap();

    // Wrong pane calling worker_done, ask, check(dispatchId)
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_WORKER_DONE,
            json!({
                "taskId": task_id,
                "dispatchId": dsp_id,
                "outcome": "succeeded",
                "summary": "spoof"
            }),
            Some(99),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_ASK,
            json!({ "dispatchId": dsp_id, "body": "spoof" }),
            Some(99),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_CHECK,
            json!({ "dispatchId": dsp_id }),
            Some(99),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );

    // Worker asking from real pane creates message, wrong pane cannot reply
    let (ask_res, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_ASK,
        json!({ "body": "Real question", "timeoutMs": 0 }),
        Some(20),
    )
    .unwrap();
    let msg_id = ask_res["messageId"].as_str().unwrap().to_owned();

    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_REPLY,
            json!({ "messageId": msg_id, "body": "spoof reply" }),
            Some(20),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );

    // Non-coordinator pane cannot close run
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_RUN_CLOSE,
            json!({ "runId": run_id }),
            Some(20),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
}

#[test]
fn handler_mailbox_ask_reply_and_worker_done_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(OrchHub::open(dir.path().join("e2e.sqlite3")).unwrap());

    let (run_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "E2E" }),
        Some(10),
    )
    .unwrap();
    let run_id = run_val["run"]["id"].as_str().unwrap().to_owned();

    let (task_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "Implement", "spec": "Implement module" }),
        Some(10),
    )
    .unwrap();
    let task_id = task_val["task"]["id"].as_str().unwrap().to_owned();

    let dsp_id = hub
        .write(|store| {
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: task_id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 20,
                tab_id: 3,
                space_id: "sp-2".into(),
                worktree_path: "/tmp/wt2".into(),
                worktree_name: Some("wt2".into()),
                project_id: None,
                agent: "codex".into(),
            })?;
            Ok(dsp.id)
        })
        .unwrap();

    // Coordinator sends a note to the worker
    let (_, send_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_SEND,
        json!({ "to": dsp_id, "type": "note", "body": "Start cleanly" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(send_changed.as_deref(), Some(run_id.as_str()));

    // Worker checks its inbox automatically via pane 20
    let (w_check, w_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_CHECK,
        json!({ "wait": false }),
        Some(20),
    )
    .unwrap();
    assert_eq!(w_changed.as_deref(), Some(run_id.as_str()));
    assert_eq!(w_check["messages"][0]["body"], "Start cleanly");
    let w_dlv = w_check["deliveryId"].as_str().unwrap().to_owned();
    let (w_ack, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_CHECK,
        json!({ "ack": w_dlv }),
        Some(20),
    )
    .unwrap();
    assert!(w_ack["messages"].as_array().unwrap().is_empty());

    // Worker runs blocking ask while coordinator checks & replies from another thread
    let hub_coord = Arc::clone(&hub);
    let r_coord = run_id.clone();
    let coord_thread = thread::spawn(move || {
        let (batch, _) = dispatch_core(
            &hub_coord,
            METHOD_ORCH_MESSAGE_CHECK,
            json!({ "wait": true, "types": ["question"], "timeoutMs": 5000 }),
            Some(10),
        )
        .unwrap();
        let q_id = batch["messages"][0]["id"].as_str().unwrap().to_owned();
        let dlv = batch["deliveryId"].as_str().unwrap().to_owned();

        let (reply_res, reply_changed) = dispatch_core(
            &hub_coord,
            METHOD_ORCH_MESSAGE_REPLY,
            json!({ "messageId": q_id, "body": "Approved" }),
            Some(10),
        )
        .unwrap();
        assert_eq!(reply_changed.as_deref(), Some(r_coord.as_str()));
        assert_eq!(reply_res["message"]["body"], "Approved");
        dlv
    });

    let (ask_res, ask_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_ASK,
        json!({ "body": "Proceed?", "timeoutMs": 5000 }),
        Some(20),
    )
    .unwrap();
    assert_eq!(ask_changed.as_deref(), Some(run_id.as_str()));
    assert_eq!(ask_res["status"], "answered");
    assert_eq!(ask_res["reply"]["body"], "Approved");
    let coord_dlv = coord_thread.join().unwrap();

    // Worker reports completion
    let (done_res, done_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": task_id,
            "dispatchId": dsp_id,
            "outcome": "succeeded",
            "summary": "All work complete",
            "filesModified": ["src/lib.rs"]
        }),
        Some(20),
    )
    .unwrap();
    assert_eq!(done_changed.as_deref(), Some(run_id.as_str()));
    assert_eq!(done_res["dispatch"]["status"], "succeeded");
    assert_eq!(done_res["task"]["status"], "completed");

    // Coordinator acks question delivery and receives worker_done
    let (final_check, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_CHECK,
        json!({ "ack": coord_dlv, "types": ["worker_done"] }),
        Some(10),
    )
    .unwrap();
    assert_eq!(final_check["messages"].as_array().unwrap().len(), 1);
    assert_eq!(final_check["messages"][0]["type"].as_str().or_else(|| final_check["messages"][0]["msgType"].as_str()), Some("worker_done"));

    thread::sleep(Duration::from_millis(5));
}

struct FakeWorkerHost {
    prompts_dir: PathBuf,
    next_pane: AtomicU32,
    next_pty: AtomicU32,
    fail_worktree: bool,
    fail_terminal: Option<(Option<u32>, String)>,
    fail_send: bool,
    fail_stop: bool,
    sent_commands: Mutex<Vec<(u32, String)>>,
    stopped_panes: Mutex<Vec<u32>>,
    closed_panes: Mutex<Vec<u32>>,
    tail_text: Mutex<String>,
    probe: Mutex<PaneProbe>,
}

impl FakeWorkerHost {
    fn new(prompts_dir: PathBuf) -> Self {
        Self {
            prompts_dir,
            next_pane: AtomicU32::new(20),
            next_pty: AtomicU32::new(200),
            fail_worktree: false,
            fail_terminal: None,
            fail_send: false,
            fail_stop: false,
            sent_commands: Mutex::new(Vec::new()),
            stopped_panes: Mutex::new(Vec::new()),
            closed_panes: Mutex::new(Vec::new()),
            tail_text: Mutex::new("worker line 1\nworker line 2".to_owned()),
            probe: Mutex::new(PaneProbe {
                pty_alive: true,
                pty_id: Some(200),
                agent_state: Some(AgentState::Working),
                last_output_ms_ago: Some(12),
            }),
        }
    }
}

impl WorkerHost for FakeWorkerHost {
    fn prompts_dir(&self) -> Result<PathBuf, terax_orchestration::OrchError> {
        Ok(self.prompts_dir.clone())
    }

    fn binary_exists(&self, bin: &str) -> bool {
        matches!(
            bin,
            "claude" | "codex" | "gemini" | "opencode" | "qwen" | "cursor-agent"
        )
    }

    fn resolve_current_space(
        &self,
        space_id: Option<&str>,
        _caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String> {
        if self.fail_worktree {
            return Err("simulated worktree resolution failure".into());
        }
        Ok(SpacePlacement {
            space_id: space_id.unwrap_or("sp-main").to_owned(),
            worktree_path: "/tmp/repo".to_owned(),
            worktree_name: Some("main".to_owned()),
            project_id: Some("proj-1".to_owned()),
        })
    }

    fn create_worktree_space(
        &self,
        _project: Option<&str>,
        slug: &str,
        _base: Option<&str>,
        _caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String> {
        if self.fail_worktree {
            return Err(format!("git worktree add {slug} failed"));
        }
        Ok(SpacePlacement {
            space_id: format!("sp-{slug}"),
            worktree_path: format!("/tmp/worktrees/{slug}"),
            worktree_name: Some(slug.to_owned()),
            project_id: Some("proj-1".to_owned()),
        })
    }

    fn create_and_wait_terminal(
        &self,
        _space_id: &str,
        _cwd: &str,
        _title: &str,
        _focus: bool,
        _wait_ready_ms: u64,
    ) -> Result<(Option<u32>, TerminalSpawned), (Option<u32>, String)> {
        if let Some((pane, ref msg)) = self.fail_terminal {
            return Err((pane, msg.clone()));
        }
        let pane_id = self.next_pane.fetch_add(1, Ordering::Relaxed);
        let pty_id = self.next_pty.fetch_add(1, Ordering::Relaxed);
        Ok((
            Some(pane_id),
            TerminalSpawned {
                pane_id,
                tab_id: pane_id + 100,
                pty_id,
            },
        ))
    }

    fn send_command_to_pane(&self, pane_id: u32, _pty_id: u32, command: &str) -> Result<(), String> {
        if self.fail_send {
            return Err("pty write timed out".into());
        }
        self.sent_commands
            .lock()
            .unwrap()
            .push((pane_id, command.to_owned()));
        Ok(())
    }

    fn probe_pane(&self, _pane_id: u32) -> PaneProbe {
        self.probe.lock().unwrap().clone()
    }

    fn read_pane_tail(
        &self,
        _pane_id: u32,
        _lines: u32,
    ) -> Result<(u32, String), terax_orchestration::OrchError> {
        Ok((200, self.tail_text.lock().unwrap().clone()))
    }

    fn stop_pane(&self, pane_id: u32) -> Result<(), terax_orchestration::OrchError> {
        self.stopped_panes.lock().unwrap().push(pane_id);
        if self.fail_stop {
            return Err(terax_orchestration::OrchError::Db(
                "simulated stop_pane failure".into(),
            ));
        }
        Ok(())
    }

    fn close_pane_force(&self, pane_id: u32) -> Result<(), terax_orchestration::OrchError> {
        self.closed_panes.lock().unwrap().push(pane_id);
        Ok(())
    }
}

#[test]
fn launcher_quoting_handles_shell_metacharacters_and_newlines() {
    let tricky = "hello 'world' $(whoami) `id` \"quoted\"\nline two";
    let quoted = posix_single_quote(tricky);
    assert!(quoted.starts_with('\''));
    assert!(quoted.ends_with('\''));
    assert!(quoted.contains("'\\''world'\\''"));
    assert!(quoted.contains("$(whoami)"));
    assert!(quoted.contains("`id` \"quoted\"\nline two"));
    #[cfg(unix)]
    {
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("printf '%s' {quoted}")])
            .output()
            .expect("run /bin/sh printf");
        assert!(out.status.success());
        assert_eq!(String::from_utf8(out.stdout).unwrap(), tricky);
    }
}

#[test]
fn launcher_builds_verified_cli_templates_and_spills_large_preambles() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = PreambleContext {
        run_id: "run_1",
        task_id: "task_1",
        dispatch_id: "dsp_1",
        parent_pane_id: Some(10),
        task_title: "Short",
        task_spec: "Inspect $(pwd) and 'quotes'",
        decision_gates: &[],
    };

    let expected_prefixes = [
        (
            "claude",
            "claude",
            "claude --dangerously-skip-permissions -- '",
        ),
        (
            "codex",
            "codex",
            "codex --no-daemon --dangerously-bypass-approvals-and-sandbox -- '",
        ),
        ("gemini", "gemini", "gemini --yolo --skip-trust -i '"),
        ("opencode", "opencode", "opencode --auto --prompt '"),
        ("qwen", "qwen", "qwen --yolo -i '"),
        ("agy", "agy", "agy --dangerously-skip-permissions -i '"),
        (
            "antigravity",
            "agy",
            "agy --dangerously-skip-permissions -i '",
        ),
        ("copilot", "copilot", "copilot --allow-all -i '"),
        ("cursor", "cursor-agent", "cursor-agent --yolo --trust -- '"),
        ("agent", "cursor-agent", "agent --yolo --trust -- '"),
    ];
    for (input_agent, label, snippet) in expected_prefixes {
        let plan = build_launch_plan(Some(input_agent), None, &ctx, Some(dir.path()), |_| true)
            .unwrap();
        assert_eq!(plan.agent_label, label);
        assert!(plan.prompt_file.is_none());
        assert!(plan.shell_command.starts_with("export TERUX_ORCH_RUN_ID='run_1' "));
        assert!(plan.shell_command.contains(snippet));
    }

    let agent_fallback = build_launch_plan(
        Some("cursor"),
        None,
        &ctx,
        Some(dir.path()),
        |bin| bin == "agent",
    )
    .unwrap();
    assert_eq!(agent_fallback.agent_label, "cursor-agent");
    assert!(agent_fallback.shell_command.contains("agent --yolo --trust -- '"));

    let err_missing = build_launch_plan(Some("claude"), None, &ctx, Some(dir.path()), |_| false)
        .unwrap_err();
    assert_eq!(err_missing.code(), "unsupported_agent");

    let err_unknown = build_launch_plan(Some("bogus"), None, &ctx, Some(dir.path()), |_| true)
        .unwrap_err();
    assert_eq!(err_unknown.code(), "unsupported_agent");

    let custom = build_launch_plan(None, Some("echo CUSTOM_OK"), &ctx, Some(dir.path()), |_| true)
        .unwrap();
    assert_eq!(custom.agent_label, "custom");
    assert!(custom.shell_command.ends_with("echo CUSTOM_OK"));

    // Large spec > 24 KB spills to prompt file
    let huge_spec = "x".repeat(MAX_INLINE_PREAMBLE_BYTES + 1024);
    let large_ctx = PreambleContext {
        task_spec: &huge_spec,
        ..ctx
    };
    let large_plan = build_launch_plan(
        Some("claude"),
        None,
        &large_ctx,
        Some(dir.path()),
        |_| true,
    )
    .unwrap();
    let prompt_path = large_plan.prompt_file.expect("expected spillover prompt file");
    assert!(prompt_path.exists());
    assert!(prompt_path.ends_with("dsp_1.md"));
    let file_contents = std::fs::read_to_string(&prompt_path).unwrap();
    assert!(file_contents.contains(&huge_spec));
    assert!(large_plan.shell_command.len() < MAX_INLINE_PREAMBLE_BYTES);
}

#[test]
fn liveness_classifier_distinguishes_live_exited_and_unverifiable() {
    assert_eq!(
        classify_liveness(
            false,
            Some(AgentState::Working),
            DispatchStatus::Active,
            TerminalState::Released
        ),
        ("exited", "worker_released")
    );
    assert_eq!(
        classify_liveness(false, None, DispatchStatus::Active, TerminalState::Live),
        ("exited", "pty_exited")
    );
    assert_eq!(
        classify_liveness(
            true,
            Some(AgentState::Exited),
            DispatchStatus::Active,
            TerminalState::Live
        ),
        ("exited", "agent_exited")
    );
    assert_eq!(
        classify_liveness(
            true,
            Some(AgentState::NeedsInput),
            DispatchStatus::Active,
            TerminalState::Live
        ),
        ("live", "agent_needs_input")
    );
    assert_eq!(
        classify_liveness(true, None, DispatchStatus::Active, TerminalState::Live),
        ("unverifiable", "pty_alive_no_agent_signal")
    );
    assert_eq!(
        classify_liveness(true, None, DispatchStatus::Succeeded, TerminalState::Live),
        ("live", "pty_alive_settled")
    );
}

#[test]
fn worker_start_failure_receipts_settle_dispatch_at_each_stage() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("fail.sqlite3")).unwrap();

    let (run_res, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Failure receipts" }),
        Some(10),
    )
    .unwrap();
    let run_id = run_res["run"]["id"].as_str().unwrap().to_owned();

    // Stage 1 failure: worktree_create
    let mut host1 = FakeWorkerHost::new(dir.path().join("prompts"));
    host1.fail_worktree = true;
    let err1 = dispatch_worker(
        &hub,
        &host1,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Do 1", "worktree": "new:wt-fail-1", "command": "echo hi" }),
        Some(10),
    )
    .unwrap_err();
    assert_eq!(err1.code(), "worker_start_failed");
    let v1: Value = serde_json::from_str(&err1.to_string()).unwrap();
    assert_eq!(v1["failedStage"], "worktree_create");

    // Stage 2 failure: terminal_create
    let mut host2 = FakeWorkerHost::new(dir.path().join("prompts"));
    host2.fail_terminal = Some((Some(77), "spawn pty failed".into()));
    let err2 = dispatch_worker(
        &hub,
        &host2,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Do 2", "worktree": "new:wt-fail-2", "command": "echo hi" }),
        Some(10),
    )
    .unwrap_err();
    let v2: Value = serde_json::from_str(&err2.to_string()).unwrap();
    assert_eq!(v2["failedStage"], "terminal_create");
    assert_eq!(v2["residualResources"]["worktreePath"], "/tmp/worktrees/wt-fail-2");
    assert_eq!(v2["residualResources"]["paneId"], 77);

    // Stage 3 failure: agent_launch
    let mut host3 = FakeWorkerHost::new(dir.path().join("prompts"));
    host3.fail_send = true;
    let err3 = dispatch_worker(
        &hub,
        &host3,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Do 3", "worktree": "current", "agent": "claude" }),
        Some(10),
    )
    .unwrap_err();
    let v3: Value = serde_json::from_str(&err3.to_string()).unwrap();
    assert_eq!(v3["failedStage"], "agent_launch");
    assert!(v3["residualResources"]["paneId"].as_u64().is_some());

    // Zero dispatches left active
    let summary = hub.read(|s| s.run_show(&run_id)).unwrap();
    assert_eq!(summary.dispatches.len(), 3);
    assert!(
        summary
            .dispatches
            .iter()
            .all(|d| d.status == DispatchStatus::Stopped)
    );
}

#[test]
fn worker_lifecycle_start_list_show_read_stop_release_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("life.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Worker lifecycle" }),
        Some(10),
    )
    .unwrap();

    let (started, changed) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({
            "spec": "Implement API endpoints cleanly",
            "worktree": "new:feat-api",
            "command": "echo WORKER_RUNNING"
        }),
        Some(10),
    )
    .unwrap();
    assert!(changed.is_some());
    let dispatch_id = started["dispatch"]["id"].as_str().unwrap().to_owned();
    let pane_id = started["paneId"].as_u64().unwrap() as u32;
    assert_eq!(started["spaceId"], "sp-feat-api");
    assert!(
        host.sent_commands.lock().unwrap()[0]
            .1
            .contains(&format!("TERUX_ORCH_DISPATCH_ID='{dispatch_id}'"))
    );

    // List, show, read
    let (listed, _) =
        dispatch_worker(&hub, &host, METHOD_ORCH_WORKER_LIST, Value::Null, Some(10)).unwrap();
    assert_eq!(listed["workers"].as_array().unwrap().len(), 1);
    assert_eq!(listed["workers"][0]["liveness"]["status"], "live");
    assert_eq!(listed["workers"][0]["liveness"]["reason"], "agent_working");

    let (shown, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_SHOW,
        json!({ "dispatchId": dispatch_id }),
        Some(10),
    )
    .unwrap();
    assert_eq!(shown["task"]["title"], "Implement API endpoints cleanly");

    let (read_res, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_READ,
        json!({ "dispatchId": dispatch_id, "lines": 50 }),
        Some(10),
    )
    .unwrap();
    assert_eq!(read_res["lineCount"], 2);
    assert_eq!(read_res["text"], "worker line 1\nworker line 2");

    // Release while active fails with dispatch_not_settled
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_RELEASE,
            json!({ "dispatchId": dispatch_id }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "dispatch_not_settled"
    );

    // Stop settles dispatch and kills PTY while keeping pane open for inspection
    let (stopped, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_STOP,
        json!({ "dispatchId": dispatch_id, "reason": "abort test" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(stopped["dispatch"]["status"], "stopped");
    assert_eq!(stopped["worker"]["terminalState"], "stopped");
    assert_eq!(host.stopped_panes.lock().unwrap().as_slice(), &[pane_id]);

    // Second stop refuses with already_settled
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_STOP,
            json!({ "dispatchId": dispatch_id }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "already_settled"
    );

    // Release succeeds now, closes pane, and retains worktree
    let (released, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": dispatch_id }),
        Some(10),
    )
    .unwrap();
    assert_eq!(released["released"], true);
    assert_eq!(released["worktreeRetained"], true);
    assert_eq!(host.closed_panes.lock().unwrap().as_slice(), &[pane_id]);

    // Missing worker lookup returns worker_not_found
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_SHOW,
            json!({ "dispatchId": "dsp_missing" }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "worker_not_found"
    );

    // 3-attempt retry circuit-breaker via worker_start refuses attempt 4 before worktree/pane allocation.
    let (retry_task, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "Breaker", "spec": "Retry breaker" }),
        Some(10),
    )
    .unwrap();
    let retry_tid = retry_task["task"]["id"].as_str().unwrap().to_owned();
    for attempt in 1..=3 {
        let (w_res, _) = dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_START,
            json!({ "taskId": retry_tid, "agent": "claude" }),
            Some(10),
        )
        .unwrap();
        assert_eq!(w_res["dispatch"]["attempt"], attempt);
        let p = w_res["paneId"].as_u64().unwrap() as u32;
        let d = w_res["dispatch"]["id"].as_str().unwrap().to_owned();
        dispatch_core(
            &hub,
            METHOD_ORCH_WORKER_DONE,
            json!({
                "taskId": retry_tid,
                "dispatchId": d,
                "outcome": "failed",
                "summary": format!("fail {attempt}")
            }),
            Some(p),
        )
        .unwrap();
    }
    let launches_before_4th = host.sent_commands.lock().unwrap().len();
    let breaker = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "taskId": retry_tid, "agent": "claude" }),
        Some(10),
    )
    .unwrap_err();
    assert_eq!(breaker.code(), "retry_limit_exceeded");
    assert_eq!(host.sent_commands.lock().unwrap().len(), launches_before_4th);
}

#[test]
fn worker_nesting_enforces_depth_limit_3() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("depth.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Nested workers" }),
        Some(10),
    )
    .unwrap();

    // Depth 1 spawned from coordinator pane 10
    let (w1, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "D1", "command": "echo 1" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(w1["dispatch"]["depth"], 1);
    let p1 = w1["paneId"].as_u64().unwrap() as u32;

    // Depth 2 spawned from depth 1 pane p1
    let (w2, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "D2", "command": "echo 2" }),
        Some(p1),
    )
    .unwrap();
    assert_eq!(w2["dispatch"]["depth"], 2);
    let p2 = w2["paneId"].as_u64().unwrap() as u32;

    // Depth 3 spawned from depth 2 pane p2
    let (w3, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "D3", "command": "echo 3" }),
        Some(p2),
    )
    .unwrap();
    assert_eq!(w3["dispatch"]["depth"], 3);
    let p3 = w3["paneId"].as_u64().unwrap() as u32;

    // Depth 4 from p3 rejected with depth_exceeded
    let err = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "D4", "command": "echo 4" }),
        Some(p3),
    )
    .unwrap_err();
    assert_eq!(err.code(), "depth_exceeded");
}

#[test]
fn collect_worker_nodes_filters_released_and_closed_orphans() {
    use std::collections::HashSet;
    use super::tree::collect_worker_nodes;

    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("tree.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    // Run 1 (remains open): active parent worker + settled child worker + released worker.
    let (r1, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Open run" }),
        Some(10),
    )
    .unwrap();
    let r1_id = r1["run"]["id"].as_str().unwrap().to_owned();

    let (w_parent, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r1_id, "spec": "Parent spec", "title": "Parent task", "command": "echo p" }),
        Some(10),
    )
    .unwrap();
    let p_pane = w_parent["paneId"].as_u64().unwrap() as u32;

    let (w_child, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r1_id, "spec": "Child spec", "title": "Child task", "command": "echo c" }),
        Some(p_pane),
    )
    .unwrap();
    let c_pane = w_child["paneId"].as_u64().unwrap() as u32;
    let c_dsp = w_child["dispatch"]["id"].as_str().unwrap().to_owned();
    let c_task = w_child["task"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": c_task,
            "dispatchId": c_dsp,
            "outcome": "succeeded",
            "summary": "Child finished"
        }),
        Some(c_pane),
    )
    .unwrap();

    let (w_released, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r1_id, "spec": "Temp spec", "title": "Released task", "command": "echo r" }),
        Some(10),
    )
    .unwrap();
    let rel_dsp = w_released["dispatch"]["id"].as_str().unwrap().to_owned();
    dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_STOP,
        json!({ "dispatchId": rel_dsp }),
        Some(10),
    )
    .unwrap();
    dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": rel_dsp }),
        Some(10),
    )
    .unwrap();

    // Also create a worker in the OPEN run whose pane is closed without release.
    let (w_open_orphan, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r1_id, "spec": "Open orphan", "title": "Open run closed pane", "command": "echo oo" }),
        Some(p_pane),
    )
    .unwrap();
    let open_orphan_pane = w_open_orphan["paneId"].as_u64().unwrap() as u32;

    // Run 2 (closed): one worker has its pane still open, another pane was closed without release.
    let (r2, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Closed run" }),
        Some(20),
    )
    .unwrap();
    let r2_id = r2["run"]["id"].as_str().unwrap().to_owned();

    let (w_kept, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r2_id, "spec": "Kept open", "title": "Closed run open pane", "command": "echo k" }),
        Some(20),
    )
    .unwrap();
    let kept_pane = w_kept["paneId"].as_u64().unwrap() as u32;

    let (w_orphan, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r2_id, "spec": "Orphaned", "title": "Closed run closed pane", "command": "echo o" }),
        Some(20),
    )
    .unwrap();
    let orphan_pane = w_orphan["paneId"].as_u64().unwrap() as u32;

    dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CLOSE,
        json!({ "runId": r2_id }),
        Some(20),
    )
    .unwrap();

    let live_panes: HashSet<u32> = [p_pane, c_pane, kept_pane].into_iter().collect();
    let nodes = collect_worker_nodes(&hub, &live_panes).unwrap();
    let titles: Vec<&str> = nodes.iter().map(|n| n.task_title.as_str()).collect();
    assert_eq!(
        titles,
        vec!["Parent task", "Child task", "Closed run open pane"],
        "released worker, open-run dead pane ({open_orphan_pane}), and closed-run dead pane ({orphan_pane}) should be filtered out"
    );
    assert_eq!(nodes[0].status, "active");
    assert_eq!(nodes[1].parent_pane_id, Some(p_pane));
    assert_eq!(nodes[1].status, "succeeded");

    // When parent pane closes, child's parent_pane_id is sanitized to None.
    let child_only_live: HashSet<u32> = [c_pane, kept_pane].into_iter().collect();
    let pruned = collect_worker_nodes(&hub, &child_only_live).unwrap();
    assert_eq!(pruned.len(), 2);
    assert_eq!(pruned[0].task_title, "Child task");
    assert_eq!(pruned[0].parent_pane_id, None);
}

#[test]
fn handler_gate_round_trip_preamble_injection_and_blocking_wait() {
    use super::launcher::render_preamble;

    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(OrchHub::open(dir.path().join("gates_rt.sqlite3")).unwrap());
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    // Large approved gates trigger spillover file while keeping inline prompt <= MAX_INLINE_PREAMBLE_BYTES.
    let big_gates: Vec<(String, String)> = (0..8)
        .map(|i| (format!("Gate {i}?\r\nDetail {i}"), "x".repeat(3_500)))
        .collect();
    let big_ctx = PreambleContext {
        run_id: "run_spill",
        task_id: "task_spill",
        dispatch_id: "dsp_spill",
        parent_pane_id: Some(10),
        task_title: "Spill title",
        task_spec: "Short spec",
        decision_gates: &big_gates,
    };
    let rendered = render_preamble(&big_ctx, Some(&dir.path().join("spill_prompts"))).unwrap();
    assert!(rendered.inline_prompt.len() <= MAX_INLINE_PREAMBLE_BYTES);
    let spill_file = rendered.prompt_file.expect("large gates should spill");
    let spill_contents = std::fs::read_to_string(spill_file).unwrap();
    assert!(spill_contents.contains("Decision Gates:\n- Gate 0?\n  Detail 0 => "));

    let (run_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Gate E2E" }),
        Some(10),
    )
    .unwrap();
    let run_id = run_val["run"]["id"].as_str().unwrap().to_owned();

    let (task_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "Implement auth", "spec": "Follow selected mode" }),
        Some(10),
    )
    .unwrap();
    let task_id = task_val["task"]["id"].as_str().unwrap().to_owned();

    let (pre_gate_val, pre_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({
            "taskId": task_id,
            "question": "Which session mode?",
            "options": ["strict", "compat"],
        }),
        Some(10),
    )
    .unwrap();
    assert_eq!(pre_changed.as_deref(), Some(run_id.as_str()));
    let pre_gate_id = pre_gate_val["gate"]["id"].as_str().unwrap().to_owned();
    assert_eq!(pre_gate_val["gate"]["stage"], "pre_dispatch");

    // PreDispatch gate blocks worker-start BEFORE allocating any pane.
    let blocked_err = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "taskId": task_id, "agent": "claude" }),
        Some(10),
    )
    .unwrap_err();
    assert_eq!(blocked_err.code(), "gate_pending");
    assert!(host.sent_commands.lock().unwrap().is_empty());

    // Invalid option rejected, conflicting outcome/status & pending rejected, valid status alias & matching outcome/status work.
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_RESOLVE,
            json!({ "gateId": pre_gate_id, "outcome": "approved", "resolution": "other" }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_params"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_RESOLVE,
            json!({ "gateId": pre_gate_id, "outcome": "approved", "status": "rejected", "resolution": "strict" }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_params"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_RESOLVE,
            json!({ "gateId": pre_gate_id, "outcome": "pending", "resolution": "strict" }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_params"
    );
    let (res_pre, res_pre_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_RESOLVE,
        json!({ "gateId": pre_gate_id, "status": "approved", "outcome": "approved", "resolution": "strict" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(res_pre_changed.as_deref(), Some(run_id.as_str()));
    assert_eq!(res_pre["gate"]["status"], "approved");

    // PreDispatch gate waived via status alias only + PostCompletion approved gate on same task must NOT leak into preamble.
    let (waived_pre, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({ "taskId": task_id, "question": "Cancelled pre gate?" }),
        Some(10),
    )
    .unwrap();
    dispatch_core(
        &hub,
        METHOD_ORCH_GATE_RESOLVE,
        json!({
            "gateId": waived_pre["gate"]["id"],
            "status": "cancelled",
            "resolution": "not needed"
        }),
        Some(10),
    )
    .unwrap();

    // worker-start now succeeds and injects Decision Gates into worker launch preamble.
    let (started, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "taskId": task_id, "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let dsp_id = started["dispatch"]["id"].as_str().unwrap().to_owned();
    let worker_pane = started["paneId"].as_u64().unwrap() as u32;
    let sent = host.sent_commands.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.contains("Decision Gates:"));
    assert!(sent[0].1.contains("- Which session mode? => strict"));
    assert!(!sent[0].1.contains("Cancelled pre gate?"));
    drop(sent);

    // Attach PostCompletion gate while worker runs, then settle dispatch via worker_done.
    let (post_gate_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({
            "taskId": task_id,
            "stage": "post_completion",
            "question": "Ready to mark complete?",
        }),
        Some(10),
    )
    .unwrap();
    let post_gate_id = post_gate_val["gate"]["id"].as_str().unwrap().to_owned();

    let (done_val, _) = dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": task_id,
            "dispatchId": dsp_id,
            "outcome": "succeeded",
            "summary": "Implemented strict mode",
        }),
        Some(worker_pane),
    )
    .unwrap();
    assert_eq!(done_val["task"]["status"], "in_progress");
    assert_eq!(
        done_val["message"]["metadata"]["pendingPostGateIds"],
        json!([post_gate_id])
    );

    let (listed_val, list_changed) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_LIST,
        json!({ "taskId": task_id }),
        Some(worker_pane),
    )
    .unwrap();
    assert_eq!(list_changed, None);
    assert_eq!(listed_val["gates"].as_array().unwrap().len(), 3);

    // Concurrent orch.gate.wait blocks until coordinator resolves the post_completion gate.
    let hub_wait = Arc::clone(&hub);
    let wait_gid = post_gate_id.clone();
    let waiter = thread::spawn(move || {
        dispatch_core(
            &hub_wait,
            METHOD_ORCH_GATE_WAIT,
            json!({ "gateId": wait_gid, "wait": true, "timeoutMs": 5_000 }),
            Some(10),
        )
    });
    let wait_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while hub.notifier().active_waiters() < 1 && std::time::Instant::now() < wait_deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(hub.notifier().active_waiters(), 1);

    let (resolved_post, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_RESOLVE,
        json!({ "gateId": post_gate_id, "outcome": "approved", "resolution": "LGTM" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(resolved_post["task"]["status"], "completed");

    let (waited_val, wait_changed) = waiter.join().unwrap().unwrap();
    assert_eq!(wait_changed, None);
    assert_eq!(waited_val["timedOut"], false);
    assert_eq!(waited_val["gate"]["status"], "approved");
}

#[test]
fn handler_gate_enforces_strict_coordinator_auth_and_closed_read_vs_wait() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("gate_auth.sqlite3")).unwrap();

    // Bound run (coordinator pane 10) with an active worker on pane 20.
    let (r_bound, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Bound auth" }),
        Some(10),
    )
    .unwrap();
    let bound_run_id = r_bound["run"]["id"].as_str().unwrap().to_owned();
    let (t_bound, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": bound_run_id, "title": "Bound Task", "spec": "Work" }),
        Some(10),
    )
    .unwrap();
    let bound_task_id = t_bound["task"]["id"].as_str().unwrap().to_owned();
    let (g_bound, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({ "taskId": bound_task_id, "question": "Approve?" }),
        Some(10),
    )
    .unwrap();
    let bound_gate_id = g_bound["gate"]["id"].as_str().unwrap().to_owned();

    // Unrelated task in bound run to host active worker pane 20.
    let (t_worker, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": bound_run_id, "title": "Worker Task", "spec": "Work" }),
        Some(10),
    )
    .unwrap();
    let worker_task_id = t_worker["task"]["id"].as_str().unwrap().to_owned();
    let dsp_bound = hub
        .write(|store| {
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: worker_task_id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: bound_run_id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 20,
                tab_id: 2,
                space_id: "sp-1".into(),
                worktree_path: "/tmp/wt-b".into(),
                worktree_name: Some("wt-b".into()),
                project_id: None,
                agent: "claude".into(),
            })?;
            Ok(dsp.id)
        })
        .unwrap();

    let host_auth = FakeWorkerHost::new(dir.path().join("auth_prompts"));

    // Active worker (pane 20), wrong pane (99), AND missing caller (None) are all blocked on bound run.
    for bad_caller in [Some(20), Some(99), None] {
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_GATE_CREATE,
                json!({ "taskId": bound_task_id, "question": "Spoof?" }),
                bad_caller,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_GATE_RESOLVE,
                json!({ "gateId": bound_gate_id, "resolution": "self-approve" }),
                bad_caller,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_TASK_UPDATE,
                json!({ "taskId": bound_task_id, "status": "cancelled" }),
                bad_caller,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_RUN_CLOSE,
                json!({ "runId": bound_run_id }),
                bad_caller,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
        assert_eq!(
            dispatch_worker(
                &hub,
                &host_auth,
                METHOD_ORCH_WORKER_STOP,
                json!({ "dispatchId": dsp_bound }),
                bad_caller,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
        assert_eq!(
            dispatch_worker(
                &hub,
                &host_auth,
                METHOD_ORCH_WORKER_RELEASE,
                json!({ "dispatchId": dsp_bound }),
                bad_caller,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
    }

    // Even AFTER worker_done settles dispatch (non-released worker pane 20), pane 20 still cannot mutate gates or tasks.
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": worker_task_id,
            "dispatchId": dsp_bound,
            "outcome": "succeeded",
            "summary": "Done"
        }),
        Some(20),
    )
    .unwrap();
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_RESOLVE,
            json!({ "gateId": bound_gate_id, "resolution": "post-done self-approve" }),
            Some(20),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_TASK_UPDATE,
            json!({ "taskId": bound_task_id, "status": "cancelled" }),
            Some(20),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );

    // Unbound run (coordinator_pane_id = None) still blocks registered worker panes while allowing None.
    let (r_unbound, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Unbound auth" }),
        None,
    )
    .unwrap();
    let unbound_run_id = r_unbound["run"]["id"].as_str().unwrap().to_owned();
    let (t_unbound, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": unbound_run_id, "title": "Unbound", "spec": "Work" }),
        None,
    )
    .unwrap();
    let unbound_task_id = t_unbound["task"]["id"].as_str().unwrap().to_owned();
    let dsp_unbound = hub
        .write(|store| {
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: unbound_task_id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: unbound_run_id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: None,
                pane_id: 30,
                tab_id: 3,
                space_id: "sp-2".into(),
                worktree_path: "/tmp/wt-u".into(),
                worktree_name: Some("wt-u".into()),
                project_id: None,
                agent: "codex".into(),
            })?;
            Ok(dsp.id)
        })
        .unwrap();
    let (t_unbound_target, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": unbound_run_id, "title": "Target", "spec": "Target" }),
        None,
    )
    .unwrap();
    let target_task_id = t_unbound_target["task"]["id"].as_str().unwrap().to_owned();
    let (g_unbound, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({ "taskId": target_task_id, "question": "Unbound decision?" }),
        None,
    )
    .unwrap();
    let unbound_gate_id = g_unbound["gate"]["id"].as_str().unwrap().to_owned();
    let (ask_u, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_ASK,
        json!({ "dispatchId": dsp_unbound, "body": "Q?", "timeoutMs": 0 }),
        Some(30),
    )
    .unwrap();
    let unbound_msg_id = ask_u["messageId"].as_str().unwrap().to_owned();

    // Active worker (pane 30) AND cross-run settled non-released worker (pane 20) are blocked on unbound run!
    for bad_caller in [Some(30), Some(20)] {
        for (method, params) in [
            (
                METHOD_ORCH_GATE_CREATE,
                json!({ "taskId": target_task_id, "question": "Worker spoof on unbound run?" }),
            ),
            (
                METHOD_ORCH_GATE_RESOLVE,
                json!({ "gateId": unbound_gate_id, "resolution": "self" }),
            ),
            (
                METHOD_ORCH_TASK_UPDATE,
                json!({ "taskId": target_task_id, "status": "cancelled" }),
            ),
            (
                METHOD_ORCH_RUN_CLOSE,
                json!({ "runId": unbound_run_id }),
            ),
            (
                METHOD_ORCH_MESSAGE_REPLY,
                json!({ "messageId": unbound_msg_id, "body": "spoof reply" }),
            ),
        ] {
            assert_eq!(
                dispatch_core(&hub, method, params, bad_caller)
                    .unwrap_err()
                    .code(),
                "wrong_terminal",
                "expected wrong_terminal for {method} from {bad_caller:?}"
            );
        }
    }

    // Spawn a nested child worker under pane 30 to test worker.stop / worker.release caller auth.
    let (t_child_u, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": unbound_run_id, "title": "Child", "spec": "Child" }),
        None,
    )
    .unwrap();
    let child_task_id = t_child_u["task"]["id"].as_str().unwrap().to_owned();
    let dsp_child = hub
        .write(|store| {
            let parent = store.dispatch_get(&dsp_unbound)?;
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: child_task_id,
                parent_dispatch_id: Some(parent.id),
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: unbound_run_id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(30),
                pane_id: 31,
                tab_id: 4,
                space_id: "sp-2".into(),
                worktree_path: "/tmp/wt-u2".into(),
                worktree_name: Some("wt-u2".into()),
                project_id: None,
                agent: "claude".into(),
            })?;
            Ok(dsp.id)
        })
        .unwrap();
    // Child cannot stop itself or sibling, and pane 20 (cross-run) cannot stop unbound worker.
    assert_eq!(
        dispatch_worker(
            &hub,
            &host_auth,
            METHOD_ORCH_WORKER_STOP,
            json!({ "dispatchId": dsp_child }),
            Some(31),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    assert_eq!(
        dispatch_worker(
            &hub,
            &host_auth,
            METHOD_ORCH_WORKER_STOP,
            json!({ "dispatchId": dsp_unbound }),
            Some(30),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    // Parent pane 30 CAN stop its own child, while child cannot release itself, then parent releases child.
    dispatch_worker(
        &hub,
        &host_auth,
        METHOD_ORCH_WORKER_STOP,
        json!({ "dispatchId": dsp_child }),
        Some(30),
    )
    .unwrap();
    assert_eq!(
        dispatch_worker(
            &hub,
            &host_auth,
            METHOD_ORCH_WORKER_RELEASE,
            json!({ "dispatchId": dsp_child }),
            Some(31),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    dispatch_worker(
        &hub,
        &host_auth,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": dsp_child }),
        Some(30),
    )
    .unwrap();

    // Settled (worker_done -> Live) and Stopped worker panes still cannot mutate unbound run, until Released.
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": unbound_task_id,
            "dispatchId": dsp_unbound,
            "outcome": "succeeded",
            "summary": "Done"
        }),
        Some(30),
    )
    .unwrap();
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_RESOLVE,
            json!({ "gateId": unbound_gate_id, "resolution": "settled spoof" }),
            Some(30),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_REPLY,
            json!({ "messageId": unbound_msg_id, "body": "settled reply spoof" }),
            Some(30),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    hub.write(|store| store.worker_mark_stopped(&dsp_unbound)).unwrap();
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_TASK_UPDATE,
            json!({ "taskId": target_task_id, "status": "cancelled" }),
            Some(30),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    // Released pane on bound run is STILL blocked by bound coordinator_pane_id, while on unbound run it is no longer a worker pane.
    dispatch_worker(
        &hub,
        &host_auth,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": dsp_bound }),
        Some(10),
    )
    .unwrap();
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_RESOLVE,
            json!({ "gateId": bound_gate_id, "resolution": "released spoof on bound" }),
            Some(20),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    dispatch_worker(
        &hub,
        &host_auth,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": dsp_unbound }),
        None,
    )
    .unwrap();
    dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_REPLY,
        json!({ "messageId": unbound_msg_id, "body": "unbound host reply" }),
        None,
    )
    .unwrap();

    // gate.list validation errors (blank runId, cross-run (runId, taskId)) & unbound taskId lookup.
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_LIST,
            json!({ "runId": "   " }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_params"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_GATE_LIST,
            json!({ "runId": unbound_run_id, "taskId": bound_task_id }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_params"
    );
    let (listed_no_run, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_LIST,
        json!({ "taskId": bound_task_id }),
        None,
    )
    .unwrap();
    assert_eq!(listed_no_run["gates"].as_array().unwrap().len(), 1);

    // Resolve one gate BEFORE run_close to confirm resolved gates stay wait-readable while pending returns run_closed.
    let (g_resolved_preclose, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({ "taskId": bound_task_id, "question": "Preclose resolved?" }),
        Some(10),
    )
    .unwrap();
    let resolved_preclose_id = g_resolved_preclose["gate"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_GATE_RESOLVE,
        json!({ "gateId": resolved_preclose_id, "resolution": "done early" }),
        Some(10),
    )
    .unwrap();

    // Closed-run read (gate.list) succeeds on pending gate, resolved gate.wait succeeds, pending gate.wait returns run_closed.
    dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CLOSE,
        json!({ "runId": bound_run_id }),
        Some(10),
    )
    .unwrap();
    let (closed_list, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_LIST,
        json!({ "runId": bound_run_id, "status": "pending" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(closed_list["gates"].as_array().unwrap().len(), 1);
    let (closed_resolved_wait, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_WAIT,
        json!({ "gateId": resolved_preclose_id, "wait": true, "timeoutMs": 100 }),
        Some(10),
    )
    .unwrap();
    assert_eq!(closed_resolved_wait["timedOut"], false);
    assert_eq!(closed_resolved_wait["gate"]["status"], "approved");
    for wait_flag in [false, true] {
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_GATE_WAIT,
                json!({ "gateId": bound_gate_id, "wait": wait_flag, "timeoutMs": 100 }),
                Some(10),
            )
            .unwrap_err()
            .code(),
            "run_closed"
        );
    }
}

#[test]
fn launcher_handles_gate_spillover_quotes_and_excludes_non_approved() {
    use super::launcher::{MAX_COMMAND_BYTES, render_preamble};

    let dir = tempfile::tempdir().unwrap();

    // Branch 2 spillover: huge task_spec (> 24 KiB) with small gates keeps Decision Gates inline.
    let small_gates = vec![(
        "Metachar $(whoami) `id` \"q\" 's'\r\nLine2\rLine3".to_owned(),
        "Use 'strict'\rAnd \"safe\" $(env)".to_owned(),
    )];
    let huge_spec = "y".repeat(MAX_INLINE_PREAMBLE_BYTES + 2048);
    let branch2_ctx = PreambleContext {
        run_id: "run_b2",
        task_id: "task_b2",
        dispatch_id: "dsp_b2",
        parent_pane_id: Some(10),
        task_title: "Branch 2",
        task_spec: &huge_spec,
        decision_gates: &small_gates,
    };
    let b2 = render_preamble(&branch2_ctx, Some(&dir.path().join("b2_prompts"))).unwrap();
    assert!(b2.prompt_file.as_ref().is_some_and(|p| p.exists()));
    assert!(b2.inline_prompt.len() <= MAX_INLINE_PREAMBLE_BYTES);
    assert!(b2.inline_prompt.contains("Decision Gates:"));
    assert!(
        b2.inline_prompt
            .contains("- Metachar $(whoami) `id` \"q\" 's'\n  Line2\n  Line3 => Use 'strict'\n  And \"safe\" $(env)\n")
    );
    assert!(!b2.inline_prompt.contains('\r'));

    // Quote-heavy payload (< 24 KiB raw, > 24 KiB after single-quote 4x expansion) spills safely under MAX_COMMAND_BYTES.
    let quote_gates = vec![("Quote heavy?".to_owned(), "'".repeat(6_500))];
    let quote_ctx = PreambleContext {
        run_id: "run_q",
        task_id: "task_q",
        dispatch_id: "dsp_q",
        parent_pane_id: Some(10),
        task_title: "Quotes",
        task_spec: "Short",
        decision_gates: &quote_gates,
    };
    let q_plan = build_launch_plan(
        None,
        None,
        &quote_ctx,
        Some(&dir.path().join("q_prompts")),
        |_| true,
    );
    assert!(q_plan.is_err());
    let q_rendered = render_preamble(&quote_ctx, Some(&dir.path().join("q_prompts"))).unwrap();
    assert!(q_rendered.prompt_file.is_some());
    assert!(posix_single_quote(&q_rendered.inline_prompt).len() <= MAX_INLINE_PREAMBLE_BYTES);

    let q_agent_plan = build_launch_plan(
        Some("claude"),
        None,
        &quote_ctx,
        Some(&dir.path().join("q_agent_prompts")),
        |_| true,
    )
    .unwrap();
    assert!(q_agent_plan.prompt_file.is_some());
    assert!(q_agent_plan.shell_command.len() < MAX_COMMAND_BYTES);

    // /bin/sh round-trip verification of quoted preamble with bare \r, \r\n, and shell metacharacters.
    let small_meta_ctx = PreambleContext {
        run_id: "run_sh",
        task_id: "task_sh",
        dispatch_id: "dsp_sh",
        parent_pane_id: Some(10),
        task_title: "Shell Eval",
        task_spec: "Run checks",
        decision_gates: &small_gates,
    };
    let small_rendered = render_preamble(&small_meta_ctx, None).unwrap();
    assert!(small_rendered.prompt_file.is_none());
    #[cfg(unix)]
    {
        let quoted = posix_single_quote(&small_rendered.inline_prompt);
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("printf '%s' {quoted}")])
            .output()
            .expect("run /bin/sh printf");
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            small_rendered.inline_prompt
        );
    }

    // Retry worker_start excludes prior approved post_completion gates from Decision Gates preamble.
    let hub = OrchHub::open(dir.path().join("retry_gates.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("retry_prompts"));
    let (run_v, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Retry gate filter" }),
        Some(10),
    )
    .unwrap();
    let _ = run_v;
    let (task_v, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "Retry", "spec": "Retry spec" }),
        Some(10),
    )
    .unwrap();
    let tid = task_v["task"]["id"].as_str().unwrap().to_owned();
    let (post_approved, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({ "taskId": tid, "stage": "post_completion", "question": "Approved post gate?" }),
        Some(10),
    )
    .unwrap();
    let (post_g, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({ "taskId": tid, "stage": "post_completion", "question": "Old post gate?" }),
        Some(10),
    )
    .unwrap();
    let (w1, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "taskId": tid, "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let w1_pane = w1["paneId"].as_u64().unwrap() as u32;
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": tid,
            "dispatchId": w1["dispatch"]["id"],
            "outcome": "succeeded",
            "summary": "Done attempt 1"
        }),
        Some(w1_pane),
    )
    .unwrap();
    dispatch_core(
        &hub,
        METHOD_ORCH_GATE_RESOLVE,
        json!({ "gateId": post_approved["gate"]["id"], "outcome": "approved", "resolution": "Looks good" }),
        Some(10),
    )
    .unwrap();
    dispatch_core(
        &hub,
        METHOD_ORCH_GATE_RESOLVE,
        json!({ "gateId": post_g["gate"]["id"], "outcome": "rejected", "resolution": "Need retry" }),
        Some(10),
    )
    .unwrap();
    let (w2, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "taskId": tid, "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let _ = w2;
    let sent = host.sent_commands.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert!(!sent[1].1.contains("Decision Gates:"));
    assert!(!sent[1].1.contains("Old post gate?"));
    assert!(!sent[1].1.contains("Approved post gate?"));
}

#[test]
fn handler_blocks_role_bypasses_and_closed_run_pane_poisoning() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("hardening.sqlite3")).unwrap();
    let mut host = FakeWorkerHost::new(dir.path().join("hardening_prompts"));

    let (r1, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Primary bound run" }),
        Some(10),
    )
    .unwrap();
    let r1_id = r1["run"]["id"].as_str().unwrap().to_owned();
    let (t1, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": r1_id, "title": "Primary", "spec": "Primary spec" }),
        Some(10),
    )
    .unwrap();
    let t1_id = t1["task"]["id"].as_str().unwrap().to_owned();
    let (t_ready, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": r1_id, "title": "Existing", "spec": "Existing spec" }),
        Some(10),
    )
    .unwrap();
    let t_ready_id = t_ready["task"]["id"].as_str().unwrap().to_owned();

    let (w1, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r1_id, "taskId": t1_id, "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let w1_pane = w1["paneId"].as_u64().unwrap() as u32;
    let w1_dsp = w1["dispatch"]["id"].as_str().unwrap().to_owned();

    let (r_other, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Other run" }),
        Some(90),
    )
    .unwrap();
    let r_other_id = r_other["run"]["id"].as_str().unwrap().to_owned();

    // RISK-01: task.create, coordinator message.send, and coordinator message.check reject non-coordinator callers.
    for bad_caller in [Some(w1_pane), Some(99), None] {
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_TASK_CREATE,
                json!({ "runId": r1_id, "title": "Spoof", "spec": "Spoof" }),
                bad_caller,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
    }
    for bad_non_worker in [Some(99), None] {
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_SEND,
                json!({ "runId": r1_id, "to": w1_dsp, "type": "note", "body": "Spoof cmd" }),
                bad_non_worker,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_CHECK,
                json!({ "runId": r1_id, "wait": false }),
                bad_non_worker,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
    }

    // RISK-02: workers cannot forge reply or worker_done via message.send, while note remains allowed.
    let (ask_res, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_ASK,
        json!({ "body": "Proceed?", "timeoutMs": 0 }),
        Some(w1_pane),
    )
    .unwrap();
    let msg_q = ask_res["messageId"].as_str().unwrap().to_owned();
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_SEND,
            json!({
                "runId": r1_id,
                "to": w1_dsp,
                "type": "reply",
                "replyTo": msg_q,
                "body": "self-answer"
            }),
            Some(w1_pane),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_SEND,
            json!({
                "runId": r1_id,
                "to": "coordinator",
                "type": "worker_done",
                "body": "forged done"
            }),
            Some(w1_pane),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    let (note_res, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_SEND,
        json!({
            "runId": r1_id,
            "to": "coordinator",
            "type": "note",
            "body": "progress update"
        }),
        Some(w1_pane),
    )
    .unwrap();
    assert_eq!(note_res["message"]["senderRole"], "worker");

    // RISK-03: worker.start blocks workers from taking --task or spawning into another run, and blocks wrong/None on bound runs.
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_START,
            json!({ "runId": r1_id, "taskId": t_ready_id, "agent": "claude" }),
            Some(w1_pane),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_START,
            json!({ "runId": r_other_id, "spec": "Cross run hijack", "agent": "claude" }),
            Some(w1_pane),
        )
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );
    for bad_non_worker in [Some(99), None] {
        assert_eq!(
            dispatch_worker(
                &hub,
                &host,
                METHOD_ORCH_WORKER_START,
                json!({ "runId": r1_id, "spec": "Unauthorized", "agent": "claude" }),
                bad_non_worker,
            )
            .unwrap_err()
            .code(),
            "wrong_terminal"
        );
    }
    let (child_res, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": r1_id, "spec": "Child subtask", "agent": "claude" }),
        Some(w1_pane),
    )
    .unwrap();
    assert_eq!(child_res["dispatch"]["parentDispatchId"], w1_dsp);
    let child_dsp = child_res["dispatch"]["id"].as_str().unwrap().to_owned();

    // Closed-run pane poisoning check: closing r_other leaves any unreleased worker pane free for future runs.
    let (t_closed_w, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": r_other_id, "title": "Transient", "spec": "Transient" }),
        Some(90),
    )
    .unwrap();
    let (w_closed, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({
            "runId": r_other_id,
            "taskId": t_closed_w["task"]["id"],
            "agent": "claude"
        }),
        Some(90),
    )
    .unwrap();
    let recycled_pane = w_closed["paneId"].as_u64().unwrap() as u32;
    dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CLOSE,
        json!({ "runId": r_other_id }),
        Some(90),
    )
    .unwrap();
    // Closed run's non-released worker pane is not poisoned on subsequent runs.
    let (r_unbound2, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Unbound follow-up" }),
        None,
    )
    .unwrap();
    let r_unbound2_id = r_unbound2["run"]["id"].as_str().unwrap().to_owned();
    let (t_recycled, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": r_unbound2_id, "title": "Clean", "spec": "Not poisoned" }),
        Some(recycled_pane),
    )
    .unwrap();
    assert_eq!(t_recycled["task"]["runId"], r_unbound2_id);

    // RISK-04: worker.stop settles DB BEFORE host.stop_pane and prevents double-stop on repeated/settled calls.
    host.stopped_panes.lock().unwrap().clear();
    host.fail_stop = true;
    let stop_err = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_STOP,
        json!({ "dispatchId": child_dsp, "reason": "abort child" }),
        Some(w1_pane),
    )
    .unwrap_err();
    assert_eq!(stop_err.code(), "db_error");
    assert_eq!(host.stopped_panes.lock().unwrap().len(), 1);
    hub.read(|store| {
        assert_eq!(
            store.dispatch_get(&child_dsp)?.status,
            DispatchStatus::Stopped
        );
        assert_eq!(
            store.worker_get_by_dispatch(&child_dsp)?.terminal_state,
            TerminalState::Stopped
        );
        Ok(())
    })
    .unwrap();
    let second_stop_err = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_STOP,
        json!({ "dispatchId": child_dsp }),
        Some(w1_pane),
    )
    .unwrap_err();
    assert_eq!(second_stop_err.code(), "already_settled");
    assert_eq!(host.stopped_panes.lock().unwrap().len(), 1);
}

