use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use terax_control_protocol::{
    METHOD_ORCH_MESSAGE_ASK, METHOD_ORCH_MESSAGE_CHECK, METHOD_ORCH_MESSAGE_REPLY,
    METHOD_ORCH_MESSAGE_SEND, METHOD_ORCH_RUN_CLOSE, METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST,
    METHOD_ORCH_RUN_SHOW, METHOD_ORCH_TASK_CREATE, METHOD_ORCH_TASK_LIST, METHOD_ORCH_TASK_UPDATE,
    METHOD_ORCH_WORKER_DONE, METHOD_ORCH_WORKER_LIST, METHOD_ORCH_WORKER_READ,
    METHOD_ORCH_WORKER_RELEASE, METHOD_ORCH_WORKER_SHOW, METHOD_ORCH_WORKER_START,
    METHOD_ORCH_WORKER_STOP,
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

