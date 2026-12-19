use std::collections::HashMap;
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
use terax_orchestration::{
    AbandonWorkerInput, CreateDispatchInput, DEFAULT_LEASE_TTL_MS, DispatchStatus,
    MAX_SUMMARY_BYTES, OrchError, OrchHub, RegisterWorkerInput, TerminalState,
};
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
    fail_worktree_reason: Mutex<Option<String>>,
    fail_terminal: Option<(Option<u32>, String)>,
    fail_send: bool,
    fail_stop: bool,
    sent_commands: Mutex<Vec<(u32, String)>>,
    stopped_panes: Mutex<Vec<u32>>,
    closed_panes: Mutex<Vec<u32>>,
    tail_text: Mutex<String>,
    probe: Mutex<PaneProbe>,
    panes: Mutex<HashMap<u32, (TerminalSpawned, SpacePlacement, bool)>>,
    pane_probes: Mutex<HashMap<u32, PaneProbe>>,
    last_placement: Mutex<Option<SpacePlacement>>,
    active_space: Mutex<Option<String>>,
    focused_spaces: Mutex<Vec<String>>,
}

impl FakeWorkerHost {
    fn new(prompts_dir: PathBuf) -> Self {
        Self {
            prompts_dir,
            next_pane: AtomicU32::new(20),
            next_pty: AtomicU32::new(200),
            fail_worktree: false,
            fail_worktree_reason: Mutex::new(None),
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
                agent_name: None,
                last_output_ms_ago: Some(12),
            }),
            panes: Mutex::new(HashMap::new()),
            pane_probes: Mutex::new(HashMap::new()),
            last_placement: Mutex::new(None),
            active_space: Mutex::new(None),
            focused_spaces: Mutex::new(Vec::new()),
        }
    }

    fn register_user_pane(
        &self,
        pane_id: u32,
        space_id: &str,
        worktree_path: &str,
        is_private: bool,
        probe: PaneProbe,
    ) {
        self.panes.lock().unwrap().insert(
            pane_id,
            (
                TerminalSpawned {
                    pane_id,
                    tab_id: pane_id + 100,
                    pty_id: probe.pty_id.unwrap_or(pane_id + 1000),
                },
                SpacePlacement {
                    space_id: space_id.to_owned(),
                    worktree_path: worktree_path.to_owned(),
                    worktree_name: Some("user-wt".to_owned()),
                    project_id: Some("proj-1".to_owned()),
                },
                is_private,
            ),
        );
        self.pane_probes.lock().unwrap().insert(pane_id, probe);
    }

    fn set_pane_probe(&self, pane_id: u32, probe: PaneProbe) {
        self.pane_probes.lock().unwrap().insert(pane_id, probe);
    }
}

impl WorkerHost for FakeWorkerHost {
    fn prompts_dir(&self) -> Result<PathBuf, OrchError> {
        Ok(self.prompts_dir.clone())
    }

    fn binary_exists(&self, bin: &str) -> bool {
        matches!(
            bin,
            "claude" | "codex" | "gemini" | "opencode" | "qwen" | "cursor-agent" | "agy" | "copilot"
        )
    }

