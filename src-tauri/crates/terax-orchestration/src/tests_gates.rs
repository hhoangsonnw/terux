use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};

use crate::hub::OrchHub;
use crate::model::{
    CheckMailboxInput, CreateDispatchInput, CreateGateInput, CreateRunInput, CreateTaskInput,
    DispatchStatus, GateStage, GateStatus, ListGatesInput, MAX_GATE_OPTION_BYTES, MAX_GATE_OPTIONS,
    MAX_GATE_QUESTION_BYTES, MAX_GATE_RESOLUTION_BYTES, MessageType, RecipientRole,
    RegisterWorkerInput, ResolveGateInput, SendMessageInput, SenderRole, TaskStatus,
    UpdateTaskInput, WorkerDoneInput,
};
use crate::schema::V1_SCHEMA_SQL;
use crate::{SCHEMA_VERSION, Store};

fn open_with_run_and_task() -> (Store, String, String) {
    let mut store = Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "Gate test run".into(),
            coordinator_pane_id: Some(10),
        })
        .unwrap();
    let task = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Task A".into(),
            spec: "Implement feature".into(),
            deps: vec![],
        })
        .unwrap();
    (store, run.id, task.id)
}

#[test]
fn v1_file_migrates_cleanly_to_v2_preserving_all_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_v1.sqlite3");

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")
            .unwrap();
        conn.execute_batch(V1_SCHEMA_SQL).unwrap();
        conn.execute_batch("PRAGMA user_version = 1;").unwrap();

        conn.execute(
            "INSERT INTO runs (id, objective, coordinator_pane_id, status, created_at_ms)
             VALUES ('run_legacy1', 'Legacy run', 7, 'open', 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, run_id, title, spec, status, created_at_ms, updated_at_ms)
             VALUES ('task_legacy_dep', 'run_legacy1', 'Dep task', 'Done', 'completed', 105, 105)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, run_id, title, spec, status, created_at_ms, updated_at_ms)
             VALUES ('task_legacy1', 'run_legacy1', 'Legacy task', 'Spec', 'in_progress', 110, 110)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_deps (task_id, depends_on_task_id) VALUES ('task_legacy1', 'task_legacy_dep')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dispatches (id, run_id, task_id, attempt, depth, status, created_at_ms)
             VALUES ('dsp_legacy1', 'run_legacy1', 'task_legacy1', 1, 1, 'active', 120)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO workers (id, run_id, dispatch_id, pane_id, tab_id, space_id, worktree_path, agent, terminal_state, created_at_ms)
             VALUES ('wkr_legacy1', 'run_legacy1', 'dsp_legacy1', 42, 3, 'sp_1', '/tmp/wt', 'codex', 'live', 130)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (id, run_id, sender_role, sender_dispatch_id, recipient_role, msg_type, body, created_at_ms)
             VALUES ('msg_legacy1', 'run_legacy1', 'worker', 'dsp_legacy1', 'coordinator', 'note', 'hello', 140)",
            [],
        )
        .unwrap();
        let seq: i64 = conn
            .query_row(
                "SELECT seq FROM messages WHERE id = 'msg_legacy1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO deliveries (id, run_id, recipient_role, created_at_ms, acked_at_ms)
             VALUES ('dlv_legacy1', 'run_legacy1', 'coordinator', 145, 146)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO delivery_messages (delivery_id, message_seq) VALUES ('dlv_legacy1', ?1)",
            params![seq],
        )
        .unwrap();
    }

    let mut store = Store::open(&db_path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(store.foreign_keys_enabled().unwrap());

    let summary = store.run_show("run_legacy1").unwrap();
    assert_eq!(summary.run.objective, "Legacy run");
    assert_eq!(summary.tasks.len(), 2);
    assert_eq!(
        summary
            .tasks
            .iter()
            .find(|t| t.id == "task_legacy1")
            .unwrap()
            .deps,
        vec!["task_legacy_dep".to_owned()]
    );
    assert_eq!(summary.dispatches.len(), 1);
    assert_eq!(summary.workers.len(), 1);
    assert!(summary.gates.is_empty());

    let post_gate_hold: i64 = store
        .conn()
        .query_row(
            "SELECT post_gate_hold FROM tasks WHERE id = 'task_legacy1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(post_gate_hold, 0);

    let (owns_terminal, retained, abandoned_at_ms): (i64, i64, Option<i64>) = store
        .conn()
        .query_row(
            "SELECT owns_terminal, retained, abandoned_at_ms FROM workers WHERE id = 'wkr_legacy1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(owns_terminal, 1);
    assert_eq!(retained, 0);
    assert_eq!(abandoned_at_ms, None);

    #[derive(Debug, PartialEq, Eq)]
    struct DispatchV2Cols {
        retry_of: Option<String>,
        lease_ttl: Option<i64>,
        last_hb: Option<i64>,
        lease_exp: Option<i64>,
        hb_phase: Option<String>,
        fail_reason: Option<String>,
    }
    let dispatch_cols = store
        .conn()
        .query_row(
            "SELECT retry_of_dispatch_id, lease_ttl_ms, last_heartbeat_at_ms,
                    lease_expires_at_ms, heartbeat_phase, failure_reason
             FROM dispatches WHERE id = 'dsp_legacy1'",
            [],
            |row| {
                Ok(DispatchV2Cols {
                    retry_of: row.get(0)?,
                    lease_ttl: row.get(1)?,
                    last_hb: row.get(2)?,
                    lease_exp: row.get(3)?,
                    hb_phase: row.get(4)?,
                    fail_reason: row.get(5)?,
                })
            },
        )
        .unwrap();
    assert_eq!(dispatch_cols.retry_of, None);
    assert_eq!(dispatch_cols.lease_ttl, None);
    assert_eq!(dispatch_cols.last_hb, None);
    assert_eq!(dispatch_cols.lease_exp, None);
    assert_eq!(dispatch_cols.hb_phase, None);
    assert_eq!(dispatch_cols.fail_reason, None);

    let delivery_count: i64 = store
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM delivery_messages WHERE delivery_id = 'dlv_legacy1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(delivery_count, 1);

    let gate = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: "task_legacy1".into(),
            stage: GateStage::PostCompletion,
            question: "Deploy after legacy migration?".into(),
            options: vec!["yes".into(), "no".into()],
        })
        .unwrap();
    assert_eq!(gate.run_id, "run_legacy1");
    assert_eq!(gate.status, GateStatus::Pending);

    // Reopen must remain idempotent at v2.
    drop(store);
    let reopened = Store::open(&db_path).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), 2);
    assert_eq!(reopened.gate_get(&gate.id).unwrap().id, gate.id);
}

