use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use terax_control_protocol::{
    METHOD_ORCH_MESSAGE_ASK, METHOD_ORCH_MESSAGE_CHECK, METHOD_ORCH_MESSAGE_REPLY,
    METHOD_ORCH_MESSAGE_SEND, METHOD_ORCH_RUN_CLOSE, METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST,
    METHOD_ORCH_RUN_SHOW, METHOD_ORCH_TASK_CREATE, METHOD_ORCH_TASK_LIST, METHOD_ORCH_TASK_UPDATE,
    METHOD_ORCH_WORKER_DONE,
};
use terax_orchestration::{CreateDispatchInput, OrchHub, RegisterWorkerInput};

use super::handlers::dispatch_core;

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