    fn resolve_current_space(
        &self,
        space_id: Option<&str>,
        _caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String> {
        if let Some(custom) = self.fail_worktree_reason.lock().unwrap().clone() {
            return Err(custom);
        }
        if self.fail_worktree {
            return Err("simulated worktree resolution failure".into());
        }
        let placement = SpacePlacement {
            space_id: space_id.unwrap_or("sp-main").to_owned(),
            worktree_path: "/tmp/repo".to_owned(),
            worktree_name: Some("main".to_owned()),
            project_id: Some("proj-1".to_owned()),
        };
        *self.last_placement.lock().unwrap() = Some(placement.clone());
        Ok(placement)
    }

    fn create_worktree_space(
        &self,
        _project: Option<&str>,
        slug: &str,
        _base: Option<&str>,
        _caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String> {
        if let Some(custom) = self.fail_worktree_reason.lock().unwrap().clone() {
            return Err(custom);
        }
        if self.fail_worktree {
            return Err(format!("git worktree add {slug} failed"));
        }
        let placement = SpacePlacement {
            space_id: format!("sp-{slug}"),
            worktree_path: format!("/tmp/worktrees/{slug}"),
            worktree_name: Some(slug.to_owned()),
            project_id: Some("proj-1".to_owned()),
        };
        *self.last_placement.lock().unwrap() = Some(placement.clone());
        Ok(placement)
    }

    fn create_and_wait_terminal(
        &self,
        space_id: &str,
        cwd: &str,
        _title: &str,
        _focus: bool,
        _wait_ready_ms: u64,
    ) -> Result<(Option<u32>, TerminalSpawned), (Option<u32>, String)> {
        if let Some((pane, ref msg)) = self.fail_terminal {
            return Err((pane, msg.clone()));
        }
        let pane_id = self.next_pane.fetch_add(1, Ordering::Relaxed);
        let pty_id = self.next_pty.fetch_add(1, Ordering::Relaxed);
        let spawned = TerminalSpawned {
            pane_id,
            tab_id: pane_id + 100,
            pty_id,
        };
        let placement = self
            .last_placement
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| SpacePlacement {
                space_id: space_id.to_owned(),
                worktree_path: cwd.to_owned(),
                worktree_name: Some("main".to_owned()),
                project_id: Some("proj-1".to_owned()),
            });
        self.panes
            .lock()
            .unwrap()
            .insert(pane_id, (spawned.clone(), placement, false));
        Ok((Some(pane_id), spawned))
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

    fn probe_pane(&self, pane_id: u32) -> PaneProbe {
        if let Some(custom) = self.pane_probes.lock().unwrap().get(&pane_id).cloned() {
            return custom;
        }
        self.probe.lock().unwrap().clone()
    }

    fn inspect_existing_pane(
        &self,
        pane_id: u32,
    ) -> Result<(TerminalSpawned, SpacePlacement, PaneProbe), OrchError> {
        let maybe_pane = self.panes.lock().unwrap().get(&pane_id).cloned();
        let (mut spawned, placement, is_private) = maybe_pane.ok_or_else(|| {
            OrchError::WorkerNotFound(format!("terminal pane {pane_id} was not found"))
        })?;
        if is_private {
            return Err(OrchError::InvalidTransition(format!(
                "terminal pane {pane_id} is in Privacy mode and cannot host a dispatched worker"
            )));
        }
        let probe = self.probe_pane(pane_id);
        let Some(pty_id) = probe.pty_id.filter(|_| probe.pty_alive) else {
            return Err(OrchError::WorkerNotFound(format!(
                "terminal pane {pane_id} has no live PTY"
            )));
        };
        spawned.pty_id = pty_id;
        Ok((spawned, placement, probe))
    }

    fn read_pane_tail(
        &self,
        _pane_id: u32,
        _lines: u32,
    ) -> Result<(u32, String), OrchError> {
        Ok((200, self.tail_text.lock().unwrap().clone()))
    }

    fn stop_pane(&self, pane_id: u32) -> Result<(), OrchError> {
        self.stopped_panes.lock().unwrap().push(pane_id);
        if self.fail_stop {
            return Err(OrchError::Db(
                "simulated stop_pane failure".into(),
            ));
        }
        Ok(())
    }

    fn close_pane_force(&self, pane_id: u32) -> Result<(), OrchError> {
        self.closed_panes.lock().unwrap().push(pane_id);
        self.panes.lock().unwrap().remove(&pane_id);
        Ok(())
    }

    fn active_space_id(&self) -> Option<String> {
        self.active_space.lock().unwrap().clone()
    }

    fn focus_space(&self, space_id: &str) {
        *self.active_space.lock().unwrap() = Some(space_id.to_owned());
        self.focused_spaces.lock().unwrap().push(space_id.to_owned());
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

    // Stage 2 failure: terminal_create with focus=false restores prior active_space.
    let mut host2 = FakeWorkerHost::new(dir.path().join("prompts"));
    *host2.active_space.lock().unwrap() = Some("sp-orig".into());
    host2.fail_terminal = Some((Some(77), "spawn pty failed".into()));
    let err2 = dispatch_worker(
        &hub,
        &host2,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Do 2", "worktree": "new:wt-fail-2", "command": "echo hi", "focus": false }),
        Some(10),
    )
    .unwrap_err();
    let v2: Value = serde_json::from_str(&err2.to_string()).unwrap();
    assert_eq!(v2["failedStage"], "terminal_create");
    assert_eq!(v2["residualResources"]["worktreePath"], "/tmp/worktrees/wt-fail-2");
    assert_eq!(v2["residualResources"]["paneId"], 77);
    assert_eq!(
        host2.focused_spaces.lock().unwrap().last().map(String::as_str),
        Some("sp-orig")
    );

    // Stage 3 failure: agent_launch on fresh spawn marks both dispatch and worker Stopped.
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

    // Stage 4 failure: agent_launch on paneId reuse also marks its worker row Stopped in SQLite.
    let host4 = FakeWorkerHost::new(dir.path().join("prompts"));
    host4.next_pane.store(25, Ordering::Relaxed);
    let (w_ok, _) = dispatch_worker(
        &hub,
        &host4,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Ok before reuse fail", "command": "echo ok" }),
        Some(10),
    )
    .unwrap();
    let reuse_pane = w_ok["paneId"].as_u64().unwrap() as u32;
    let ok_dsp = w_ok["dispatch"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": w_ok["task"]["id"], "dispatchId": ok_dsp, "outcome": "succeeded", "summary": "done" }),
        Some(reuse_pane),
    )
    .unwrap();
    host4.set_pane_probe(
        reuse_pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(299),
            agent_state: Some(AgentState::Exited),
            agent_name: None,
            last_output_ms_ago: Some(10),
        },
    );
    let mut host4_fail = host4;
    host4_fail.fail_send = true;
    let err4 = dispatch_worker(
        &hub,
        &host4_fail,
        METHOD_ORCH_WORKER_START,
        json!({ "paneId": reuse_pane, "spec": "Do 4 reuse fail", "agent": "claude" }),
        Some(10),
    )
    .unwrap_err();
    assert_eq!(err4.code(), "worker_start_failed");
    let v4: Value = serde_json::from_str(&err4.to_string()).unwrap();
    assert_eq!(v4["failedStage"], "agent_launch");
    let fail_reuse_dsp = v4["residualResources"]["dispatchId"].as_str().unwrap();
    hub.read(|s| {
        assert_eq!(s.worker_get_by_dispatch(fail_reuse_dsp)?.terminal_state, TerminalState::Stopped);
        Ok(())
    })
    .unwrap();

    // Zero dispatches left active; worker rows from failed send stages are Stopped.
    let summary = hub.read(|s| s.run_show(&run_id)).unwrap();
    assert_eq!(summary.dispatches.len(), 5);
    assert!(
        summary
            .dispatches
            .iter()
            .filter(|d| d.id != ok_dsp)
            .all(|d| d.status == DispatchStatus::Stopped)
    );
    let failed_send_dsp = v3["residualResources"]["dispatchId"].as_str().unwrap();
    assert_eq!(
        summary
            .workers
            .iter()
            .find(|w| w.dispatch_id == failed_send_dsp)
            .unwrap()
            .terminal_state,
        TerminalState::Stopped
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

    let (r, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Nested workers" }),
        Some(10),
    )
    .unwrap();
    let run_id = r["run"]["id"].as_str().unwrap().to_owned();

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

    // Depth 4 from p3 rejected with depth_exceeded and leaks ZERO orphan tasks or dispatches.
    let err = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "D4", "command": "echo 4" }),
        Some(p3),
    )
    .unwrap_err();
    assert_eq!(err.code(), "depth_exceeded");
    let after_depth = hub.read(|s| s.run_show(&run_id)).unwrap();
    assert_eq!(after_depth.tasks.len(), 3);
    assert_eq!(after_depth.dispatches.len(), 3);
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

#[test]
fn handler_caller_pane_fencing_inference() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("fence_inf.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    let (r1, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Fencing inference" }),
        Some(10),
    )
    .unwrap();
    let run1_id = r1["run"]["id"].as_str().unwrap().to_owned();

    // Case 1: Abandoned worker calling send/check/ask without dispatchId -> consumer_fenced (with and without runId).
    let (w_ab, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": run1_id, "spec": "Abandoned worker", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let ab_pane = w_ab["paneId"].as_u64().unwrap() as u32;
    let ab_dsp = w_ab["dispatch"]["id"].as_str().unwrap().to_owned();
    hub.write(|s| {
        s.worker_abandon(AbandonWorkerInput {
            dispatch_id: ab_dsp.clone(),
            reason: Some("abandoned".into()),
        })
    })
    .unwrap();

    for explicit_run in [None, Some(run1_id.as_str())] {
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_SEND,
                json!({ "runId": explicit_run, "to": "coordinator", "type": "note", "body": "zombie" }),
                Some(ab_pane),
            )
            .unwrap_err()
            .code(),
            "consumer_fenced"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_CHECK,
                json!({ "runId": explicit_run, "wait": false }),
                Some(ab_pane),
            )
            .unwrap_err()
            .code(),
            "consumer_fenced"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_ASK,
                json!({ "runId": explicit_run, "body": "zombie ask", "timeoutMs": 0 }),
                Some(ab_pane),
            )
            .unwrap_err()
            .code(),
            "consumer_fenced"
        );
    }

    // Release abandoned worker, then create a new run as coordinator on that same pane -> works on new run, still fenced on run1.
    dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": ab_dsp }),
        Some(10),
    )
    .unwrap();
    let (r_new, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Recovered user pane" }),
        Some(ab_pane),
    )
    .unwrap();
    let r_new_id = r_new["run"]["id"].as_str().unwrap().to_owned();
    let (t_new, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "title": "New task", "spec": "New spec" }),
        Some(ab_pane),
    )
    .unwrap();
    assert_eq!(t_new["task"]["runId"], r_new_id);
    // Bound coordinator exemption on r_new exercises is_bound_coordinator_pane in BOTH check and send while run1 is still open.
    let (w_rnew, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "taskId": t_new["task"]["id"], "command": "echo rnew" }),
        Some(ab_pane),
    )
    .unwrap();
    let w_rnew_dsp = w_rnew["dispatch"]["id"].as_str().unwrap();
    let (coord_chk, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_CHECK,
        json!({ "wait": false }),
        Some(ab_pane),
    )
    .unwrap();
    assert!(coord_chk["messages"].is_array());
    let (coord_snd, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_SEND,
        json!({ "to": w_rnew_dsp, "type": "note", "body": "coord exempted" }),
        Some(ab_pane),
    )
    .unwrap();
    assert_eq!(coord_snd["message"]["runId"], r_new_id);
    assert_eq!(coord_snd["message"]["senderRole"], "coordinator");
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_SEND,
            json!({ "runId": run1_id, "to": "coordinator", "type": "note", "body": "old run spoof" }),
            Some(ab_pane),
        )
        .unwrap_err()
        .code(),
        "consumer_fenced"
    );

    // Case 2: Lease-expired worker calling send/check/ask without dispatchId -> consumer_fenced.
    let (t_exp, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({ "runId": run1_id, "title": "Expiring", "spec": "Will expire" }),
        Some(10),
    )
    .unwrap();
    let exp_dsp_id = hub
        .write(|store| {
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: t_exp["task"]["id"].as_str().unwrap().to_owned(),
                lease_ttl_ms: Some(10_000),
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run1_id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 222,
                tab_id: 2,
                space_id: "sp-exp".into(),
                worktree_path: "/tmp/wt-exp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })?;
            let expires_at = dsp.lease_expires_at_ms.unwrap();
            store.expire_dispatch_lease(&dsp.id, expires_at)?;
            Ok(dsp.id)
        })
        .unwrap();
    let _ = exp_dsp_id;
    for explicit_run in [None, Some(run1_id.as_str())] {
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_SEND,
                json!({ "runId": explicit_run, "to": "coordinator", "type": "note", "body": "expired" }),
                Some(222),
            )
            .unwrap_err()
            .code(),
            "consumer_fenced"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_CHECK,
                json!({ "runId": explicit_run, "wait": false }),
                Some(222),
            )
            .unwrap_err()
            .code(),
            "consumer_fenced"
        );
        assert_eq!(
            dispatch_core(
                &hub,
                METHOD_ORCH_MESSAGE_ASK,
                json!({ "runId": explicit_run, "body": "expired ask", "timeoutMs": 0 }),
                Some(222),
            )
            .unwrap_err()
            .code(),
            "consumer_fenced"
        );
    }

    // Case 3: Cross-run superseded worker -> targeting run1 fails with consumer_fenced while run2 routes normally.
    let (w_cross, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": run1_id, "spec": "Cross-run pane", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let cross_pane = w_cross["paneId"].as_u64().unwrap() as u32;
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": w_cross["task"]["id"],
            "dispatchId": w_cross["dispatch"]["id"],
            "outcome": "succeeded",
            "summary": "run1 done"
        }),
        Some(cross_pane),
    )
    .unwrap();
    host.set_pane_probe(
        cross_pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(250),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(50),
        },
    );
    let (r2, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Run 2" }),
        Some(11),
    )
    .unwrap();
    let run2_id = r2["run"]["id"].as_str().unwrap().to_owned();
    let (w_r2, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": run2_id, "paneId": cross_pane, "spec": "Run 2 work", "agent": "claude" }),
        Some(11),
    )
    .unwrap();
    assert_eq!(w_r2["reusedPane"], true);

    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_SEND,
            json!({ "runId": run1_id, "to": "coordinator", "type": "note", "body": "stale run1" }),
            Some(cross_pane),
        )
        .unwrap_err()
        .code(),
        "consumer_fenced"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_CHECK,
            json!({ "runId": run1_id, "wait": false }),
            Some(cross_pane),
        )
        .unwrap_err()
        .code(),
        "consumer_fenced"
    );
    assert_eq!(
        dispatch_core(
            &hub,
            METHOD_ORCH_MESSAGE_ASK,
            json!({ "runId": run1_id, "body": "stale run1 ask", "timeoutMs": 0 }),
            Some(cross_pane),
        )
        .unwrap_err()
        .code(),
        "consumer_fenced"
    );

    // Run 2 caller works cleanly with implicit runId.
    let (ok_note, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_SEND,
        json!({ "to": "coordinator", "type": "note", "body": "active run2" }),
        Some(cross_pane),
    )
    .unwrap();
    assert_eq!(ok_note["message"]["runId"], run2_id);
}