#[test]
fn gate_create_validates_bounds_duplicates_and_state() {
    let (mut store, run_id, task_id) = open_with_run_and_task();
    let other_run = store
        .run_create(CreateRunInput {
            objective: "Other run".into(),
            coordinator_pane_id: None,
        })
        .unwrap();

    for bad_question in ["   \n", "bad\0q", &"q".repeat(MAX_GATE_QUESTION_BYTES + 1)] {
        let err = store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: bad_question.to_owned(),
                options: vec![],
            })
            .unwrap_err();
        assert_eq!(err.code(), "invalid_params");
    }

    let too_many_opts: Vec<String> = (0..=MAX_GATE_OPTIONS).map(|i| format!("opt_{i}")).collect();
    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: "Too many options?".into(),
                options: too_many_opts,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: "Long option?".into(),
                options: vec!["x".repeat(MAX_GATE_OPTION_BYTES + 1)],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: "Duplicate trimmed options?".into(),
                options: vec![" yes ".into(), "yes".into()],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: Some("   ".into()),
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: "Blank run id?".into(),
                options: vec![],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: Some(other_run.id),
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: "Cross run?".into(),
                options: vec![],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    let task_manual_in_prog = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Manual InProgress".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    store
        .task_update(UpdateTaskInput {
            task_id: task_manual_in_prog.id.clone(),
            status: TaskStatus::InProgress,
            note: None,
        })
        .unwrap();
    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_manual_in_prog.id,
                stage: GateStage::PreDispatch,
                question: "Too late for manual in_progress?".into(),
                options: vec![],
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: Some(run_id.clone()),
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: "Too late for pre_dispatch?".into(),
                options: vec![],
            })
            .unwrap_err()
            .code(),
        "dispatch_active"
    );

    store
        .dispatch_settle(&dsp.id, DispatchStatus::Succeeded, Some("ok".into()), vec![], None)
        .unwrap();

    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_id.clone(),
                stage: GateStage::PostCompletion,
                question: "Already completed?".into(),
                options: vec![],
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    store.run_close(&run_id).unwrap();
    let task2_err = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id,
            stage: GateStage::PostCompletion,
            question: "Closed run?".into(),
            options: vec![],
        })
        .unwrap_err();
    assert_eq!(task2_err.code(), "run_closed");
}

#[test]
fn pre_dispatch_gate_blocks_and_unblocks_dispatch_and_manual_start() {
    let (mut store, run_id, task_id) = open_with_run_and_task();
    let gate = store
        .gate_create(CreateGateInput {
            run_id: Some(run_id.clone()),
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: "Which DB migration strategy?".into(),
            options: vec!["additive".into(), "rewrite".into()],
        })
        .unwrap();
    assert_eq!(gate.status, GateStatus::Pending);

    // Pending pre_dispatch gate blocks dispatch_create and manual task_update(InProgress).
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task_id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "gate_pending"
    );
    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: task_id.clone(),
                status: TaskStatus::InProgress,
                note: None,
            })
            .unwrap_err()
            .code(),
        "gate_pending"
    );

    // Approved resolution must match declared options when non-empty.
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: gate.id.clone(),
                status: GateStatus::Approved,
                resolution: "drop-tables".into(),
                resolved_by_pane_id: Some(10),
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: gate.id.clone(),
                status: GateStatus::Pending,
                resolution: "additive".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: gate.id.clone(),
                status: GateStatus::Approved,
                resolution: "x".repeat(MAX_GATE_RESOLUTION_BYTES + 1),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    let resolved = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate.id.clone(),
            status: GateStatus::Approved,
            resolution: "additive".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(resolved.gate.status, GateStatus::Approved);
    assert_eq!(resolved.gate.resolution.as_deref(), Some("additive"));
    assert_eq!(resolved.gate.resolved_by_pane_id, Some(10));
    assert!(resolved.gate.resolved_at_ms.is_some());
    assert_eq!(resolved.task.status, TaskStatus::Pending);

    // Second resolve rejected with already_settled.
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: gate.id,
                status: GateStatus::Rejected,
                resolution: "too late".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "already_settled"
    );

    // Add a second gate and cancel it (waiving block without failure).
    let gate2 = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: "Optional security check?".into(),
            options: vec!["ok".into()],
        })
        .unwrap();
    let waived = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate2.id,
            status: GateStatus::Cancelled,
            resolution: "not needed".into(),
            resolved_by_pane_id: None,
        })
        .unwrap();
    assert_eq!(waived.gate.status, GateStatus::Cancelled);

    // Now dispatch succeeds!
    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp.attempt, 1);

    // Create a second task, reject its pre_dispatch gate -> Pending moves to Failed and blocks dispatch.
    let task_b = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task B".into(),
            spec: "Spec B".into(),
            deps: vec![],
        })
        .unwrap();
    let gate_b = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_b.id.clone(),
            stage: GateStage::PreDispatch,
            question: "Proceed with risky change?".into(),
            options: vec![],
        })
        .unwrap();
    let rejected_b = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate_b.id,
            status: GateStatus::Rejected,
            resolution: "Out of scope".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(rejected_b.task.status, TaskStatus::Failed);
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task_b.id,
                parent_dispatch_id: None,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "gate_rejected"
    );

    let list_all = store
        .gate_list(ListGatesInput {
            run_id,
            task_id: Some(task_id),
            status: Some(GateStatus::Approved),
        })
        .unwrap();
    assert_eq!(list_all.len(), 1);
}

