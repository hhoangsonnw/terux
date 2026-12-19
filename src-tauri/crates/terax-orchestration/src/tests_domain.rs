use crate::Store;
use crate::error::OrchError;
use crate::model::{
    CreateDispatchInput, CreateRunInput, CreateTaskInput, DispatchStatus, MAX_OBJECTIVE_BYTES,
    MAX_SPEC_BYTES, MAX_TITLE_BYTES, MAX_WORKER_DEPTH, RunStatus, TaskStatus, UpdateTaskInput,
};

#[test]
fn run_lifecycle_validation_and_closed_run_rejection() {
    let mut store = Store::open_in_memory().unwrap();

    let empty = store.run_create(CreateRunInput {
        objective: "   \n ".into(),
        coordinator_pane_id: Some(1),
    });
    assert_eq!(empty.unwrap_err().code(), "invalid_params");

    let nul = store.run_create(CreateRunInput {
        objective: "bad\0text".into(),
        coordinator_pane_id: Some(1),
    });
    assert_eq!(nul.unwrap_err().code(), "invalid_params");

    let too_long = store.run_create(CreateRunInput {
        objective: "x".repeat(MAX_OBJECTIVE_BYTES + 1),
        coordinator_pane_id: Some(1),
    });
    assert_eq!(too_long.unwrap_err().code(), "invalid_params");

    let run1 = store
        .run_create(CreateRunInput {
            objective: "  Ship feature A  ".into(),
            coordinator_pane_id: Some(12),
        })
        .unwrap();
    assert_eq!(run1.objective, "Ship feature A");
    assert_eq!(run1.coordinator_pane_id, Some(12));
    assert_eq!(run1.status, RunStatus::Open);

    let run2 = store
        .run_create(CreateRunInput {
            objective: "Ship feature B".into(),
            coordinator_pane_id: Some(12),
        })
        .unwrap();

    let found = store.run_for_coordinator_pane(12).unwrap().unwrap();
    assert_eq!(found.id, run2.id);

    let open_runs = store.run_list(Some(RunStatus::Open)).unwrap();
    assert_eq!(open_runs.len(), 2);

    let closed = store.run_close(&run2.id).unwrap();
    assert_eq!(closed.status, RunStatus::Closed);
    assert!(closed.closed_at_ms.is_some());

    let found_after_close = store.run_for_coordinator_pane(12).unwrap().unwrap();
    assert_eq!(found_after_close.id, run1.id);

    assert_eq!(
        store.run_close(&run2.id).unwrap_err().code(),
        "invalid_transition"
    );

    let err = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "Late task".into(),
            spec: "Should be refused".into(),
            deps: vec![],
        })
        .unwrap_err();
    assert_eq!(err.code(), "run_closed");
}