#[test]
fn worker_start_pane_reuse_idle_and_done_tui_panes() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("tui_reuse.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    let (r, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "TUI Reuse" }),
        Some(10),
    )
    .unwrap();
    let run_id = r["run"]["id"].as_str().unwrap().to_owned();

    // Start dsp_1 fresh -> default lease 300_000, ownsTerminal=true, launchMode=shell, reusedPane=false.
    let (w1, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Initial task", "command": "echo init" }),
        Some(10),
    )
    .unwrap();
    let pane = w1["paneId"].as_u64().unwrap() as u32;
    let dsp1_id = w1["dispatch"]["id"].as_str().unwrap().to_owned();
    assert_eq!(w1["reusedPane"], false);
    assert_eq!(w1["launchMode"], "shell");
    assert_eq!(w1["worker"]["ownsTerminal"], true);
    assert_eq!(w1["worker"]["retained"], false);
    assert_eq!(w1["dispatch"]["leaseTtlMs"], DEFAULT_LEASE_TTL_MS);

    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": w1["task"]["id"],
            "dispatchId": dsp1_id,
            "outcome": "succeeded",
            "summary": "dsp1 done"
        }),
        Some(pane),
    )
    .unwrap();

    // Prepare task_2 with an approved pre-dispatch gate and tricky multi-line/quoted spec.
    let (t2, _) = dispatch_core(
        &hub,
        METHOD_ORCH_TASK_CREATE,
        json!({
            "title": "Reused TUI Task",
            "spec": "Line 1 'quotes' $(pwd)\n/slash-command-attempt\nLine 3"
        }),
        Some(10),
    )
    .unwrap();
    let t2_id = t2["task"]["id"].as_str().unwrap().to_owned();
    let (g2, _) = dispatch_core(
        &hub,
        METHOD_ORCH_GATE_CREATE,
        json!({ "taskId": t2_id, "stage": "pre_dispatch", "question": "Use SQLite?" }),
        Some(10),
    )
    .unwrap();
    dispatch_core(
        &hub,
        METHOD_ORCH_GATE_RESOLVE,
        json!({ "gateId": g2["gate"]["id"], "outcome": "approved", "resolution": "Yes, WAL mode" }),
        Some(10),
    )
    .unwrap();

    // Reuse pane in Idle state with claude.
    host.set_pane_probe(
        pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(301),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(100),
        },
    );
    let (w2, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "taskId": t2_id, "paneId": pane, "agent": "claude", "focus": true }),
        Some(10),
    )
    .unwrap();
    let dsp2_id = w2["dispatch"]["id"].as_str().unwrap().to_owned();
    assert_eq!(w2["reusedPane"], true);
    assert_eq!(w2["launchMode"], "tui_prompt");
    assert_eq!(w2["paneId"], pane);
    assert_eq!(w2["worker"]["ownsTerminal"], true);
    assert_eq!(w2["worker"]["retained"], false);

    // dsp1 atomically transitioned to Released + disowned + fenced.
    hub.read(|s| {
        let old = s.worker_get_by_dispatch(&dsp1_id)?;
        assert_eq!(old.terminal_state, TerminalState::Released);
        assert!(!old.owns_terminal);
        assert!(!old.retained);
        assert!(old.released_at_ms.is_some());
        assert_eq!(
            s.verify_dispatch_not_fenced(&dsp1_id).unwrap_err().code(),
            "consumer_fenced"
        );
        Ok(())
    })
    .unwrap();

    // Verify single-line safe PTY prompt + prompt file contents.
    let sent = host.sent_commands.lock().unwrap().last().unwrap().1.clone();
    assert!(sent.starts_with("[TERUX ORCHESTRATION WORKER PREAMBLE] "));
    assert!(!sent.contains('\n'));
    assert!(!sent.contains('\r'));
    assert!(!sent.contains('\0'));
    assert!(!sent.contains("export TERUX_ORCH_"));
    assert!(!sent.contains("/slash-command-attempt"));
    assert!(sent.contains(&format!("Dispatch ID={dsp2_id}")));
    let prompt_file = PathBuf::from(w2["promptFile"].as_str().unwrap());
    let prompt_contents = std::fs::read_to_string(&prompt_file).unwrap();
    assert!(prompt_contents.contains("- Reused Terminal Notice:"));
    assert!(prompt_contents.contains("Use SQLite? => Yes, WAL mode"));
    assert!(prompt_contents.contains("Line 1 'quotes' $(pwd)\n/slash-command-attempt\nLine 3"));

    // Subsequent calls from caller_pane_id auto-bind to dsp2.
    let (note, _) = dispatch_core(
        &hub,
        METHOD_ORCH_MESSAGE_SEND,
        json!({ "to": "coordinator", "type": "note", "body": "from dsp2" }),
        Some(pane),
    )
    .unwrap();
    assert_eq!(note["message"]["senderDispatchId"], dsp2_id);

    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": t2_id, "dispatchId": dsp2_id, "outcome": "succeeded", "summary": "dsp2 done" }),
        Some(pane),
    )
    .unwrap();

    // Reuse pane in Done state with "cursor" live name + "cursor-agent" arg + "pane" alias and focus=false.
    host.set_pane_probe(
        pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(301),
            agent_state: Some(AgentState::Done),
            agent_name: Some("cursor".into()),
            last_output_ms_ago: Some(25),
        },
    );
    *host.active_space.lock().unwrap() = Some("sp-other".into());
    host.focused_spaces.lock().unwrap().clear();
    let (w3, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": run_id, "pane": pane, "spec": "Cursor follow-up", "agent": "cursor-agent", "focus": false }),
        Some(10),
    )
    .unwrap();
    assert_eq!(w3["reusedPane"], true);
    assert_eq!(w3["launchMode"], "tui_prompt");
    assert_eq!(w3["worker"]["agent"], "cursor-agent");
    assert!(host.focused_spaces.lock().unwrap().is_empty());

    // Generic fallback placeholder "agent" from reducer.rs is tolerated cleanly for TUI reuse, and focus=true focuses space.
    let d3_id = w3["dispatch"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": w3["task"]["id"], "dispatchId": d3_id, "outcome": "succeeded", "summary": "dsp3 done" }),
        Some(pane),
    )
    .unwrap();
    host.set_pane_probe(
        pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(301),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("agent".into()),
            last_output_ms_ago: Some(15),
        },
    );
    let (w4, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "runId": run_id, "paneId": pane, "spec": "Fallback placeholder follow-up", "agent": "claude", "focus": true }),
        Some(10),
    )
    .unwrap();
    let d4_id = w4["dispatch"]["id"].as_str().unwrap().to_owned();
    assert_eq!(w4["reusedPane"], true);
    assert_eq!(w4["launchMode"], "tui_prompt");
    assert_eq!(w4["worker"]["agent"], "claude");
    assert_eq!(
        host.focused_spaces.lock().unwrap().as_slice(),
        &["sp-main".to_owned()]
    );
    let sent4 = host.sent_commands.lock().unwrap().last().unwrap().1.clone();
    assert!(sent4.starts_with("[TERUX ORCHESTRATION WORKER PREAMBLE] "));
    assert!(!sent4.contains(['\n', '\r', '\0']));
    assert!(sent4.contains(&format!("Dispatch ID={d4_id}")));
    let prompt4 = PathBuf::from(w4["promptFile"].as_str().unwrap());
    assert!(prompt4.exists());
    assert!(std::fs::read_to_string(&prompt4).unwrap().contains("Fallback placeholder follow-up"));
    hub.read(|s| {
        assert_eq!(s.worker_get_by_dispatch(&d3_id)?.terminal_state, TerminalState::Released);
        assert_eq!(s.verify_dispatch_not_fenced(&d3_id).unwrap_err().code(), "consumer_fenced");
        let persisted_w4 = s.worker_get_by_dispatch(&d4_id)?;
        assert_eq!(persisted_w4.agent, "claude");
        assert!(persisted_w4.owns_terminal);
        Ok(())
    })
    .unwrap();
}