#[test]
fn post_completion_gate_holds_task_and_downstream_deps_until_resolved() {
    let (mut store, run_id, task_id) = open_with_run_and_task();
    let downstream = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Downstream".into(),
            spec: "Depends on Task A".into(),
            deps: vec![task_id.clone()],
        })
        .unwrap();

    let gate1 = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Merge PR #1?".into(),
            options: vec!["merge".into(), "hold".into()],
        })
        .unwrap();
    let gate2 = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Sign off QA?".into(),
            options: vec![],
        })
        .unwrap();

    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    store
        .register_worker_for_test(&run_id, &dsp.id, 33);

    let done = store
        .worker_done(WorkerDoneInput {
            task_id: task_id.clone(),
            dispatch_id: dsp.id.clone(),
            caller_pane_id: Some(33),
            outcome: DispatchStatus::Succeeded,
            summary: "Code ready".into(),
            files_modified: vec!["src/lib.rs".into()],
            report_path: None,
        })
        .unwrap();

    assert_eq!(done.dispatch.status, DispatchStatus::Succeeded);
    assert_eq!(done.task.status, TaskStatus::InProgress);
    let meta = done.message.metadata.unwrap();
    let expected_gate_ids = vec![gate1.id.clone(), gate2.id.clone()];
    assert_eq!(
        meta["pendingPostGateIds"],
        serde_json::json!(expected_gate_ids)
    );

    // Downstream remains blocked and manual Completed override is refused while gates stay pending.
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: downstream.id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "dependencies_pending"
    );
    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: task_id.clone(),
                status: TaskStatus::Completed,
                note: None,
            })
            .unwrap_err()
            .code(),
        "gate_pending"
    );

    // Resolve first gate -> task still InProgress because gate2 is pending.
    let res1 = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate1.id,
            status: GateStatus::Approved,
            resolution: "merge".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(res1.task.status, TaskStatus::InProgress);

    // Resolve second gate -> task now transitions to Completed and unblocks downstream!
    let res2 = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate2.id,
            status: GateStatus::Approved,
            resolution: "LGTM".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(res2.task.status, TaskStatus::Completed);

    let downstream_dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: downstream.id,
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(downstream_dsp.attempt, 1);

    let summary = store.run_show(&run_id).unwrap();
    let summary_gate_ids: Vec<String> = summary.gates.into_iter().map(|g| g.id).collect();
    assert_eq!(summary_gate_ids, expected_gate_ids);
}

#[test]
fn rejected_post_completion_gate_fails_task_and_supersedes_on_retry() {
    let (mut store, run_id, task_id) = open_with_run_and_task();
    let gate_v1 = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Approve release v1?".into(),
            options: vec!["ship".into()],
        })
        .unwrap();

    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    store
        .dispatch_settle(&dsp1.id, DispatchStatus::Succeeded, Some("done 1".into()), vec![], None)
        .unwrap();

    let rejected = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate_v1.id.clone(),
            status: GateStatus::Rejected,
            resolution: "Missing edge-case test".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(rejected.task.status, TaskStatus::Failed);

    // Retrying creates dsp2 and supersedes gate_v1 cleanly.
    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp2.attempt, 2);

    let superseded = store.gate_get(&gate_v1.id).unwrap();
    assert_eq!(superseded.status, GateStatus::Rejected);
    assert_eq!(
        superseded.superseded_by_dispatch_id.as_deref(),
        Some(dsp2.id.as_str())
    );

    // Add a second post gate, reject it, waive Rejected -> Cancelled while Failed (stays Failed!),
    // then retry a 3rd attempt (dsp3) and verify gate_v1 still points to dsp2 while waived gate_v2 stays None.
    let gate_v2 = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Approve release v2?".into(),
            options: vec!["ship".into()],
        })
        .unwrap();
    let (settled2, held_task2) = store
        .dispatch_settle(&dsp2.id, DispatchStatus::Succeeded, Some("done 2".into()), vec![], None)
        .unwrap();
    assert_eq!(settled2.status, DispatchStatus::Succeeded);
    assert_eq!(held_task2.status, TaskStatus::InProgress);

    let rejected_v2 = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate_v2.id.clone(),
            status: GateStatus::Rejected,
            resolution: "Need soak test".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(rejected_v2.task.status, TaskStatus::Failed);

    let waived_v2 = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate_v2.id.clone(),
            status: GateStatus::Cancelled,
            resolution: "Waived".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(waived_v2.gate.status, GateStatus::Cancelled);
    assert_eq!(waived_v2.task.status, TaskStatus::Failed);

    let dsp3 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp3.attempt, 3);
    assert_eq!(
        store
            .gate_get(&gate_v1.id)
            .unwrap()
            .superseded_by_dispatch_id
            .as_deref(),
        Some(dsp2.id.as_str())
    );
    assert_eq!(
        store
            .gate_get(&gate_v2.id)
            .unwrap()
            .superseded_by_dispatch_id,
        None
    );

    let (settled3, done_task) = store
        .dispatch_settle(&dsp3.id, DispatchStatus::Succeeded, Some("done 3".into()), vec![], None)
        .unwrap();
    assert_eq!(settled3.status, DispatchStatus::Succeeded);
    assert_eq!(done_task.status, TaskStatus::Completed);

    // Pending gates are automatically cancelled when a task is manually cancelled.
    let task2 = store
        .task_create(CreateTaskInput {
            run_id,
            title: "Task 2".into(),
            spec: "Cancel me".into(),
            deps: vec![],
        })
        .unwrap();
    let cancel_gate = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task2.id.clone(),
            stage: GateStage::PreDispatch,
            question: "Should run?".into(),
            options: vec![],
        })
        .unwrap();
    store
        .task_update(UpdateTaskInput {
            task_id: task2.id,
            status: TaskStatus::Cancelled,
            note: Some("Dropped".into()),
        })
        .unwrap();
    let after_cancel = store.gate_get(&cancel_gate.id).unwrap();
    assert_eq!(after_cancel.status, GateStatus::Cancelled);
    assert_eq!(after_cancel.resolution.as_deref(), Some("task cancelled"));
}