#[test]
fn task_create_validation_dedup_and_same_run_deps() {
    let mut store = Store::open_in_memory().unwrap();
    let run_a = store
        .run_create(CreateRunInput {
            objective: "Run A".into(),
            coordinator_pane_id: None,
        })
        .unwrap();
    let run_b = store
        .run_create(CreateRunInput {
            objective: "Run B".into(),
            coordinator_pane_id: None,
        })
        .unwrap();

    assert_eq!(
        store
            .task_create(CreateTaskInput {
                run_id: run_a.id.clone(),
                title: "x".repeat(MAX_TITLE_BYTES + 1),
                spec: "ok".into(),
                deps: vec![],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );
    assert_eq!(
        store
            .task_create(CreateTaskInput {
                run_id: run_a.id.clone(),
                title: "ok".into(),
                spec: "x".repeat(MAX_SPEC_BYTES + 1),
                deps: vec![],
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    let dep1 = store
        .task_create(CreateTaskInput {
            run_id: run_a.id.clone(),
            title: "Dep 1".into(),
            spec: "Spec 1".into(),
            deps: vec![],
        })
        .unwrap();
    let dep2 = store
        .task_create(CreateTaskInput {
            run_id: run_a.id.clone(),
            title: "Dep 2".into(),
            spec: "Spec 2".into(),
            deps: vec![],
        })
        .unwrap();
    let foreign_task = store
        .task_create(CreateTaskInput {
            run_id: run_b.id.clone(),
            title: "Other run task".into(),
            spec: "Spec B".into(),
            deps: vec![],
        })
        .unwrap();

    let cross_run_err = store
        .task_create(CreateTaskInput {
            run_id: run_a.id.clone(),
            title: "Cross run".into(),
            spec: "Should fail".into(),
            deps: vec![foreign_task.id],
        })
        .unwrap_err();
    assert_eq!(cross_run_err.code(), "dependency_not_found");

    let missing_dep_err = store
        .task_create(CreateTaskInput {
            run_id: run_a.id.clone(),
            title: "Missing dep".into(),
            spec: "Should fail".into(),
            deps: vec!["task_doesnotexist".into()],
        })
        .unwrap_err();
    assert_eq!(missing_dep_err.code(), "dependency_not_found");

    let mut expected_deps = vec![dep1.id.clone(), dep2.id.clone()];
    expected_deps.sort();
    let child = store
        .task_create(CreateTaskInput {
            run_id: run_a.id.clone(),
            title: "Child task".into(),
            spec: "Depends on 1 and 2".into(),
            deps: vec![
                dep2.id.clone(),
                format!(" {} ", dep1.id),
                dep2.id.clone(),
            ],
        })
        .unwrap();
    assert_eq!(child.deps, expected_deps);
    assert_eq!(store.task_get(&child.id).unwrap().deps, expected_deps);
    assert_eq!(store.task_list(&run_a.id, None).unwrap().len(), 3);
}

#[test]
fn task_update_enforces_transition_matrix_and_active_dispatch_lock() {
    let mut store = Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "Transitions".into(),
            coordinator_pane_id: Some(3),
        })
        .unwrap();
    let task = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "T".into(),
            spec: "S".into(),
            deps: vec![],
        })
        .unwrap();

    // Pending cannot jump directly to Completed or Failed
    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: task.id.clone(),
                status: TaskStatus::Completed,
                note: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    let in_prog = store
        .task_update(UpdateTaskInput {
            task_id: task.id.clone(),
            status: TaskStatus::InProgress,
            note: Some("picked up".into()),
        })
        .unwrap();
    assert_eq!(in_prog.status, TaskStatus::InProgress);
    assert_eq!(in_prog.note.as_deref(), Some("picked up"));

    // Active dispatch locks manual task updates
    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: task.id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: task.id.clone(),
                status: TaskStatus::Cancelled,
                note: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    store
        .dispatch_settle(&dsp.id, DispatchStatus::Failed, Some("oops".into()), vec![], None)
        .unwrap();

    // Failed -> InProgress -> Completed; then Completed is terminal
    let retried = store
        .task_update(UpdateTaskInput {
            task_id: task.id.clone(),
            status: TaskStatus::InProgress,
            note: None,
        })
        .unwrap();
    assert_eq!(retried.note.as_deref(), Some("picked up"));

    let done = store
        .task_update(UpdateTaskInput {
            task_id: task.id.clone(),
            status: TaskStatus::Completed,
            note: Some("finished manually".into()),
        })
        .unwrap();
    assert_eq!(done.status, TaskStatus::Completed);
    assert_eq!(done.note.as_deref(), Some("finished manually"));

    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: task.id,
                status: TaskStatus::Failed,
                note: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );
}