#[test]
fn worker_start_pane_reuse_shell_panes_leases_and_retry_of() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("shell_reuse.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    let (r, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Shell Reuse" }),
        Some(10),
    )
    .unwrap();
    let run_id = r["run"]["id"].as_str().unwrap().to_owned();

    host.register_user_pane(
        60,
        "sp-shell",
        "/tmp/shell-repo",
        false,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(600),
            agent_state: Some(AgentState::Exited),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(500),
        },
    );

    // 1. Exited agent pane uses shell launch mode with custom command and leaseMs=0 (unleased).
    let (w1, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({
            "paneId": 60,
            "spec": "Attempt 1 spec",
            "command": "echo SHELL_REUSE_1",
            "leaseMs": 0
        }),
        Some(10),
    )
    .unwrap();
    assert_eq!(w1["reusedPane"], true);
    assert_eq!(w1["launchMode"], "shell");
    assert!(w1["dispatch"]["leaseTtlMs"].is_null());
    let cmd1 = host.sent_commands.lock().unwrap().last().unwrap().1.clone();
    assert!(cmd1.contains("export TERUX_ORCH_RUN_ID="));
    assert!(cmd1.contains("SHELL_REUSE_1"));

    let t1_id = w1["task"]["id"].as_str().unwrap().to_owned();
    let dsp1_id = w1["dispatch"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": t1_id, "dispatchId": dsp1_id, "outcome": "failed", "summary": "failed 1" }),
        Some(60),
    )
    .unwrap();

    // Out-of-range leaseMs or invalid retryOf rejects BEFORE touching DB (0 dispatches added).
    let pre_err = hub.read(|s| s.run_show(&run_id)).unwrap();
    assert_eq!(pre_err.tasks.len(), 1);
    assert_eq!(pre_err.dispatches.len(), 1);
    for bad_lease in [1_u64, 9_999, 3_600_001] {
        assert_eq!(
            dispatch_worker(
                &hub,
                &host,
                METHOD_ORCH_WORKER_START,
                json!({ "paneId": 60, "taskId": t1_id, "agent": "codex", "leaseMs": bad_lease }),
                Some(10),
            )
            .unwrap_err()
            .code(),
            "invalid_params"
        );
    }
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_START,
            json!({ "paneId": 60, "spec": "bad", "agent": "codex", "retryOf": dsp1_id }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_params"
    );
    let post_err = hub.read(|s| s.run_show(&run_id)).unwrap();
    assert_eq!(post_err.tasks.len(), 1);
    assert_eq!(post_err.dispatches.len(), 1);

    // 2. agent_state=None pane launches codex via shell and links explicit retryOf + default 300_000ms lease.
    host.set_pane_probe(
        60,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(600),
            agent_state: None,
            agent_name: None,
            last_output_ms_ago: Some(10),
        },
    );
    let (w2, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({
            "paneId": 60,
            "taskId": t1_id,
            "agent": "codex",
            "retryOf": dsp1_id
        }),
        Some(10),
    )
    .unwrap();
    assert_eq!(w2["reusedPane"], true);
    assert_eq!(w2["launchMode"], "shell");
    assert_eq!(w2["dispatch"]["attempt"], 2);
    assert_eq!(w2["dispatch"]["retryOfDispatchId"], dsp1_id);
    assert_eq!(w2["dispatch"]["leaseTtlMs"], DEFAULT_LEASE_TTL_MS);
    let cmd2 = host.sent_commands.lock().unwrap().last().unwrap().1.clone();
    assert!(cmd2.contains("TERUX_ORCH_DISPATCH_ID="));
    assert!(cmd2.contains("codex --no-daemon"));

    // 3. Auto-link attempt 3 omitting retryOf with custom valid leaseMs=15_000.
    let dsp2_id = w2["dispatch"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": t1_id, "dispatchId": dsp2_id, "outcome": "failed", "summary": "failed 2" }),
        Some(60),
    )
    .unwrap();
    let (w3, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({
            "paneId": 60,
            "taskId": t1_id,
            "command": "echo ATTEMPT_3",
            "leaseTtlMs": 15_000
        }),
        Some(10),
    )
    .unwrap();
    assert_eq!(w3["dispatch"]["attempt"], 3);
    assert_eq!(w3["dispatch"]["retryOfDispatchId"], dsp2_id);
    assert_eq!(w3["dispatch"]["leaseTtlMs"], 15_000);
}