#[test]
fn gate_wait_blocking_wakes_on_resolve_and_run_close_and_bounds_waiters() {
    let hub = Arc::new(OrchHub::with_max_waiters(Store::open_in_memory().unwrap(), 2));
    let (run_id, gate_id, close_gate_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Waiter run".into(),
                coordinator_pane_id: Some(1),
            })?;
            let task = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Task W".into(),
                spec: "Spec".into(),
                deps: vec![],
            })?;
            let gate = store.gate_create(CreateGateInput {
                run_id: None,
                task_id: task.id.clone(),
                stage: GateStage::PreDispatch,
                question: "Approve?".into(),
                options: vec!["yes".into()],
            })?;
            let close_gate = store.gate_create(CreateGateInput {
                run_id: None,
                task_id: task.id,
                stage: GateStage::PostCompletion,
                question: "Final?".into(),
                options: vec![],
            })?;
            Ok((run.id, gate.id, close_gate.id))
        })
        .unwrap();

    // Non-blocking and zero-timeout checks return without blocking.
    let no_wait = hub.gate_wait_blocking(&gate_id, false, 5_000).unwrap();
    assert_eq!(no_wait.gate.status, GateStatus::Pending);
    assert!(!no_wait.timed_out);

    let zero_timeout = hub.gate_wait_blocking(&gate_id, true, 0).unwrap();
    assert_eq!(zero_timeout.gate.status, GateStatus::Pending);
    assert!(zero_timeout.timed_out);

    // Concurrent wait wakes promptly when resolved.
    let hub_w = Arc::clone(&hub);
    let gid_w = gate_id.clone();
    let waiter = thread::spawn(move || {
        let start = Instant::now();
        let res = hub_w.gate_wait_blocking(&gid_w, true, 5_000).unwrap();
        (res, start.elapsed())
    });

    thread::sleep(Duration::from_millis(40));
    hub.write(|store| {
        store.gate_resolve(ResolveGateInput {
            gate_id: gate_id.clone(),
            status: GateStatus::Approved,
            resolution: "yes".into(),
            resolved_by_pane_id: Some(1),
        })
    })
    .unwrap();

    let (waited, elapsed) = waiter.join().unwrap();
    assert!(!waited.timed_out);
    assert_eq!(waited.gate.status, GateStatus::Approved);
    assert!(elapsed < Duration::from_secs(2));

    // Resolved gate stays readable even after run closes, whereas pending gate aborts with RunClosed.
    let hub_c = Arc::clone(&hub);
    let cg_w = close_gate_id.clone();
    let close_waiter = thread::spawn(move || hub_c.gate_wait_blocking(&cg_w, true, 5_000));
    thread::sleep(Duration::from_millis(40));
    hub.write(|store| store.run_close(&run_id)).unwrap();
    let close_err = close_waiter.join().unwrap().unwrap_err();
    assert_eq!(close_err.code(), "run_closed");

    let resolved_after_close = hub.gate_wait_blocking(&gate_id, true, 5_000).unwrap();
    assert_eq!(resolved_after_close.gate.status, GateStatus::Approved);

    // Max waiters enforcement.
    let hub2 = Arc::new(OrchHub::with_max_waiters(Store::open_in_memory().unwrap(), 1));
    let pending_id = hub2
        .write(|store| {
            let r = store.run_create(CreateRunInput {
                objective: "Cap".into(),
                coordinator_pane_id: None,
            })?;
            let t = store.task_create(CreateTaskInput {
                run_id: r.id,
                title: "T".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let g = store.gate_create(CreateGateInput {
                run_id: None,
                task_id: t.id,
                stage: GateStage::PreDispatch,
                question: "Hold?".into(),
                options: vec![],
            })?;
            Ok(g.id)
        })
        .unwrap();

    let h_hold = Arc::clone(&hub2);
    let p_hold = pending_id.clone();
    let holder = thread::spawn(move || h_hold.gate_wait_blocking(&p_hold, true, 400));
    let wait_start = Instant::now();
    while hub2.notifier().active_waiters() < 1 && wait_start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(hub2.notifier().active_waiters(), 1);
    let cap_err = hub2.gate_wait_blocking(&pending_id, true, 400).unwrap_err();
    assert_eq!(cap_err.code(), "too_many_waiters");
    let named_hold = pending_id.clone();
    assert_eq!(
        hub2.gate_wait_blocking(&named_hold, false, 5_000)
            .unwrap()
            .gate
            .status,
        GateStatus::Pending
    );
    assert!(
        hub2.gate_wait_blocking(&named_hold, true, 0)
            .unwrap()
            .timed_out
    );
    let timed_out_res = holder.join().unwrap().unwrap();
    assert!(timed_out_res.timed_out);
    assert_eq!(hub2.notifier().active_waiters(), 0);
}

#[test]
fn gate_validation_utf8_trimming_cross_run_and_pane_bounds() {
    let (mut store, run_id, task_id) = open_with_run_and_task();
    let other_run = store
        .run_create(CreateRunInput {
            objective: "Other run".into(),
            coordinator_pane_id: None,
        })
        .unwrap();

    // Padded exact boundary succeeds after trim; multi-byte UTF-8 overflow fails.
    let padded_exact = format!("  {}  ", "q".repeat(MAX_GATE_QUESTION_BYTES));
    let g_exact = store
        .gate_create(CreateGateInput {
            run_id: Some(format!(" {run_id} ")),
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: padded_exact,
            options: (0..MAX_GATE_OPTIONS)
                .map(|i| {
                    if i == 0 {
                        format!("  {}  ", "o".repeat(MAX_GATE_OPTION_BYTES))
                    } else {
                        format!("opt_{i}")
                    }
                })
                .collect(),
        })
        .unwrap();
    assert_eq!(g_exact.question.len(), MAX_GATE_QUESTION_BYTES);
    assert_eq!(g_exact.options[0].len(), MAX_GATE_OPTION_BYTES);

    let utf8_over = "\u{00e9}".repeat(MAX_GATE_QUESTION_BYTES / 2 + 1);
    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: utf8_over,
                options: vec![],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );
    assert_eq!(
        store
            .gate_create(CreateGateInput {
                run_id: None,
                task_id: task_id.clone(),
                stage: GateStage::PreDispatch,
                question: "Bad opt?".into(),
                options: vec!["ok\0bad".into()],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    // Cross-run and missing ID errors across gate_get / gate_list / gate_create.
    assert_eq!(store.gate_get("   ").unwrap_err().code(), "invalid_params");
    assert_eq!(
        store.gate_get("gate_missing").unwrap_err().code(),
        "gate_not_found"
    );
    assert_eq!(
        store
            .gate_list(ListGatesInput {
                run_id: "run_missing".into(),
                task_id: None,
                status: None,
            })
            .unwrap_err()
            .code(),
        "run_not_found"
    );
    assert_eq!(
        store
            .gate_list(ListGatesInput {
                run_id: other_run.id,
                task_id: Some(task_id.clone()),
                status: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    // u32::MAX pane id round-trip + options_json NULL check + simultaneous Rejected + Pending precedence.
    let g_empty_opts = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: "Proceed?".into(),
            options: vec![],
        })
        .unwrap();
    let opt_json_is_null: bool = store
        .conn()
        .query_row(
            "SELECT options_json IS NULL FROM gates WHERE id = ?1",
            [&g_empty_opts.id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(opt_json_is_null);

    let res = store
        .gate_resolve(ResolveGateInput {
            gate_id: g_empty_opts.id.clone(),
            status: GateStatus::Approved,
            resolution: "yes".into(),
            resolved_by_pane_id: Some(u32::MAX),
        })
        .unwrap();
    assert_eq!(res.gate.resolved_by_pane_id, Some(u32::MAX));

    // Reject g_exact while another pending gate stays pending -> GateRejected takes precedence.
    let g_still_pending = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: "Another?".into(),
            options: vec![],
        })
        .unwrap();
    // Case mismatch fails; free-form Reject succeeds on non-empty options.
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g_exact.id.clone(),
                status: GateStatus::Approved,
                resolution: "OPT_1".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );
    store
        .gate_resolve(ResolveGateInput {
            gate_id: g_exact.id.clone(),
            status: GateStatus::Rejected,
            resolution: "Out of budget".into(),
            resolved_by_pane_id: Some(0),
        })
        .unwrap();
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task_id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "gate_rejected"
    );

    // Cancel task preserves Approved g_empty_opts and Rejected g_exact while cancelling g_still_pending.
    store
        .task_update(UpdateTaskInput {
            task_id: task_id.clone(),
            status: TaskStatus::Cancelled,
            note: Some("stop".into()),
        })
        .unwrap();
    assert_eq!(
        store.gate_get(&g_empty_opts.id).unwrap().status,
        GateStatus::Approved
    );
    assert_eq!(
        store.gate_get(&g_exact.id).unwrap().status,
        GateStatus::Rejected
    );
    assert_eq!(
        store.gate_get(&g_still_pending.id).unwrap().status,
        GateStatus::Cancelled
    );

    // Corrupt SQL resolved_by_pane_id out-of-range returns Db error.
    store
        .conn()
        .execute(
            "UPDATE gates SET resolved_by_pane_id = -1 WHERE id = ?1",
            [&g_empty_opts.id],
        )
        .unwrap();
    assert_eq!(
        store.gate_get(&g_empty_opts.id).unwrap_err().code(),
        "db_error"
    );
    store
        .conn()
        .execute(
            "UPDATE gates SET resolved_by_pane_id = NULL WHERE id = ?1",
            [&g_empty_opts.id],
        )
        .unwrap();

    // Waiving an un-superseded gate on a Cancelled task while run is still Open fails with invalid_transition.
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g_exact.id.clone(),
                status: GateStatus::Cancelled,
                resolution: "waive on cancelled task".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    let expected_list_ids = vec![
        g_exact.id.clone(),
        g_empty_opts.id.clone(),
        g_still_pending.id.clone(),
    ];

    // Closing run takes precedence over InvalidTransition/AlreadySettled and gate_list keeps deterministic order.
    let g_settled = store.gate_get(&g_still_pending.id).unwrap();
    assert_eq!(g_settled.status, GateStatus::Cancelled);
    store.run_close(&run_id).unwrap();
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g_exact.id,
                status: GateStatus::Cancelled,
                resolution: "late".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "run_closed"
    );
    let listed_ids: Vec<String> = store
        .gate_list(ListGatesInput {
            run_id,
            task_id: Some(task_id),
            status: None,
        })
        .unwrap()
        .into_iter()
        .map(|g| g.id)
        .collect();
    assert_eq!(listed_ids, expected_list_ids);
}

#[test]
fn rejected_pre_dispatch_gate_blocks_until_explicitly_waived_then_retries() {
    let (mut store, _run_id, task_id) = open_with_run_and_task();
    let gate = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: "Approve deploy?".into(),
            options: vec!["yes".into()],
        })
        .unwrap();

    let rejected = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate.id.clone(),
            status: GateStatus::Rejected,
            resolution: "Wait for patch".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(rejected.task.status, TaskStatus::Failed);

    // Cannot promote directly to Approved once Rejected; only Cancelled waiver is allowed.
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: gate.id.clone(),
                status: GateStatus::Approved,
                resolution: "yes".into(),
                resolved_by_pane_id: Some(10),
            })
            .unwrap_err()
            .code(),
        "already_settled"
    );

    // Rejecting a second pre_dispatch gate on an already-Failed task does not change updated_at_ms.
    let updated_before = rejected.task.updated_at_ms;
    let gate2 = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: "Second check?".into(),
            options: vec![],
        })
        .unwrap();
    let rej2 = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate2.id.clone(),
            status: GateStatus::Rejected,
            resolution: "Still hold".into(),
            resolved_by_pane_id: None,
        })
        .unwrap();
    assert_eq!(rej2.task.updated_at_ms, updated_before);

    // Waive both rejected pre_dispatch gates -> task unblocks and dispatches cleanly!
    store
        .gate_resolve(ResolveGateInput {
            gate_id: gate.id,
            status: GateStatus::Cancelled,
            resolution: "Patch landed".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    let waived2 = store
        .gate_resolve(ResolveGateInput {
            gate_id: gate2.id,
            status: GateStatus::Cancelled,
            resolution: "Patch landed".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(waived2.gate.status, GateStatus::Cancelled);

    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id,
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp.attempt, 1);
}

#[test]
fn post_completion_gate_refuses_premature_resolve_and_redispatch_during_hold() {
    let (mut store, run_id, task_id) = open_with_run_and_task();
    let downstream = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Downstream".into(),
            spec: "Wait for upstream".into(),
            deps: vec![task_id.clone()],
        })
        .unwrap();
    let g_pre = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PreDispatch,
            question: "Pre?".into(),
            options: vec![],
        })
        .unwrap();
    store
        .gate_resolve(ResolveGateInput {
            gate_id: g_pre.id,
            status: GateStatus::Approved,
            resolution: "ok".into(),
            resolved_by_pane_id: None,
        })
        .unwrap();

    let g1 = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Review PR?".into(),
            options: vec!["ok".into()],
        })
        .unwrap();
    let g_waivable = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Optional?".into(),
            options: vec![],
        })
        .unwrap();

    // Pending task refuses Approved/Rejected post_completion resolution, while Cancelled waiver works.
    let g_cancel_pre = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Cancel before dispatch?".into(),
            options: vec![],
        })
        .unwrap();
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g_cancel_pre.id,
                status: GateStatus::Cancelled,
                resolution: "waived before dispatch".into(),
                resolved_by_pane_id: None,
            })
            .unwrap()
            .gate
            .status,
        GateStatus::Cancelled
    );
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g1.id.clone(),
                status: GateStatus::Approved,
                resolution: "ok".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g1.id.clone(),
                status: GateStatus::Rejected,
                resolution: "no".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    store.register_worker_for_test(&run_id, &dsp1.id, 44);

    // Active dispatch refuses Approved/Rejected post_completion resolution (dispatch_active), while Cancelled works.
    let g_cancel_active = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Cancel while active?".into(),
            options: vec![],
        })
        .unwrap();
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g_cancel_active.id,
                status: GateStatus::Cancelled,
                resolution: "waived during active".into(),
                resolved_by_pane_id: None,
            })
            .unwrap()
            .gate
            .status,
        GateStatus::Cancelled
    );
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g1.id.clone(),
                status: GateStatus::Approved,
                resolution: "ok".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "dispatch_active"
    );

    let done = store
        .worker_done(WorkerDoneInput {
            task_id: task_id.clone(),
            dispatch_id: dsp1.id.clone(),
            caller_pane_id: Some(44),
            outcome: DispatchStatus::Succeeded,
            summary: "Ready for review".into(),
            files_modified: vec![],
            report_path: None,
        })
        .unwrap();
    assert_eq!(done.task.status, TaskStatus::InProgress);
    assert_eq!(
        done.message.metadata.unwrap()["pendingPostGateIds"],
        serde_json::json!([g1.id, g_waivable.id])
    );

    // Duplicate dispatch during post-completion hold is refused with gate_pending.
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task_id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "gate_pending"
    );

    // Approve g1, then waive g_waivable with Cancelled -> task transitions to Completed and unblocks downstream.
    store
        .gate_resolve(ResolveGateInput {
            gate_id: g1.id,
            status: GateStatus::Approved,
            resolution: "ok".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    let final_res = store
        .gate_resolve(ResolveGateInput {
            gate_id: g_waivable.id,
            status: GateStatus::Cancelled,
            resolution: "Waived".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(final_res.task.status, TaskStatus::Completed);
    assert!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: downstream.id,
                parent_dispatch_id: None,
                ..Default::default()
            })
            .is_ok()
    );

    // worker_done omits pendingPostGateIds when Failed even if a post_completion gate is Pending,
    // and when Succeeded with 0 active pending post_completion gates.
    let task_fail = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Failing task".into(),
            spec: "Fail".into(),
            deps: vec![],
        })
        .unwrap();
    store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_fail.id.clone(),
            stage: GateStage::PostCompletion,
            question: "Review?".into(),
            options: vec![],
        })
        .unwrap();
    let dsp_f = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_fail.id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    store.register_worker_for_test(&run_id, &dsp_f.id, 45);
    let done_f = store
        .worker_done(WorkerDoneInput {
            task_id: task_fail.id,
            dispatch_id: dsp_f.id,
            caller_pane_id: Some(45),
            outcome: DispatchStatus::Failed,
            summary: "Failed build".into(),
            files_modified: vec![],
            report_path: None,
        })
        .unwrap();
    assert!(
        !done_f
            .message
            .metadata
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("pendingPostGateIds")
    );
}