#[test]
fn dispatch_enforces_dependencies_single_active_and_retry_after_failure() {
    let mut store = Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "DAG".into(),
            coordinator_pane_id: Some(7),
        })
        .unwrap();
    let upstream = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Upstream".into(),
            spec: "First".into(),
            deps: vec![],
        })
        .unwrap();
    let downstream = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Downstream".into(),
            spec: "Second".into(),
            deps: vec![upstream.id.clone()],
        })
        .unwrap();

    // Downstream is blocked while upstream is pending or in_progress
    let blocked = store
        .dispatch_create(CreateDispatchInput {
            task_id: downstream.id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(blocked.code(), "dependencies_pending");

    let d_up = store
        .dispatch_create(CreateDispatchInput {
            task_id: upstream.id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(d_up.attempt, 1);

    // Second active dispatch on same task refused
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: upstream.id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "dispatch_active"
    );

    // Upstream fails -> retry attempt 2 -> succeeds
    let (settled_fail, failed_task) = store
        .dispatch_settle(
            &d_up.id,
            DispatchStatus::Failed,
            Some("flake".into()),
            vec![],
            None,
        )
        .unwrap();
    assert_eq!(settled_fail.status, DispatchStatus::Failed);
    assert_eq!(failed_task.status, TaskStatus::Failed);

    let d_up_retry = store
        .dispatch_create(CreateDispatchInput {
            task_id: upstream.id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(d_up_retry.attempt, 2);
    assert_eq!(d_up_retry.status, DispatchStatus::Active);

    store
        .dispatch_settle(
            &d_up_retry.id,
            DispatchStatus::Succeeded,
            Some("ok".into()),
            vec![],
            None,
        )
        .unwrap();

    // Now downstream unlocks!
    let d_down = store
        .dispatch_create(CreateDispatchInput {
            task_id: downstream.id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(d_down.attempt, 1);
    assert_eq!(store.dispatch_list_for_task(&upstream.id).unwrap().len(), 2);
}

#[test]
fn dispatch_enforces_nesting_depth_and_parent_run_match() {
    let mut store = Store::open_in_memory().unwrap();
    let run1 = store
        .run_create(CreateRunInput {
            objective: "Nesting".into(),
            coordinator_pane_id: Some(1),
        })
        .unwrap();
    let run2 = store
        .run_create(CreateRunInput {
            objective: "Other".into(),
            coordinator_pane_id: Some(2),
        })
        .unwrap();

    let t1 = store
        .task_create(CreateTaskInput {
            run_id: run1.id.clone(),
            title: "L1".into(),
            spec: "1".into(),
            deps: vec![],
        })
        .unwrap();
    let t2 = store
        .task_create(CreateTaskInput {
            run_id: run1.id.clone(),
            title: "L2".into(),
            spec: "2".into(),
            deps: vec![],
        })
        .unwrap();
    let t3 = store
        .task_create(CreateTaskInput {
            run_id: run1.id.clone(),
            title: "L3".into(),
            spec: "3".into(),
            deps: vec![],
        })
        .unwrap();
    let t4 = store
        .task_create(CreateTaskInput {
            run_id: run1.id.clone(),
            title: "L4".into(),
            spec: "4".into(),
            deps: vec![],
        })
        .unwrap();
    let t_other = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "Other".into(),
            spec: "o".into(),
            deps: vec![],
        })
        .unwrap();

    let d1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: t1.id,
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(d1.depth, 1);

    let d2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: t2.id,
            parent_dispatch_id: Some(d1.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(d2.depth, 2);

    let d3 = store
        .dispatch_create(CreateDispatchInput {
            task_id: t3.id,
            parent_dispatch_id: Some(d2.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(d3.depth, MAX_WORKER_DEPTH);

    let err = store
        .dispatch_create(CreateDispatchInput {
            task_id: t4.id,
            parent_dispatch_id: Some(d3.id.clone()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err, OrchError::DepthExceeded { max: MAX_WORKER_DEPTH });
    assert_eq!(err.code(), "depth_exceeded");

    let cross_run = store
        .dispatch_create(CreateDispatchInput {
            task_id: t_other.id,
            parent_dispatch_id: Some(d1.id),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(cross_run.code(), "invalid_params");
}

#[test]
fn dispatch_settle_round_trips_files_blocks_double_settle_and_populates_run_show() {
    let mut store = Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "Settle round-trip".into(),
            coordinator_pane_id: Some(5),
        })
        .unwrap();
    let task = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Build artifact".into(),
            spec: "Write report and patch files".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: task.id.clone(),
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();

    let (settled, done_task) = store
        .dispatch_settle(
            &dsp.id,
            DispatchStatus::Succeeded,
            Some("Implemented cleanly".into()),
            vec![
                "src/a.rs".into(),
                "src/b.rs".into(),
                "src/a.rs".into(),
            ],
            Some("reports/out.md".into()),
        )
        .unwrap();

    assert_eq!(settled.status, DispatchStatus::Succeeded);
    assert_eq!(settled.summary.as_deref(), Some("Implemented cleanly"));
    assert_eq!(settled.files_modified, vec!["src/a.rs", "src/b.rs"]);
    assert_eq!(settled.report_path.as_deref(), Some("reports/out.md"));
    assert!(settled.settled_at_ms.is_some());
    assert_eq!(done_task.status, TaskStatus::Completed);

    let re_fetched = store.dispatch_get(&dsp.id).unwrap();
    assert_eq!(re_fetched, settled);

    assert_eq!(
        store
            .dispatch_settle(&dsp.id, DispatchStatus::Failed, None, vec![], None)
            .unwrap_err()
            .code(),
        "already_settled"
    );

    // Completed task cannot be re-dispatched
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task.id,
                parent_dispatch_id: None,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    let summary = store.run_show(&run.id).unwrap();
    assert_eq!(summary.run.id, run.id);
    assert_eq!(summary.tasks.len(), 1);
    assert_eq!(summary.dispatches, vec![settled]);
}

#[test]
fn task_update_enforces_dependencies_on_start_and_allows_cancel() {
    let mut store = Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "Manual DAG guard".into(),
            coordinator_pane_id: None,
        })
        .unwrap();
    let upstream = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Upstream".into(),
            spec: "First".into(),
            deps: vec![],
        })
        .unwrap();
    let downstream = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Downstream".into(),
            spec: "Second".into(),
            deps: vec![upstream.id.clone()],
        })
        .unwrap();
    let cancellable = store
        .task_create(CreateTaskInput {
            run_id: run.id,
            title: "Cancellable".into(),
            spec: "Cancel me".into(),
            deps: vec![upstream.id.clone()],
        })
        .unwrap();

    // Pending upstream blocks Pending -> InProgress.
    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: downstream.id.clone(),
                status: TaskStatus::InProgress,
                note: None,
            })
            .unwrap_err()
            .code(),
        "dependencies_pending"
    );

    // Failed upstream also blocks Pending -> InProgress.
    store
        .task_update(UpdateTaskInput {
            task_id: upstream.id.clone(),
            status: TaskStatus::InProgress,
            note: None,
        })
        .unwrap();
    store
        .task_update(UpdateTaskInput {
            task_id: upstream.id.clone(),
            status: TaskStatus::Failed,
            note: None,
        })
        .unwrap();
    assert_eq!(
        store
            .task_update(UpdateTaskInput {
                task_id: downstream.id.clone(),
                status: TaskStatus::InProgress,
                note: None,
            })
            .unwrap_err()
            .code(),
        "dependencies_pending"
    );

    // Incomplete upstream never blocks Pending -> Cancelled.
    let cancelled = store
        .task_update(UpdateTaskInput {
            task_id: cancellable.id,
            status: TaskStatus::Cancelled,
            note: Some("Dropped early".into()),
        })
        .unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);

    // Complete upstream -> downstream manual Pending -> InProgress -> Completed succeeds.
    store
        .task_update(UpdateTaskInput {
            task_id: upstream.id.clone(),
            status: TaskStatus::InProgress,
            note: None,
        })
        .unwrap();
    store
        .task_update(UpdateTaskInput {
            task_id: upstream.id,
            status: TaskStatus::Completed,
            note: None,
        })
        .unwrap();
    store
        .task_update(UpdateTaskInput {
            task_id: downstream.id.clone(),
            status: TaskStatus::InProgress,
            note: None,
        })
        .unwrap();
    let done = store
        .task_update(UpdateTaskInput {
            task_id: downstream.id,
            status: TaskStatus::Completed,
            note: None,
        })
        .unwrap();
    assert_eq!(done.status, TaskStatus::Completed);
}