#[test]
fn worker_start_pane_reuse_rejections_leak_zero_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("reuse_reject.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    let (r, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Rejections" }),
        Some(10),
    )
    .unwrap();
    let run_id = r["run"]["id"].as_str().unwrap().to_owned();

    // Register coordinator pane 10 with Working state to verify wrong_terminal beats busy state.
    host.register_user_pane(
        10,
        "sp-main",
        "/tmp/repo",
        false,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(100),
            agent_state: Some(AgentState::Working),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(1),
        },
    );
    // Register active worker pane 20, abandoned pane 21, expired pane 22, private pane 70, dead PTY 71, idle claude pane 72.
    let (w_act, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Active worker", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let act_pane = w_act["paneId"].as_u64().unwrap() as u32;

    let (w_ab, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Abandoned worker", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let ab_pane = w_ab["paneId"].as_u64().unwrap() as u32;
    let ab_dsp = w_ab["dispatch"]["id"].as_str().unwrap().to_owned();
    hub.write(|s| {
        s.worker_abandon(AbandonWorkerInput {
            dispatch_id: ab_dsp,
            reason: Some("hung".into()),
        })
    })
    .unwrap();

    let (w_exp, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Expired worker", "agent": "claude", "leaseMs": 10_000 }),
        Some(10),
    )
    .unwrap();
    let exp_pane = w_exp["paneId"].as_u64().unwrap() as u32;
    let exp_dsp = w_exp["dispatch"]["id"].as_str().unwrap().to_owned();
    let exp_at = w_exp["dispatch"]["leaseExpiresAtMs"].as_i64().unwrap();
    hub.write(|s| s.expire_dispatch_lease(&exp_dsp, exp_at)).unwrap();

    host.register_user_pane(
        70,
        "sp-priv",
        "/tmp/repo",
        true,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(700),
            agent_state: None,
            agent_name: None,
            last_output_ms_ago: None,
        },
    );
    host.register_user_pane(
        71,
        "sp-dead",
        "/tmp/repo",
        false,
        PaneProbe {
            pty_alive: false,
            pty_id: None,
            agent_state: Some(AgentState::Exited),
            agent_name: None,
            last_output_ms_ago: None,
        },
    );
    host.register_user_pane(
        72,
        "sp-claude",
        "/tmp/repo",
        false,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(702),
            agent_state: Some(AgentState::Working),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(5),
        },
    );

    // Ensure ab_pane and exp_pane have Idle probes so verify_pane_reusable_for_worker isn't shadowed by busy probe state.
    host.set_pane_probe(
        ab_pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(280),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(50),
        },
    );
    host.set_pane_probe(
        exp_pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(281),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(50),
        },
    );

    let baseline = hub.read(|s| s.run_show(&run_id)).unwrap();
    let base_tasks = baseline.tasks.len();
    let base_dispatches = baseline.dispatches.len();

    let cases: Vec<(Value, &str, Option<&str>)> = vec![
        (json!({ "paneId": 72, "worktree": "new:bad", "spec": "x", "agent": "claude" }), "invalid_params", None),
        (json!({ "paneId": 72, "project": "p", "spec": "x", "agent": "claude" }), "invalid_params", None),
        (json!({ "paneId": 72, "base": "main", "spec": "x", "agent": "claude" }), "invalid_params", None),
        (json!({ "paneId": 72, "spaceId": "wrong-space", "spec": "x", "agent": "claude" }), "invalid_params", None),
        (json!({ "paneId": 9999, "spec": "x", "agent": "claude" }), "worker_not_found", None),
        (json!({ "paneId": 71, "spec": "x", "agent": "claude" }), "worker_not_found", None),
        (json!({ "paneId": 70, "spec": "x", "agent": "claude" }), "invalid_transition", None),
        (json!({ "paneId": 10, "spec": "x", "agent": "claude" }), "wrong_terminal", None),
        (json!({ "paneId": act_pane, "spec": "x", "agent": "claude" }), "dispatch_active", None),
        (json!({ "paneId": ab_pane, "spec": "x", "agent": "claude" }), "invalid_transition", Some("unreleased abandoned dispatch")),
        (json!({ "paneId": exp_pane, "spec": "x", "agent": "claude" }), "invalid_transition", Some("unreleased abandoned dispatch")),
    ];
    for (payload, expected_code, expected_substr) in cases {
        let err = dispatch_worker(&hub, &host, METHOD_ORCH_WORKER_START, payload.clone(), Some(10))
            .unwrap_err();
        assert_eq!(err.code(), expected_code, "unexpected error for {payload}");
        if let Some(substr) = expected_substr {
            assert!(
                err.to_string().contains(substr),
                "expected '{substr}' in '{err}' for {payload}"
            );
        }
    }

    for busy_state in [
        AgentState::Starting,
        AgentState::Working,
        AgentState::NeedsInput,
        AgentState::NeedsApproval,
        AgentState::Error,
    ] {
        host.set_pane_probe(
            72,
            PaneProbe {
                pty_alive: true,
                pty_id: Some(702),
                agent_state: Some(busy_state),
                agent_name: Some("claude".into()),
                last_output_ms_ago: Some(2),
            },
        );
        assert_eq!(
            dispatch_worker(
                &hub,
                &host,
                METHOD_ORCH_WORKER_START,
                json!({ "paneId": 72, "spec": "x", "agent": "claude" }),
                Some(10),
            )
            .unwrap_err()
            .code(),
            "invalid_transition"
        );
    }

    // Idle TUI rejects custom command and mismatched agent CLI.
    host.set_pane_probe(
        72,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(702),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(100),
        },
    );
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_START,
            json!({ "paneId": 72, "spec": "x", "command": "echo nope" }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_transition"
    );
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_START,
            json!({ "paneId": 72, "spec": "x", "agent": "codex" }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_transition"
    );

    // Non-orchestration Terux-detected TUI (e.g. aider) also refuses mismatched reuse (DEFECT-01) with zero PTY writes.
    let cmds_before_aider = host.sent_commands.lock().unwrap().len();
    host.set_pane_probe(
        72,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(702),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("aider".into()),
            last_output_ms_ago: Some(100),
        },
    );
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_START,
            json!({ "paneId": 72, "spec": "x", "agent": "claude" }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "invalid_transition"
    );
    assert_eq!(host.sent_commands.lock().unwrap().len(), cmds_before_aider);

    let after = hub.read(|s| s.run_show(&run_id)).unwrap();
    assert_eq!(after.tasks.len(), base_tasks);
    assert_eq!(after.dispatches.len(), base_dispatches);
}