#[test]
fn retry_supersedes_both_approved_and_rejected_post_gates_and_manual_in_progress_never_auto_completes()
{
    let (mut store, _run_id, task_id) = open_with_run_and_task();
    let g_approved = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Gate 1".into(),
            options: vec![],
        })
        .unwrap();
    let g_rejected = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Gate 2".into(),
            options: vec![],
        })
        .unwrap();
    let g_pending = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Gate 3".into(),
            options: vec![],
        })
        .unwrap();

    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    store
        .dispatch_settle(&dsp1.id, DispatchStatus::Succeeded, Some("ok 1".into()), vec![], None)
        .unwrap();

    store
        .gate_resolve(ResolveGateInput {
            gate_id: g_approved.id.clone(),
            status: GateStatus::Approved,
            resolution: "ok v1".into(),
            resolved_by_pane_id: None,
        })
        .unwrap();
    store
        .gate_resolve(ResolveGateInput {
            gate_id: g_rejected.id.clone(),
            status: GateStatus::Rejected,
            resolution: "fix tests".into(),
            resolved_by_pane_id: None,
        })
        .unwrap();

    // Manual Failed -> InProgress is blocked by g_rejected, and manual Completed is blocked by GateRejected.
    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: task_id.clone(),
                status: TaskStatus::InProgress,
                note: None,
            })
            .unwrap_err()
            .code(),
        "gate_rejected"
    );

    // Retry dispatch supersedes BOTH g_approved and g_rejected, keeping g_pending active!
    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        store.gate_get(&g_approved.id).unwrap().superseded_by_dispatch_id.as_deref(),
        Some(dsp2.id.as_str())
    );
    assert_eq!(
        store.gate_get(&g_rejected.id).unwrap().superseded_by_dispatch_id.as_deref(),
        Some(dsp2.id.as_str())
    );
    assert_eq!(
        store.gate_get(&g_pending.id).unwrap().superseded_by_dispatch_id,
        None
    );

    // Waiving a superseded gate is refused.
    assert_eq!(
        store
            .gate_resolve(ResolveGateInput {
                gate_id: g_rejected.id,
                status: GateStatus::Cancelled,
                resolution: "late".into(),
                resolved_by_pane_id: None,
            })
            .unwrap_err()
            .code(),
        "already_settled"
    );

    let (_, task_held) = store
        .dispatch_settle(&dsp2.id, DispatchStatus::Succeeded, Some("ok 2".into()), vec![], None)
        .unwrap();
    assert_eq!(task_held.status, TaskStatus::InProgress);

    // Manual Failed -> InProgress rework breaks hold so resolving g_pending must NOT auto-complete.
    store
        .task_update(UpdateTaskInput {
            task_id: task_id.clone(),
            status: TaskStatus::Failed,
            note: Some("rework manually".into()),
        })
        .unwrap();
    store
        .task_update(UpdateTaskInput {
            task_id: task_id.clone(),
            status: TaskStatus::InProgress,
            note: None,
        })
        .unwrap();
    let approved_manual = store
        .gate_resolve(ResolveGateInput {
            gate_id: g_pending.id,
            status: GateStatus::Approved,
            resolution: "gate ok".into(),
            resolved_by_pane_id: None,
        })
        .unwrap();
    assert_eq!(approved_manual.task.status, TaskStatus::InProgress);

    let completed = store
        .task_update(UpdateTaskInput {
            task_id,
            status: TaskStatus::Completed,
            note: None,
        })
        .unwrap();
    assert_eq!(completed.status, TaskStatus::Completed);
}

#[test]
fn gate_wait_blocking_multi_waiter_shared_cap_and_task_cancel_wakeup() {
    let hub = Arc::new(OrchHub::with_max_waiters(Store::open_in_memory().unwrap(), 0));
    let (run_id, _g_cancel, g_hold) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Multi waiter".into(),
                coordinator_pane_id: None,
            })?;
            let t1 = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "T1".into(),
                spec: "S1".into(),
                deps: vec![],
            })?;
            let t2 = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "T2".into(),
                spec: "S2".into(),
                deps: vec![],
            })?;
            let g1 = store.gate_create(CreateGateInput {
                run_id: None,
                task_id: t1.id,
                stage: GateStage::PreDispatch,
                question: "Cancel?".into(),
                options: vec![],
            })?;
            let g2 = store.gate_create(CreateGateInput {
                run_id: None,
                task_id: t2.id,
                stage: GateStage::PreDispatch,
                question: "Hold?".into(),
                options: vec![],
            })?;
            Ok((run.id, g1.id, g2.id))
        })
        .unwrap();

    // max_waiters = 0 clamped to 1; occupying slot with check_blocking blocks gate_wait_blocking.
    let hub_c = Arc::clone(&hub);
    let r_c = run_id.clone();
    let check_holder = thread::spawn(move || {
        hub_c.check_blocking(
            CheckMailboxInput {
                run_id: r_c,
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            2_000,
        )
    });
    let wait_start = Instant::now();
    while hub.notifier().active_waiters() < 1 && wait_start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        hub.gate_wait_blocking(&g_hold, true, u64::MAX)
            .unwrap_err()
            .code(),
        "too_many_waiters"
    );
    // Fast paths never require a waiter slot even when saturated.
    assert!(
        !hub.gate_wait_blocking(&g_hold, false, 1_000)
            .unwrap()
            .timed_out
    );
    assert!(hub.gate_wait_blocking(&g_hold, true, 0).unwrap().timed_out);

    // Send a message to free check_holder, wait for active_waiters == 0.
    hub.write(|store| {
        store.message_send(SendMessageInput {
            run_id: run_id.clone(),
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Note,
            body: "wake".into(),
            reply_to_message_id: None,
            metadata: None,
        })
    })
    .unwrap();
    assert!(!check_holder.join().unwrap().unwrap().messages.is_empty());
    assert_eq!(hub.notifier().active_waiters(), 0);

    // Two waiters on g_cancel with unrelated notify() before task_update(Cancelled).
    let hub2 = Arc::new(OrchHub::open_in_memory().unwrap());
    let (r2, t_cancel_id, gc_id) = hub2
        .write(|store| {
            let r = store.run_create(CreateRunInput {
                objective: "Broadcast".into(),
                coordinator_pane_id: None,
            })?;
            let t = store.task_create(CreateTaskInput {
                run_id: r.id.clone(),
                title: "TC".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let g = store.gate_create(CreateGateInput {
                run_id: None,
                task_id: t.id.clone(),
                stage: GateStage::PreDispatch,
                question: "Wait cancel?".into(),
                options: vec![],
            })?;
            Ok((r.id, t.id, g.id))
        })
        .unwrap();

    let h_w1 = Arc::clone(&hub2);
    let gc1 = gc_id.clone();
    let w1 = thread::spawn(move || h_w1.gate_wait_blocking(&gc1, true, u64::MAX).unwrap());
    let h_w2 = Arc::clone(&hub2);
    let gc2 = gc_id.clone();
    let w2 = thread::spawn(move || h_w2.gate_wait_blocking(&gc2, true, u64::MAX).unwrap());

    let start_wait = Instant::now();
    while hub2.notifier().active_waiters() < 2 && start_wait.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(10));
    }
    hub2.write(|store| {
        store.message_send(SendMessageInput {
            run_id: r2,
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Note,
            body: "spurious wakeup".into(),
            reply_to_message_id: None,
            metadata: None,
        })
    })
    .unwrap();
    thread::sleep(Duration::from_millis(30));
    assert_eq!(hub2.notifier().active_waiters(), 2);

    hub2.write(|store| {
        store.task_update(UpdateTaskInput {
            task_id: t_cancel_id,
            status: TaskStatus::Cancelled,
            note: Some("cancelled".into()),
        })
    })
    .unwrap();
    let r_w1 = w1.join().unwrap();
    let r_w2 = w2.join().unwrap();
    assert!(!r_w1.timed_out);
    assert!(!r_w2.timed_out);
    assert_eq!(r_w1.gate.status, GateStatus::Cancelled);
    assert_eq!(r_w2.gate.resolution.as_deref(), Some("task cancelled"));
    assert_eq!(hub2.notifier().active_waiters(), 0);
}

trait TestStoreExt {
    fn register_worker_for_test(&mut self, run_id: &str, dispatch_id: &str, pane_id: u32);
}

impl TestStoreExt for Store {
    fn register_worker_for_test(&mut self, run_id: &str, dispatch_id: &str, pane_id: u32) {
        self.worker_register(RegisterWorkerInput {
            run_id: run_id.into(),
            dispatch_id: dispatch_id.into(),
            parent_pane_id: None,
            pane_id,
            tab_id: 1,
            space_id: "sp_test".into(),
            worktree_path: "/tmp/wt".into(),
            worktree_name: Some("wt".into()),
            project_id: None,
            agent: "codex".into(),
        })
        .unwrap();
    }
}