#[test]
fn worker_release_ownership_transfer_and_user_pane_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("release_own.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Release ownership" }),
        Some(10),
    )
    .unwrap();

    // Live worker on separate pane keeps owns_terminal=true across operations on owned_pane and user pane 80.
    let (w_other, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Separate pane worker", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let other_dsp = w_other["dispatch"]["id"].as_str().unwrap().to_owned();

    // Part A: Orchestration-owned pane reused dsp1 -> dsp2.
    let (w1, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Owned 1", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let owned_pane = w1["paneId"].as_u64().unwrap() as u32;
    let dsp1_id = w1["dispatch"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": w1["task"]["id"], "dispatchId": dsp1_id, "outcome": "succeeded", "summary": "ok1" }),
        Some(owned_pane),
    )
    .unwrap();
    host.set_pane_probe(
        owned_pane,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(250),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("claude".into()),
            last_output_ms_ago: Some(10),
        },
    );
    let (w2, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "paneId": owned_pane, "spec": "Owned 2", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    let dsp2_id = w2["dispatch"]["id"].as_str().unwrap().to_owned();

    // Stale release on dsp1 while dsp2 is active does NOT close pane or change dsp2.
    let stale_rel = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": dsp1_id }),
        Some(10),
    )
    .unwrap();
    assert_eq!(stale_rel.1, None);
    assert_eq!(stale_rel.0["released"], true);
    assert_eq!(stale_rel.0["paneClosed"], false);
    assert!(stale_rel.0["closedPaneId"].is_null());
    assert!(host.closed_panes.lock().unwrap().is_empty());

    // Active dsp2 refuses release.
    assert_eq!(
        dispatch_worker(
            &hub,
            &host,
            METHOD_ORCH_WORKER_RELEASE,
            json!({ "dispatchId": dsp2_id }),
            Some(10),
        )
        .unwrap_err()
        .code(),
        "dispatch_not_settled"
    );

    // Settle dsp2, release once -> closes owned pane once; repeat release -> paneClosed=false.
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": w2["task"]["id"], "dispatchId": dsp2_id, "outcome": "succeeded", "summary": "ok2" }),
        Some(owned_pane),
    )
    .unwrap();
    let rel2 = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": dsp2_id }),
        Some(10),
    )
    .unwrap();
    assert!(rel2.1.is_some());
    assert_eq!(rel2.0["paneClosed"], true);
    assert_eq!(rel2.0["closedPaneId"], owned_pane);
    assert_eq!(host.closed_panes.lock().unwrap().as_slice(), &[owned_pane]);

    let rel2_repeat = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": dsp2_id }),
        Some(10),
    )
    .unwrap();
    assert_eq!(rel2_repeat.1, None);
    assert_eq!(rel2_repeat.0["paneClosed"], false);
    assert!(rel2_repeat.0["closedPaneId"].is_null());
    assert_eq!(host.closed_panes.lock().unwrap().as_slice(), &[owned_pane]);
    hub.read(|s| {
        assert!(s.worker_get_by_dispatch(&other_dsp)?.owns_terminal);
        Ok(())
    })
    .unwrap();

    // Part B: Pre-existing user pane 80 preserves ownsTerminal=false and is NEVER closed on release.
    host.register_user_pane(
        80,
        "sp-user",
        "/tmp/user",
        false,
        PaneProbe {
            pty_alive: true,
            pty_id: Some(800),
            agent_state: Some(AgentState::Idle),
            agent_name: Some("codex".into()),
            last_output_ms_ago: Some(20),
        },
    );
    let (uw1, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "paneId": 80, "spec": "User 1", "agent": "codex" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(uw1["worker"]["ownsTerminal"], false);
    assert_eq!(uw1["worker"]["retained"], true);
    let ud1 = uw1["dispatch"]["id"].as_str().unwrap().to_owned();
    hub.read(|s| {
        let p = s.worker_get_by_dispatch(&ud1)?;
        assert!(!p.owns_terminal);
        assert!(p.retained);
        Ok(())
    })
    .unwrap();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": uw1["task"]["id"], "dispatchId": ud1, "outcome": "succeeded", "summary": "u1" }),
        Some(80),
    )
    .unwrap();

    let (uw2, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "paneId": 80, "spec": "User 2", "agent": "codex" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(uw2["worker"]["ownsTerminal"], false);
    assert_eq!(uw2["worker"]["retained"], true);
    let ud2 = uw2["dispatch"]["id"].as_str().unwrap().to_owned();
    hub.read(|s| {
        let p = s.worker_get_by_dispatch(&ud2)?;
        assert!(!p.owns_terminal);
        assert!(p.retained);
        Ok(())
    })
    .unwrap();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({ "taskId": uw2["task"]["id"], "dispatchId": ud2, "outcome": "succeeded", "summary": "u2" }),
        Some(80),
    )
    .unwrap();

    let rel_user = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": ud2 }),
        Some(10),
    )
    .unwrap();
    assert_eq!(rel_user.0["released"], true);
    assert_eq!(rel_user.0["paneClosed"], false);
    assert!(rel_user.0["closedPaneId"].is_null());
    assert_eq!(rel_user.0["worker"]["terminalState"], "released");
    assert_eq!(rel_user.0["worker"]["retained"], false);
    assert!(!host.closed_panes.lock().unwrap().contains(&80));

    // Part C (DEFECT-02): Stale unreleased closed-run row on recycled pane_id 85 does NOT block fresh owner release.
    let (r_stale, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Stale closed pane 85" }),
        Some(12),
    )
    .unwrap();
    let r_stale_id = r_stale["run"]["id"].as_str().unwrap().to_owned();
    let stale_dsp = hub.write(|store| {
        let ts = store.task_create(terax_orchestration::CreateTaskInput {
            run_id: r_stale_id.clone(),
            title: "Stale 85".into(),
            spec: "S".into(),
            deps: vec![],
        })?;
        let ds = store.dispatch_create(CreateDispatchInput { task_id: ts.id, ..Default::default() })?;
        store.worker_register(RegisterWorkerInput {
            run_id: r_stale_id.clone(),
            dispatch_id: ds.id.clone(),
            parent_pane_id: Some(12),
            pane_id: 85,
            tab_id: 8,
            space_id: "sp-85".into(),
            worktree_path: "/tmp/wt-85".into(),
            worktree_name: None,
            project_id: None,
            agent: "claude".into(),
        })?;
        store.run_close(&r_stale_id)?;
        Ok(ds.id)
    })
    .unwrap();

    host.next_pane.store(85, Ordering::Relaxed);
    let (w_recycled, _) = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Fresh spawn on recycled pane 85", "agent": "claude" }),
        Some(10),
    )
    .unwrap();
    assert_eq!(w_recycled["paneId"], 85);
    assert_eq!(w_recycled["worker"]["ownsTerminal"], true);
    let rec_dsp = w_recycled["dispatch"]["id"].as_str().unwrap().to_owned();
    dispatch_core(
        &hub,
        METHOD_ORCH_WORKER_DONE,
        json!({
            "taskId": w_recycled["task"]["id"],
            "dispatchId": rec_dsp,
            "outcome": "succeeded",
            "summary": "recycled 85 done"
        }),
        Some(85),
    )
    .unwrap();

    let rel_recycled = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_RELEASE,
        json!({ "dispatchId": rec_dsp }),
        Some(10),
    )
    .unwrap();
    assert_eq!(rel_recycled.0["released"], true);
    assert_eq!(rel_recycled.0["paneClosed"], true);
    assert_eq!(rel_recycled.0["closedPaneId"], 85);
    assert!(host.closed_panes.lock().unwrap().contains(&85));
    hub.read(|s| {
        let stale_w = s.worker_get_by_dispatch(&stale_dsp)?;
        assert!(!stale_w.owns_terminal);
        assert_eq!(stale_w.terminal_state, TerminalState::Live);
        let released_w = s.worker_get_by_dispatch(&rec_dsp)?;
        assert_eq!(released_w.terminal_state, TerminalState::Released);
        assert!(!released_w.retained);
        Ok(())
    })
    .unwrap();
}

#[test]
fn worker_start_oversized_failure_reason_truncates_safely() {
    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("oversize_fail.sqlite3")).unwrap();
    let host = FakeWorkerHost::new(dir.path().join("prompts"));

    let (r, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Oversized fail" }),
        Some(10),
    )
    .unwrap();
    let run_id = r["run"]["id"].as_str().unwrap().to_owned();

    let huge = format!("hook\0err {}", "ế".repeat(6_000));
    *host.fail_worktree_reason.lock().unwrap() = Some(huge);

    let err = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Trigger hook fail", "worktree": "new:wt-big", "agent": "claude" }),
        Some(10),
    )
    .unwrap_err();
    assert_eq!(err.code(), "worker_start_failed");

    let summary = hub.read(|s| s.run_show(&run_id)).unwrap();
    assert_eq!(summary.dispatches.len(), 1);
    let dsp = &summary.dispatches[0];
    assert_eq!(dsp.status, DispatchStatus::Stopped);
    let msg = dsp.summary.as_deref().unwrap();
    assert!(!msg.contains('\0'));
    assert_eq!(msg.len(), 8_190);
    assert!(msg.ends_with("..."));
    assert!(msg.starts_with("worker-start failed at worktree_create: hookerr "));

    // Exact MAX_SUMMARY_BYTES boundary (`<= MAX_SUMMARY_BYTES`) is NOT truncated.
    let prefix = "worker-start failed at worktree_create: ";
    let exact_reason = "a".repeat(MAX_SUMMARY_BYTES - prefix.len());
    *host.fail_worktree_reason.lock().unwrap() = Some(exact_reason.clone());
    let err_exact = dispatch_worker(
        &hub,
        &host,
        METHOD_ORCH_WORKER_START,
        json!({ "spec": "Trigger exact boundary", "worktree": "new:wt-exact", "agent": "claude" }),
        Some(10),
    )
    .unwrap_err();
    assert_eq!(err_exact.code(), "worker_start_failed");
    let v_exact: Value = serde_json::from_str(&err_exact.to_string()).unwrap();
    let exact_dsp = hub
        .read(|s| s.dispatch_get(v_exact["residualResources"]["dispatchId"].as_str().unwrap()))
        .unwrap();
    let exact_msg = exact_dsp.summary.as_deref().unwrap();
    assert_eq!(exact_msg.len(), MAX_SUMMARY_BYTES);
    assert!(!exact_msg.ends_with("..."));
    assert_eq!(exact_msg, format!("{prefix}{exact_reason}"));
}

#[test]
fn collect_worker_nodes_deduplicates_reused_panes() {
    use std::collections::HashSet;
    use terax_orchestration::RunStatus;
    use super::tree::{collect_worker_nodes, worker_node_rank};

    let dir = tempfile::tempdir().unwrap();
    let hub = OrchHub::open(dir.path().join("dedup_tree.sqlite3")).unwrap();

    let (r1, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Dedup tree" }),
        Some(10),
    )
    .unwrap();
    let run_id = r1["run"]["id"].as_str().unwrap().to_owned();

    // Pane 50: two non-released settled dispatches (dsp_old, dsp_mid), plus active dsp_active -> active wins.
    // Pane 51: two non-released settled dispatches (dsp_p51_old, dsp_p51_new) -> newer rowid/timestamp wins.
    let p50_51 = hub
        .write(|store| {
            let t_old = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P50 Old".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let t_mid = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P50 Mid".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let t_act = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P50 Active".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let t_51a = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P51 Older".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let t_51b = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P51 Newer".into(),
                spec: "S".into(),
                deps: vec![],
            })?;

            let d_old = store.dispatch_create(CreateDispatchInput { task_id: t_old.id.clone(), ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d_old.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 50,
                tab_id: 2,
                space_id: "sp-50".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            store.dispatch_settle(&d_old.id, DispatchStatus::Succeeded, Some("old".into()), vec![], None)?;

            let d_mid = store.dispatch_create(CreateDispatchInput { task_id: t_mid.id.clone(), ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d_mid.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 50,
                tab_id: 2,
                space_id: "sp-50".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            store.dispatch_settle(&d_mid.id, DispatchStatus::Failed, Some("mid".into()), vec![], None)?;

            let d_act = store.dispatch_create(CreateDispatchInput { task_id: t_act.id.clone(), ..Default::default() })?;
            let w_act = store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d_act.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 50,
                tab_id: 2,
                space_id: "sp-50".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })?;

            let d_51a = store.dispatch_create(CreateDispatchInput { task_id: t_51a.id.clone(), ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d_51a.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 51,
                tab_id: 3,
                space_id: "sp-51".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            store.dispatch_settle(&d_51a.id, DispatchStatus::Succeeded, Some("51a".into()), vec![], None)?;

            let d_51b = store.dispatch_create(CreateDispatchInput { task_id: t_51b.id.clone(), ..Default::default() })?;
            let w_51b = store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d_51b.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 51,
                tab_id: 3,
                space_id: "sp-51".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "gemini".into(),
            })?;
            // Ensure settled_at_ms is strictly later than w_51b.created_at_ms without raw SQL.
            std::thread::sleep(Duration::from_millis(3));
            let (d_51b_settled, _) = store.dispatch_settle(&d_51b.id, DispatchStatus::Stopped, Some("51b".into()), vec![], None)?;
            let settled_51b_ms = d_51b_settled.settled_at_ms.unwrap();
            assert!(settled_51b_ms > w_51b.created_at_ms);

            Ok((d_act.id, w_act.created_at_ms, d_51b.id, settled_51b_ms))
        })
        .unwrap();
    let (dsp_act_id, dsp_act_created_ms, dsp_p51_new_id, settled_51b_ms) = p50_51;

    // Pane 52: two closed-run rows where earlier rowid is Active and later rowid is Settled -> Active wins.
    // Pane 53: closed-run Active row followed by open-run Settled row -> Open run wins.
    // Pane 54: two open-run settled rows where earlier-inserted worker has HIGHER created_at_ms -> created_at_ms beats seq_idx.
    let (r_closed1, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Closed run 1" }),
        Some(12),
    )
    .unwrap();
    let r_closed1_id = r_closed1["run"]["id"].as_str().unwrap().to_owned();
    let (r_closed2, _) = dispatch_core(
        &hub,
        METHOD_ORCH_RUN_CREATE,
        json!({ "objective": "Closed run 2" }),
        Some(13),
    )
    .unwrap();
    let r_closed2_id = r_closed2["run"]["id"].as_str().unwrap().to_owned();

    let p52_54 = hub
        .write(|store| {
            let t52_a = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: r_closed1_id.clone(),
                title: "P52 ActiveFirst".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let d52_a = store.dispatch_create(CreateDispatchInput { task_id: t52_a.id, ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: r_closed1_id.clone(),
                dispatch_id: d52_a.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 52,
                tab_id: 4,
                space_id: "sp-52".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;

            let t53_closed = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: r_closed1_id.clone(),
                title: "P53 ClosedActive".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let d53_closed = store.dispatch_create(CreateDispatchInput { task_id: t53_closed.id, ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: r_closed1_id.clone(),
                dispatch_id: d53_closed.id,
                parent_pane_id: Some(10),
                pane_id: 53,
                tab_id: 5,
                space_id: "sp-53".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            store.run_close(&r_closed1_id)?;

            let t52_b = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: r_closed2_id.clone(),
                title: "P52 SettledLater".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let d52_b = store.dispatch_create(CreateDispatchInput { task_id: t52_b.id, ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: r_closed2_id.clone(),
                dispatch_id: d52_b.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 52,
                tab_id: 4,
                space_id: "sp-52".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })?;
            store.dispatch_settle(&d52_b.id, DispatchStatus::Succeeded, Some("52b".into()), vec![], None)?;
            store.run_close(&r_closed2_id)?;

            let t53_open = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P53 OpenSettled".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let d53_open = store.dispatch_create(CreateDispatchInput { task_id: t53_open.id, ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d53_open.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 53,
                tab_id: 5,
                space_id: "sp-53".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })?;
            store.dispatch_settle(&d53_open.id, DispatchStatus::Succeeded, Some("53 open".into()), vec![], None)?;

            let t54_a = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P54 Earlier".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let t54_b = store.task_create(terax_orchestration::CreateTaskInput {
                run_id: run_id.clone(),
                title: "P54 Later".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let d54_a = store.dispatch_create(CreateDispatchInput { task_id: t54_a.id, ..Default::default() })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d54_a.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 54,
                tab_id: 6,
                space_id: "sp-54".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            store.dispatch_settle(&d54_a.id, DispatchStatus::Succeeded, Some("54a".into()), vec![], None)?;
            std::thread::sleep(Duration::from_millis(3));
            let d54_b = store.dispatch_create(CreateDispatchInput { task_id: t54_b.id, ..Default::default() })?;
            let w54_b = store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: d54_b.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 54,
                tab_id: 6,
                space_id: "sp-54".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "gemini".into(),
            })?;
            std::thread::sleep(Duration::from_millis(3));
            let (d54_b_settled, _) = store.dispatch_settle(&d54_b.id, DispatchStatus::Failed, Some("54b".into()), vec![], None)?;
            let settled_54b_ms = d54_b_settled.settled_at_ms.unwrap();
            assert!(settled_54b_ms > w54_b.created_at_ms);
            Ok((d52_a.id, d53_open.id, d54_b.id, settled_54b_ms))
        })
        .unwrap();
    let (dsp_p52_act_id, dsp_p53_open_id, dsp_p54_winner_id, settled_54b_ms) = p52_54;

    // Directly pin every rank comparator axis in worker_node_rank (seq_idx tie & created_at_ms vs -created_at_ms).
    assert!(
        worker_node_rank(RunStatus::Open, DispatchStatus::Succeeded, 1_000, 1)
            > worker_node_rank(RunStatus::Open, DispatchStatus::Succeeded, 1_000, 0)
    );
    assert!(
        worker_node_rank(RunStatus::Open, DispatchStatus::Succeeded, 5_000, 0)
            > worker_node_rank(RunStatus::Open, DispatchStatus::Succeeded, 2_000, 1)
    );
    assert!(
        worker_node_rank(RunStatus::Open, DispatchStatus::Active, 100, 0)
            > worker_node_rank(RunStatus::Open, DispatchStatus::Succeeded, 9_999, 99)
    );
    assert!(
        worker_node_rank(RunStatus::Open, DispatchStatus::Failed, 100, 0)
            > worker_node_rank(RunStatus::Closed, DispatchStatus::Active, 9_999, 99)
    );

    let live_panes: HashSet<u32> = [10, 50, 51, 52, 53, 54].into_iter().collect();
    let nodes = collect_worker_nodes(&hub, &live_panes).unwrap();
    assert_eq!(nodes.len(), 5);
    assert_eq!(nodes[0].pane_id, 50);
    assert_eq!(nodes[0].dispatch_id, dsp_act_id);
    assert_eq!(nodes[0].status, "active");
    assert_eq!(nodes[0].agent, "codex");
    assert_eq!(nodes[0].updated_at_ms, dsp_act_created_ms);
    assert_eq!(nodes[1].pane_id, 51);
    assert_eq!(nodes[1].dispatch_id, dsp_p51_new_id);
    assert_eq!(nodes[1].status, "stopped");
    assert_eq!(nodes[1].agent, "gemini");
    assert_eq!(nodes[1].updated_at_ms, settled_51b_ms);
    assert_eq!(nodes[2].pane_id, 52);
    assert_eq!(nodes[2].dispatch_id, dsp_p52_act_id);
    assert_eq!(nodes[2].status, "active");
    assert_eq!(nodes[2].agent, "claude");
    assert_eq!(nodes[3].pane_id, 53);
    assert_eq!(nodes[3].dispatch_id, dsp_p53_open_id);
    assert_eq!(nodes[3].status, "succeeded");
    assert_eq!(nodes[3].agent, "codex");
    assert_eq!(nodes[4].pane_id, 54);
    assert_eq!(nodes[4].dispatch_id, dsp_p54_winner_id);
    assert_eq!(nodes[4].status, "failed");
    assert_eq!(nodes[4].agent, "gemini");
    assert_eq!(nodes[4].updated_at_ms, settled_54b_ms);
}

