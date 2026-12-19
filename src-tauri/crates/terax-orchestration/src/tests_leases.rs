use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Instant;

use rusqlite::Connection;

use crate::SCHEMA_VERSION;
use crate::dispatches::settle_dispatch_in_tx;
use crate::hub::OrchHub;
use crate::ids::now_ms;
use crate::model::{
    AbandonWorkerInput, AskQuestionInput, CheckMailboxInput, CreateDispatchInput, CreateGateInput,
    CreateRunInput, CreateTaskInput, DEFAULT_LEASE_TTL_MS, Dispatch, DispatchStatus, GateStage,
    GateStatus, MAX_FAILURE_REASON_BYTES, MAX_HEARTBEAT_PHASE_BYTES, MAX_LEASE_TTL_MS,
    MAX_SUMMARY_BYTES, MAX_TASK_ATTEMPTS, MIN_LEASE_TTL_MS, MessageType, RecipientRole,
    RegisterWorkerInput, ReplyMessageInput, ResolveGateInput, SendMessageInput, SenderRole,
    SettleDispatchInput, TaskStatus, TerminalState, Worker, WorkerDoneInput, WorkerHeartbeatInput,
    bool_from_i64, compute_lease_expiry, positive_u64_from_i64, u64_from_i64,
};
use crate::schema::V1_SCHEMA_SQL;
use crate::Store;

fn setup_run_and_task(
    coordinator_pane_id: Option<u32>,
) -> (Store, String, String) {
    let mut store = Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "Unit 6B.1 lease test".into(),
            coordinator_pane_id,
        })
        .unwrap();
    let task = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Task 1".into(),
            spec: "Spec 1".into(),
            deps: vec![],
        })
        .unwrap();
    (store, run.id, task.id)
}

fn register_worker_for(store: &mut Store, run_id: &str, dsp_id: &str, pane_id: u32) -> Worker {
    store
        .worker_register(RegisterWorkerInput {
            run_id: run_id.to_owned(),
            dispatch_id: dsp_id.to_owned(),
            parent_pane_id: Some(10),
            pane_id,
            tab_id: 2,
            space_id: format!("sp-{pane_id}"),
            worktree_path: format!("/tmp/wt-{pane_id}"),
            worktree_name: Some(format!("wt-{pane_id}")),
            project_id: None,
            agent: "codex".into(),
        })
        .unwrap()
}

#[test]
fn lease_creation_bounds_and_heartbeat_phase_renewal() {
    let (mut store, run_id, task_id) = setup_run_and_task(Some(10));

    assert_eq!(MIN_LEASE_TTL_MS, 10_000);
    assert_eq!(DEFAULT_LEASE_TTL_MS, 300_000);
    assert_eq!(MAX_LEASE_TTL_MS, 3_600_000);
    assert!((MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&DEFAULT_LEASE_TTL_MS));

    for bad_ttl in [1_u64, 9_999, MAX_LEASE_TTL_MS + 1, u64::MAX] {
        let err = store
            .dispatch_create(CreateDispatchInput {
                task_id: task_id.clone(),
                lease_ttl_ms: Some(bad_ttl),
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(err.code(), "invalid_params");
    }

    // None and Some(0) disable lease expiry while allowing informational heartbeats + phase updates.
    let t_none = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task none ttl".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let none_leased = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: t_none.id,
                lease_ttl_ms: None,
                ..Default::default()
            },
            900,
        )
        .unwrap();
    assert_eq!(none_leased.lease_ttl_ms, None);
    assert_eq!(none_leased.last_heartbeat_at_ms, None);
    assert_eq!(none_leased.lease_expires_at_ms, None);

    let t_default = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task default ttl".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let def_leased = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: t_default.id,
                lease_ttl_ms: Some(DEFAULT_LEASE_TTL_MS),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    assert_eq!(def_leased.lease_ttl_ms, Some(DEFAULT_LEASE_TTL_MS));
    assert_eq!(def_leased.last_heartbeat_at_ms, Some(1_000));
    assert_eq!(
        def_leased.lease_expires_at_ms,
        Some(1_000 + DEFAULT_LEASE_TTL_MS as i64)
    );

    let unleased = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task_id.clone(),
                lease_ttl_ms: Some(0),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    assert_eq!(unleased.lease_ttl_ms, None);
    assert_eq!(unleased.last_heartbeat_at_ms, None);
    assert_eq!(unleased.lease_expires_at_ms, None);
    assert_eq!(unleased.retry_of_dispatch_id, None);
    assert_eq!(
        store.list_active_leased_dispatches().unwrap().len(),
        1
    );
    assert_eq!(
        store.renew_dispatch_lease(&unleased.id, 2_000).unwrap_err().code(),
        "invalid_params"
    );

    // Backward timestamps on an unleased dispatch clamp monotonically against created_at_ms and prior heartbeats.
    let unleased_back_init = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: unleased.id.clone(),
                caller_pane_id: None,
                phase: None,
            },
            500,
        )
        .unwrap();
    assert_eq!(unleased_back_init.last_heartbeat_at_ms, Some(1_000));
    assert_eq!(unleased_back_init.lease_expires_at_ms, None);

    let unleased_hb = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: unleased.id.clone(),
                caller_pane_id: None,
                phase: Some("warmup".into()),
            },
            2_000,
        )
        .unwrap();
    assert_eq!(unleased_hb.last_heartbeat_at_ms, Some(2_000));
    assert_eq!(unleased_hb.lease_expires_at_ms, None);
    assert_eq!(unleased_hb.heartbeat_phase.as_deref(), Some("warmup"));

    let unleased_back = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: unleased.id.clone(),
                caller_pane_id: None,
                phase: None,
            },
            1_500,
        )
        .unwrap();
    assert_eq!(unleased_back.last_heartbeat_at_ms, Some(2_000));
    assert_eq!(unleased_back.heartbeat_phase.as_deref(), Some("warmup"));
    assert_eq!(
        store.dispatch_get(&unleased.id).unwrap().last_heartbeat_at_ms,
        Some(2_000)
    );

    store
        .dispatch_settle(&unleased.id, DispatchStatus::Failed, Some("done".into()), vec![], None)
        .unwrap();

    // Boundary MIN_LEASE_TTL_MS succeeds and sets deadline cleanly.
    let leased = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task_id.clone(),
                lease_ttl_ms: Some(MIN_LEASE_TTL_MS),
                ..Default::default()
            },
            5_000,
        )
        .unwrap();
    assert_eq!(leased.lease_ttl_ms, Some(MIN_LEASE_TTL_MS));
    assert_eq!(leased.last_heartbeat_at_ms, Some(5_000));
    assert_eq!(leased.lease_expires_at_ms, Some(5_000 + MIN_LEASE_TTL_MS as i64));

    let worker = register_worker_for(&mut store, &run_id, &leased.id, 20);
    assert!(worker.owns_terminal);
    assert!(!worker.retained);
    assert_eq!(worker.abandoned_at_ms, None);

    // Pane authorization and phase validation on heartbeat.
    for wrong_caller in [Some(99), None] {
        assert_eq!(
            store
                .worker_heartbeat_at(
                    WorkerHeartbeatInput {
                        dispatch_id: leased.id.clone(),
                        caller_pane_id: wrong_caller,
                        phase: Some("spoof".into()),
                    },
                    6_000,
                )
                .unwrap_err()
                .code(),
            "wrong_terminal"
        );
    }
    let long_phase = "x".repeat(MAX_HEARTBEAT_PHASE_BYTES + 1);
    for bad_phase in ["", "   ", "a\0b", long_phase.as_str()] {
        assert_eq!(
            store
                .worker_heartbeat_at(
                    WorkerHeartbeatInput {
                        dispatch_id: leased.id.clone(),
                        caller_pane_id: Some(20),
                        phase: Some(bad_phase.into()),
                    },
                    6_000,
                )
                .unwrap_err()
                .code(),
            "invalid_params"
        );
    }

    let max_padded_phase = format!("  {}  ", "p".repeat(MAX_HEARTBEAT_PHASE_BYTES));
    let hb_exact = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: leased.id.clone(),
                caller_pane_id: Some(20),
                phase: Some(max_padded_phase),
            },
            7_000,
        )
        .unwrap();
    assert_eq!(
        hb_exact.heartbeat_phase.as_deref().map(str::len),
        Some(MAX_HEARTBEAT_PHASE_BYTES)
    );

    let hb1 = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: leased.id.clone(),
                caller_pane_id: Some(20),
                phase: Some("  compiling  ".into()),
            },
            8_000,
        )
        .unwrap();
    assert_eq!(hb1.last_heartbeat_at_ms, Some(8_000));
    assert_eq!(hb1.lease_expires_at_ms, Some(8_000 + MIN_LEASE_TTL_MS as i64));
    assert_eq!(hb1.heartbeat_phase.as_deref(), Some("compiling"));

    // Omitting phase preserves prior phase while sliding lease deadline.
    let hb2 = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: leased.id.clone(),
                caller_pane_id: Some(20),
                phase: None,
            },
            12_000,
        )
        .unwrap();
    assert_eq!(hb2.heartbeat_phase.as_deref(), Some("compiling"));
    assert_eq!(hb2.lease_expires_at_ms, Some(12_000 + MIN_LEASE_TTL_MS as i64));

    let renewed = store.renew_dispatch_lease(&leased.id, 15_000).unwrap();
    assert_eq!(renewed.last_heartbeat_at_ms, Some(15_000));
    assert_eq!(
        renewed.lease_expires_at_ms,
        Some(15_000 + MIN_LEASE_TTL_MS as i64)
    );
    assert_eq!(renewed.heartbeat_phase.as_deref(), Some("compiling"));

    // Max TTL accepted on a separate task.
    let t2 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 2".into(),
            spec: "Spec 2".into(),
            deps: vec![],
        })
        .unwrap();
    let max_leased = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: t2.id,
                lease_ttl_ms: Some(MAX_LEASE_TTL_MS),
                ..Default::default()
            },
            10_000,
        )
        .unwrap();
    assert_eq!(
        max_leased.lease_expires_at_ms,
        Some(10_000 + MAX_LEASE_TTL_MS as i64)
    );

    // Settled and closed-run heartbeats fail explicitly.
    store
        .dispatch_settle(&leased.id, DispatchStatus::Succeeded, Some("ok".into()), vec![], None)
        .unwrap();
    assert_eq!(
        store
            .worker_heartbeat(WorkerHeartbeatInput {
                dispatch_id: leased.id.clone(),
                caller_pane_id: Some(20),
                phase: None,
            })
            .unwrap_err()
            .code(),
        "already_settled"
    );

    store.run_close(&run_id).unwrap();
    assert_eq!(
        store
            .worker_heartbeat(WorkerHeartbeatInput {
                dispatch_id: max_leased.id,
                caller_pane_id: None,
                phase: None,
            })
            .unwrap_err()
            .code(),
        "run_closed"
    );

    // Deserializing legacy JSON without v2 fields preserves backward defaults.
    let legacy_dsp: Dispatch = serde_json::from_str(
        r#"{"id":"dsp_1","runId":"r1","taskId":"t1","attempt":1,"parentDispatchId":null,"depth":1,"status":"active","summary":null,"filesModified":[],"reportPath":null,"createdAtMs":1,"settledAtMs":null}"#,
    )
    .unwrap();
    assert_eq!(legacy_dsp.lease_ttl_ms, None);
    assert_eq!(legacy_dsp.retry_of_dispatch_id, None);
    let legacy_wkr: Worker = serde_json::from_str(
        r#"{"id":"wkr_1","runId":"r1","dispatchId":"dsp_1","parentPaneId":null,"paneId":20,"tabId":2,"spaceId":"sp","worktreePath":"/tmp","worktreeName":null,"projectId":null,"agent":"codex","terminalState":"live","createdAtMs":1,"releasedAtMs":null}"#,
    )
    .unwrap();
    assert!(legacy_wkr.owns_terminal);
    assert!(!legacy_wkr.retained);
    assert_eq!(legacy_wkr.abandoned_at_ms, None);
}

#[test]
fn mailbox_operations_auto_refresh_active_leases_without_phantom_waiter_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(OrchHub::open(dir.path().join("refresh.sqlite3")).unwrap());

    let (run_id, dsp_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Auto-refresh".into(),
                coordinator_pane_id: Some(10),
            })?;
            let task = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Task".into(),
                spec: "Spec".into(),
                deps: vec![],
            })?;
            let dsp = store.dispatch_create_at(
                CreateDispatchInput {
                    task_id: task.id,
                    lease_ttl_ms: Some(30_000),
                    ..Default::default()
                },
                1_000,
            )?;
            store.worker_register(RegisterWorkerInput {
                run_id: run.id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 20,
                tab_id: 2,
                space_id: "sp-1".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            Ok((run.id, dsp.id))
        })
        .unwrap();

    // Coordinator sending to worker does NOT refresh the worker's lease.
    hub.write(|store| {
        store.message_send_at(
            SendMessageInput {
                run_id: run_id.clone(),
                sender_role: SenderRole::Coordinator,
                sender_dispatch_id: None,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp_id.clone()),
                msg_type: MessageType::Note,
                body: "hello worker".into(),
                reply_to_message_id: None,
                metadata: None,
            },
            2_000,
        )
    })
    .unwrap();
    let d0 = hub.read(|s| s.dispatch_get(&dsp_id)).unwrap();
    assert_eq!(d0.last_heartbeat_at_ms, Some(1_000));
    assert_eq!(d0.lease_expires_at_ms, Some(31_000));

    // Worker message_send refreshes lease.
    hub.write(|store| {
        store.message_send_at(
            SendMessageInput {
                run_id: run_id.clone(),
                sender_role: SenderRole::Worker,
                sender_dispatch_id: Some(dsp_id.clone()),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::Note,
                body: "progress".into(),
                reply_to_message_id: None,
                metadata: None,
            },
            5_000,
        )
    })
    .unwrap();
    let d1 = hub.read(|s| s.dispatch_get(&dsp_id)).unwrap();
    assert_eq!(d1.last_heartbeat_at_ms, Some(5_000));
    assert_eq!(d1.lease_expires_at_ms, Some(35_000));

    // Worker message_check with refresh_lease = true refreshes, while false does NOT.
    let check_res = hub
        .write(|store| {
            store.message_check_with_options(
                CheckMailboxInput {
                    run_id: run_id.clone(),
                    recipient_role: RecipientRole::Worker,
                    recipient_dispatch_id: Some(dsp_id.clone()),
                    ack_delivery_id: None,
                    types: vec![],
                },
                true,
                8_000,
            )
        })
        .unwrap();
    assert_eq!(check_res.messages.len(), 1);
    let d2 = hub.read(|s| s.dispatch_get(&dsp_id)).unwrap();
    assert_eq!(d2.last_heartbeat_at_ms, Some(8_000));
    assert_eq!(d2.lease_expires_at_ms, Some(38_000));

    hub.write(|store| {
        store.message_check_with_options(
            CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp_id.clone()),
                ack_delivery_id: check_res.delivery_id,
                types: vec![],
            },
            false,
            10_000,
        )
    })
    .unwrap();
    let d2_poll = hub.read(|s| s.dispatch_get(&dsp_id)).unwrap();
    assert_eq!(d2_poll.last_heartbeat_at_ms, Some(8_000));
    assert_eq!(d2_poll.lease_expires_at_ms, Some(38_000));

    // ask_prepare new + resume both refresh lease.
    let (q_id, is_new) = hub
        .write(|store| {
            store.ask_prepare_at(
                AskQuestionInput {
                    run_id: run_id.clone(),
                    sender_dispatch_id: dsp_id.clone(),
                    caller_pane_id: Some(20),
                    body: Some("Need decision?".into()),
                    resume_message_id: None,
                },
                12_000,
            )
        })
        .unwrap();
    assert!(is_new);
    assert_eq!(
        hub.read(|s| s.dispatch_get(&dsp_id))
            .unwrap()
            .lease_expires_at_ms,
        Some(42_000)
    );

    let (_, resumed_new) = hub
        .write(|store| {
            store.ask_prepare_at(
                AskQuestionInput {
                    run_id: run_id.clone(),
                    sender_dispatch_id: dsp_id.clone(),
                    caller_pane_id: Some(20),
                    body: None,
                    resume_message_id: Some(q_id.clone()),
                },
                16_000,
            )
        })
        .unwrap();
    assert!(!resumed_new);
    assert_eq!(
        hub.read(|s| s.dispatch_get(&dsp_id))
            .unwrap()
            .lease_expires_at_ms,
        Some(46_000)
    );

    // Coordinator message_reply and coordinator message_check do NOT refresh the worker's lease.
    hub.write(|store| {
        store.message_reply(ReplyMessageInput {
            message_id: q_id,
            body: "approved".into(),
            coordinator_pane_id: Some(10),
        })?;
        store.message_check(CheckMailboxInput {
            run_id: run_id.clone(),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            ack_delivery_id: None,
            types: vec![],
        })
    })
    .unwrap();
    let d_after_coord = hub.read(|s| s.dispatch_get(&dsp_id)).unwrap();
    assert_eq!(d_after_coord.last_heartbeat_at_ms, Some(16_000));
    assert_eq!(d_after_coord.lease_expires_at_ms, Some(46_000));

    // Drain coordinator reply from worker inbox before testing empty check_blocking wakeup.
    let reply_drain = hub
        .write(|store| {
            store.message_check_with_options(
                CheckMailboxInput {
                    run_id: run_id.clone(),
                    recipient_role: RecipientRole::Worker,
                    recipient_dispatch_id: Some(dsp_id.clone()),
                    ack_delivery_id: None,
                    types: vec![],
                },
                true,
                17_000,
            )
        })
        .unwrap();
    assert_eq!(reply_drain.messages.len(), 1);
    hub.write(|store| {
        store.message_check_with_options(
            CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp_id.clone()),
                ack_delivery_id: reply_drain.delivery_id,
                types: vec![],
            },
            true,
            18_000,
        )
    })
    .unwrap();

    // Waiting check_blocking with unrelated notifier wakeup does NOT phantom-refresh the lease.
    let hub_w = Arc::clone(&hub);
    let run_w = run_id.clone();
    let dsp_w = dsp_id.clone();
    let waiter = thread::spawn(move || {
        hub_w.check_blocking(
            CheckMailboxInput {
                run_id: run_w,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp_w),
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            120,
        )
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    while hub.notifier().active_waiters() == 0 && Instant::now() < deadline {
        thread::yield_now();
    }
    let after_initial = hub
        .read(|s| s.dispatch_get(&dsp_id))
        .unwrap()
        .last_heartbeat_at_ms
        .unwrap();
    // Ensure clock ticks past after_initial, then trigger unrelated notifier wakeup.
    thread::sleep(std::time::Duration::from_millis(5));
    hub.notifier().notify();
    let timed_out_res = waiter.join().unwrap().unwrap();
    assert!(timed_out_res.timed_out);
    assert_eq!(
        hub.read(|s| s.dispatch_get(&dsp_id))
            .unwrap()
            .last_heartbeat_at_ms,
        Some(after_initial)
    );
}

#[test]
fn retry_provenance_auto_links_validates_explicit_retry_of_and_trips_3_attempt_circuit_breaker() {
    let (mut store, run_id, task_id) = setup_run_and_task(Some(10));
    let other_task = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Other".into(),
            spec: "Other spec".into(),
            deps: vec![],
        })
        .unwrap();
    let other_dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: other_task.id,
            ..Default::default()
        })
        .unwrap();

    // First attempt cannot pass retry_of_dispatch_id (blank, NUL, >128 bytes, or cross-task).
    let long_retry = "x".repeat(129);
    for bad in ["", "   ", "dsp\0bad", long_retry.as_str(), other_dsp.id.as_str()] {
        assert_eq!(
            store
                .dispatch_create(CreateDispatchInput {
                    task_id: task_id.clone(),
                    retry_of_dispatch_id: Some(bad.into()),
                    ..Default::default()
                })
                .unwrap_err()
                .code(),
            "invalid_params"
        );
    }

    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp1.attempt, 1);
    assert_eq!(dsp1.retry_of_dispatch_id, None);
    store
        .dispatch_settle(&dsp1.id, DispatchStatus::Failed, Some("err 1".into()), vec![], None)
        .unwrap();

    // Attempt 2 omits retry_of_dispatch_id -> auto-links to dsp1.
    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp2.attempt, 2);
    assert_eq!(dsp2.retry_of_dispatch_id.as_deref(), Some(dsp1.id.as_str()));
    assert_eq!(
        store.dispatch_get(&dsp2.id).unwrap().retry_of_dispatch_id.as_deref(),
        Some(dsp1.id.as_str())
    );
    store
        .dispatch_settle(&dsp2.id, DispatchStatus::Stopped, Some("stopped 2".into()), vec![], None)
        .unwrap();

    // Attempt 3 validates explicit retry_of mismatch/not-found/cross-task/blank/NUL/>128 bytes.
    for bad in ["   ", "dsp\0x", long_retry.as_str()] {
        assert_eq!(
            store
                .dispatch_create(CreateDispatchInput {
                    task_id: task_id.clone(),
                    retry_of_dispatch_id: Some(bad.into()),
                    ..Default::default()
                })
                .unwrap_err()
                .code(),
            "invalid_params"
        );
    }
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task_id.clone(),
                retry_of_dispatch_id: Some("dsp_missing".into()),
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "dispatch_not_found"
    );
    for stale_or_cross in [other_dsp.id.as_str(), dsp1.id.as_str()] {
        assert_eq!(
            store
                .dispatch_create(CreateDispatchInput {
                    task_id: task_id.clone(),
                    retry_of_dispatch_id: Some(stale_or_cross.into()),
                    ..Default::default()
                })
                .unwrap_err()
                .code(),
            "invalid_params"
        );
    }

    let dsp3 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            retry_of_dispatch_id: Some(format!("  {}  ", dsp2.id)),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp3.attempt, 3);
    assert_eq!(dsp3.retry_of_dispatch_id.as_deref(), Some(dsp2.id.as_str()));
    assert_eq!(
        store.dispatch_get(&dsp3.id).unwrap().retry_of_dispatch_id.as_deref(),
        Some(dsp2.id.as_str())
    );
    store
        .dispatch_settle(&dsp3.id, DispatchStatus::Failed, Some("err 3".into()), vec![], None)
        .unwrap();

    // Attempt 4 trips 3-attempt circuit breaker even after manual task_update(InProgress).
    let breaker_err = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            retry_of_dispatch_id: Some(dsp3.id.clone()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(breaker_err.code(), "retry_limit_exceeded");
    assert!(breaker_err.to_string().contains(&MAX_TASK_ATTEMPTS.to_string()));

    store
        .task_update(crate::UpdateTaskInput {
            task_id: task_id.clone(),
            status: TaskStatus::InProgress,
            note: Some("manual reset attempt".into()),
        })
        .unwrap();
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id,
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "retry_limit_exceeded"
    );

    // Post-completion gate rejection leaves prev dispatch Succeeded and task Failed -> retry works cleanly.
    let gate_task = store
        .task_create(CreateTaskInput {
            run_id,
            title: "Gated".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let post_gate = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: gate_task.id.clone(),
            stage: GateStage::PostCompletion,
            question: "Accept?".into(),
            options: vec!["yes".into(), "no".into()],
        })
        .unwrap();
    let g_dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: gate_task.id.clone(),
            ..Default::default()
        })
        .unwrap();
    store
        .dispatch_settle(&g_dsp1.id, DispatchStatus::Succeeded, Some("ok".into()), vec![], None)
        .unwrap();
    store
        .gate_resolve(ResolveGateInput {
            gate_id: post_gate.id,
            status: GateStatus::Rejected,
            resolution: "no".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    let g_dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: gate_task.id,
            retry_of_dispatch_id: Some(g_dsp1.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(g_dsp2.attempt, 2);
    assert_eq!(g_dsp2.retry_of_dispatch_id.as_deref(), Some(g_dsp1.id.as_str()));
    assert_eq!(
        store.dispatch_get(&g_dsp2.id).unwrap().retry_of_dispatch_id.as_deref(),
        Some(g_dsp1.id.as_str())
    );
}

#[test]
fn worker_retain_and_abandon_enforce_consumer_fencing_across_all_worker_operations() {
    let (mut store, run_id, task_id) = setup_run_and_task(Some(10));
    let task2 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 2".into(),
            spec: "Spec 2".into(),
            deps: vec![],
        })
        .unwrap();

    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            lease_ttl_ms: Some(60_000),
            ..Default::default()
        })
        .unwrap();

    // Coordinator pane 10 cannot be registered as a worker pane.
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: dsp1.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 10,
                tab_id: 1,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "wrong_terminal"
    );

    let worker1 = register_worker_for(&mut store, &run_id, &dsp1.id, 20);

    // Occupied active pane 20 cannot accept another worker registration.
    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task2.id.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: dsp2.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 20,
                tab_id: 2,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "dispatch_active"
    );

    // Prepare unread delivery + pending question before abandonment so post-abandon fencing is tested thoroughly.
    store
        .message_send(SendMessageInput {
            run_id: run_id.clone(),
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Worker,
            recipient_dispatch_id: Some(dsp1.id.clone()),
            msg_type: MessageType::Note,
            body: "before abandon".into(),
            reply_to_message_id: None,
            metadata: None,
        })
        .unwrap();
    let (q_id, _) = store
        .ask_prepare(AskQuestionInput {
            run_id: run_id.clone(),
            sender_dispatch_id: dsp1.id.clone(),
            caller_pane_id: Some(20),
            body: Some("pending Q".into()),
            resume_message_id: None,
        })
        .unwrap();

    // Idempotent worker_retain sets retained=true without disturbing terminal state.
    let retained1 = store.worker_retain(&dsp1.id).unwrap();
    let retained2 = store.worker_retain(&dsp1.id).unwrap();
    assert!(retained1.retained);
    assert!(retained2.retained);
    assert_eq!(retained2.terminal_state, TerminalState::Live);
    let persisted_retained = store.worker_get_by_dispatch(&dsp1.id).unwrap();
    assert!(persisted_retained.retained);
    assert_eq!(persisted_retained.terminal_state, TerminalState::Live);

    // worker_abandon settles Stopped with failure_reason='abandoned', task=Failed, retained=true, abandoned_at_ms=Some, terminal_state=Live.
    let abandoned = store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: dsp1.id.clone(),
            reason: Some("timed out externally".into()),
        })
        .unwrap();
    assert_eq!(abandoned.worker.id, worker1.id);
    assert_eq!(abandoned.worker.terminal_state, TerminalState::Live);
    assert!(abandoned.worker.retained);
    assert!(abandoned.worker.abandoned_at_ms.is_some());
    let persisted_abandoned = store.worker_get_by_dispatch(&dsp1.id).unwrap();
    assert!(persisted_abandoned.retained);
    assert_eq!(persisted_abandoned.abandoned_at_ms, abandoned.worker.abandoned_at_ms);
    assert_eq!(persisted_abandoned.terminal_state, TerminalState::Live);
    assert_eq!(abandoned.dispatch.status, DispatchStatus::Stopped);
    assert_eq!(
        abandoned.dispatch.summary.as_deref(),
        Some("timed out externally")
    );
    assert_eq!(
        abandoned.dispatch.failure_reason.as_deref(),
        Some("abandoned")
    );
    assert_eq!(abandoned.task.status, TaskStatus::Failed);

    // Repeat abandon refuses cleanly.
    assert_eq!(
        store
            .worker_abandon(AbandonWorkerInput {
                dispatch_id: dsp1.id.clone(),
                reason: None,
            })
            .unwrap_err()
            .code(),
        "already_settled"
    );

    // Pane 20 still holds an unreleased abandoned worker, so worker_register rejects reuse until released.
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: dsp2.id,
                parent_pane_id: Some(10),
                pane_id: 20,
                tab_id: 2,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    // WrongTerminal (both wrong pane Some(99) and missing caller None on pane-bound worker)
    // takes precedence over ConsumerFenced.
    for wrong_caller in [Some(99), None] {
        assert_eq!(
            store
                .worker_heartbeat(WorkerHeartbeatInput {
                    dispatch_id: dsp1.id.clone(),
                    caller_pane_id: wrong_caller,
                    phase: None,
                })
                .unwrap_err()
                .code(),
            "wrong_terminal"
        );
        assert_eq!(
            store
                .ask_prepare(AskQuestionInput {
                    run_id: run_id.clone(),
                    sender_dispatch_id: dsp1.id.clone(),
                    caller_pane_id: wrong_caller,
                    body: Some("wrong pane".into()),
                    resume_message_id: None,
                })
                .unwrap_err()
                .code(),
            "wrong_terminal"
        );
        assert_eq!(
            store
                .worker_done(WorkerDoneInput {
                    task_id: task_id.clone(),
                    dispatch_id: dsp1.id.clone(),
                    caller_pane_id: wrong_caller,
                    outcome: DispatchStatus::Succeeded,
                    summary: "wrong pane".into(),
                    files_modified: vec![],
                    report_path: None,
                })
                .unwrap_err()
                .code(),
            "wrong_terminal"
        );
    }

    // Matching pane hits ConsumerFenced across every worker operation.
    assert_eq!(
        store
            .worker_heartbeat(WorkerHeartbeatInput {
                dispatch_id: dsp1.id.clone(),
                caller_pane_id: Some(20),
                phase: Some("zombie".into()),
            })
            .unwrap_err()
            .code(),
        "consumer_fenced"
    );
    assert_eq!(
        store
            .message_send(SendMessageInput {
                run_id: run_id.clone(),
                sender_role: SenderRole::Worker,
                sender_dispatch_id: Some(dsp1.id.clone()),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::Note,
                body: "zombie note".into(),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err()
            .code(),
        "consumer_fenced"
    );
    assert_eq!(
        store
            .message_check(CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp1.id.clone()),
                ack_delivery_id: None,
                types: vec![],
            })
            .unwrap_err()
            .code(),
        "consumer_fenced"
    );
    assert_eq!(
        store
            .ask_prepare(AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: dsp1.id.clone(),
                caller_pane_id: Some(20),
                body: Some("zombie Q".into()),
                resume_message_id: None,
            })
            .unwrap_err()
            .code(),
        "consumer_fenced"
    );
    assert_eq!(
        store
            .ask_prepare(AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: dsp1.id.clone(),
                caller_pane_id: Some(20),
                body: None,
                resume_message_id: Some(q_id),
            })
            .unwrap_err()
            .code(),
        "consumer_fenced"
    );
    assert_eq!(
        store
            .worker_done(WorkerDoneInput {
                task_id,
                dispatch_id: dsp1.id.clone(),
                caller_pane_id: Some(20),
                outcome: DispatchStatus::Succeeded,
                summary: "zombie finish".into(),
                files_modified: vec![],
                report_path: None,
            })
            .unwrap_err()
            .code(),
        "consumer_fenced"
    );

    // Release clears retained=false and blocks subsequent retain/abandon.
    let released = store.worker_mark_released(&dsp1.id).unwrap();
    assert_eq!(released.terminal_state, TerminalState::Released);
    assert!(!released.retained);
    assert!(released.released_at_ms.is_some());
    assert_eq!(
        store.worker_retain(&dsp1.id).unwrap_err().code(),
        "invalid_transition"
    );
    assert_eq!(
        store
            .worker_abandon(AbandonWorkerInput {
                dispatch_id: dsp1.id,
                reason: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );
}

#[test]
fn same_pane_sequential_reuse_monotonically_fences_prior_dispatch() {
    let (mut store, run_id, task1_id) = setup_run_and_task(Some(10));
    let task2 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 2".into(),
            spec: "Reuse pane".into(),
            deps: vec![],
        })
        .unwrap();
    let task3 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 3".into(),
            spec: "Reuse pane again".into(),
            deps: vec![],
        })
        .unwrap();

    // Queue an unread coordinator note for dsp1 before settling so post-reuse message_check fencing is exercised.
    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task1_id.clone(),
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp1.id, 30);
    store
        .message_send(SendMessageInput {
            run_id: run_id.clone(),
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Worker,
            recipient_dispatch_id: Some(dsp1.id.clone()),
            msg_type: MessageType::Note,
            body: "unread note for dsp1".into(),
            reply_to_message_id: None,
            metadata: None,
        })
        .unwrap();
    store
        .worker_done(WorkerDoneInput {
            task_id: task1_id,
            dispatch_id: dsp1.id.clone(),
            caller_pane_id: Some(30),
            outcome: DispatchStatus::Succeeded,
            summary: "task 1 done".into(),
            files_modified: vec![],
            report_path: None,
        })
        .unwrap();
    store.worker_mark_released(&dsp1.id).unwrap();

    // Second dispatch reuses pane 30 -> dsp1 becomes permanently fenced immediately.
    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task2.id.clone(),
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp2.id, 30);

    for check_err in [
        store.verify_dispatch_not_fenced(&dsp1.id).unwrap_err(),
        store
            .worker_heartbeat(WorkerHeartbeatInput {
                dispatch_id: dsp1.id.clone(),
                caller_pane_id: Some(30),
                phase: None,
            })
            .unwrap_err(),
        store
            .message_check(CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp1.id.clone()),
                ack_delivery_id: None,
                types: vec![],
            })
            .unwrap_err(),
        store
            .message_send(SendMessageInput {
                run_id: run_id.clone(),
                sender_role: SenderRole::Worker,
                sender_dispatch_id: Some(dsp1.id.clone()),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::Note,
                body: "late dsp1".into(),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err(),
    ] {
        assert_eq!(check_err.code(), "consumer_fenced");
    }

    // Settle dsp2 WITHOUT calling worker_mark_released yet (matching 6B.2 Live reuse),
    // then register dsp3 on pane 30 -> dsp1 AND dsp2 stay permanently fenced while dsp3 stays unfenced.
    store
        .worker_done(WorkerDoneInput {
            task_id: task2.id,
            dispatch_id: dsp2.id.clone(),
            caller_pane_id: Some(30),
            outcome: DispatchStatus::Succeeded,
            summary: "task 2 done".into(),
            files_modified: vec![],
            report_path: None,
        })
        .unwrap();
    let dsp3 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task3.id.clone(),
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp3.id, 30);
    store.verify_dispatch_not_fenced(&dsp3.id).unwrap();
    assert_eq!(
        store.verify_dispatch_not_fenced(&dsp1.id).unwrap_err().code(),
        "consumer_fenced"
    );
    assert_eq!(
        store.verify_dispatch_not_fenced(&dsp2.id).unwrap_err().code(),
        "consumer_fenced"
    );

    // Settle dsp3, close Run 1, then reuse pane 30 in a brand-new Run 2 -> old Run 1 dispatches stay fenced.
    store
        .worker_done(WorkerDoneInput {
            task_id: task3.id,
            dispatch_id: dsp3.id.clone(),
            caller_pane_id: Some(30),
            outcome: DispatchStatus::Succeeded,
            summary: "task 3 done".into(),
            files_modified: vec![],
            report_path: None,
        })
        .unwrap();
    store.worker_mark_released(&dsp2.id).unwrap();
    store.worker_mark_released(&dsp3.id).unwrap();
    store.run_close(&run_id).unwrap();

    let run2 = store
        .run_create(CreateRunInput {
            objective: "Cross-run pane reuse".into(),
            coordinator_pane_id: Some(11),
        })
        .unwrap();
    let r2_task = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "Run 2 task".into(),
            spec: "Reuse pane 30 across runs".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp_run2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: r2_task.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run2.id, &dsp_run2.id, 30);
    store.verify_dispatch_not_fenced(&dsp_run2.id).unwrap();
    for old_dsp in [&dsp1.id, &dsp2.id, &dsp3.id] {
        assert_eq!(
            store.verify_dispatch_not_fenced(old_dsp).unwrap_err().code(),
            "consumer_fenced"
        );
        assert_eq!(
            store
                .message_check(CheckMailboxInput {
                    run_id: run_id.clone(),
                    recipient_role: RecipientRole::Worker,
                    recipient_dispatch_id: Some(old_dsp.clone()),
                    ack_delivery_id: None,
                    types: vec![],
                })
                .unwrap_err()
                .code(),
            "consumer_fenced"
        );
    }
}

#[test]
fn expire_dispatch_lease_races_wakes_coordinator_and_aborts_blocked_worker_waiters() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(OrchHub::open(dir.path().join("expire.sqlite3")).unwrap());

    let (run_id, t1_id, t_held_id, d1_id, d_unleased_id, d_held_id, closed_run_id, d_closed_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Lease expiry".into(),
                coordinator_pane_id: Some(10),
            })?;
            let t1 = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Leased early".into(),
                spec: "Spec 1".into(),
                deps: vec![],
            })?;
            let t2 = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Leased later".into(),
                spec: "Spec 2".into(),
                deps: vec![],
            })?;
            let t_unleased = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Unleased".into(),
                spec: "Spec 3".into(),
                deps: vec![],
            })?;
            let t_held = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Held by post gate".into(),
                spec: "Spec 4".into(),
                deps: vec![],
            })?;
            store.gate_create(CreateGateInput {
                run_id: None,
                task_id: t_held.id.clone(),
                stage: GateStage::PostCompletion,
                question: "Sign off?".into(),
                options: vec!["yes".into()],
            })?;

            let t_tie_rowid = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Tie rowid".into(),
                spec: "Spec tie rowid".into(),
                deps: vec![],
            })?;
            let t_tie_created = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Tie created".into(),
                spec: "Spec tie created".into(),
                deps: vec![],
            })?;

            // Create later deadline first, then d1 and equal-deadline tie-breakers to verify full ORDER BY.
            let _d2 = store.dispatch_create_at(
                CreateDispatchInput {
                    task_id: t2.id,
                    lease_ttl_ms: Some(60_000),
                    ..Default::default()
                },
                5_000,
            )?;
            let d_tie_created = store.dispatch_create_at(
                CreateDispatchInput {
                    task_id: t_tie_created.id,
                    lease_ttl_ms: Some(14_000),
                    ..Default::default()
                },
                2_000,
            )?;
            let d1 = store.dispatch_create_at(
                CreateDispatchInput {
                    task_id: t1.id.clone(),
                    lease_ttl_ms: Some(15_000),
                    ..Default::default()
                },
                1_000,
            )?;
            let d_tie_rowid = store.dispatch_create_at(
                CreateDispatchInput {
                    task_id: t_tie_rowid.id,
                    lease_ttl_ms: Some(15_000),
                    ..Default::default()
                },
                1_000,
            )?;
            let _ = (d_tie_created, d_tie_rowid);
            store.worker_register(RegisterWorkerInput {
                run_id: run.id.clone(),
                dispatch_id: d1.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 21,
                tab_id: 2,
                space_id: "sp-21".into(),
                worktree_path: "/tmp/wt-21".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;

            let d_unleased = store.dispatch_create(CreateDispatchInput {
                task_id: t_unleased.id,
                ..Default::default()
            })?;

            let d_held = store.dispatch_create_at(
                CreateDispatchInput {
                    task_id: t_held.id.clone(),
                    lease_ttl_ms: Some(12_000),
                    ..Default::default()
                },
                1_000,
            )?;
            store.dispatch_settle(
                &d_held.id,
                DispatchStatus::Succeeded,
                Some("finished before gate".into()),
                vec![],
                None,
            )?;

            let closed_run = store.run_create(CreateRunInput {
                objective: "Will close".into(),
                coordinator_pane_id: Some(88),
            })?;
            let t_c = store.task_create(CreateTaskInput {
                run_id: closed_run.id.clone(),
                title: "Closed run task".into(),
                spec: "Spec C".into(),
                deps: vec![],
            })?;
            let d_closed = store.dispatch_create_at(
                CreateDispatchInput {
                    task_id: t_c.id,
                    lease_ttl_ms: Some(12_000),
                    ..Default::default()
                },
                1_000,
            )?;
            store.run_close(&closed_run.id)?;

            Ok((
                run.id,
                t1.id,
                t_held.id,
                d1.id,
                d_unleased.id,
                d_held.id,
                closed_run.id,
                d_closed.id,
            ))
        })
        .unwrap();
    let _ = (t_held_id, closed_run_id);

    // list_active_leased_dispatches returns only open-run active leased dispatches ordered by (expires ASC, created ASC, rowid ASC).
    let active_leased = hub.read(|s| s.list_active_leased_dispatches()).unwrap();
    assert_eq!(active_leased.len(), 4);
    assert_eq!(active_leased[0].id, d1_id);
    assert_eq!(active_leased[0].lease_expires_at_ms, Some(16_000));
    assert_eq!(active_leased[0].created_at_ms, 1_000);
    assert_eq!(active_leased[1].lease_expires_at_ms, Some(16_000));
    assert_eq!(active_leased[1].created_at_ms, 1_000);
    assert_ne!(active_leased[1].id, d1_id);
    assert_eq!(active_leased[2].lease_expires_at_ms, Some(16_000));
    assert_eq!(active_leased[2].created_at_ms, 2_000);
    assert_eq!(active_leased[3].lease_expires_at_ms, Some(65_000));

    // Expire validation / TOCTOU checks.
    assert_eq!(
        hub.expire_dispatch_lease(&d_unleased_id, 99_999).unwrap_err().code(),
        "invalid_params"
    );
    assert_eq!(
        hub.expire_dispatch_lease(&d_held_id, 99_999).unwrap_err().code(),
        "already_settled"
    );
    assert_eq!(
        hub.expire_dispatch_lease(&d_closed_id, 99_999).unwrap_err().code(),
        "run_closed"
    );
    // Late heartbeat / not yet expired refuses with invalid_transition.
    assert_eq!(
        hub.expire_dispatch_lease(&d1_id, 15_999).unwrap_err().code(),
        "invalid_transition"
    );

    // Prepare unanswered question using synthetic clock before blocking coordinator/worker waiters.
    let (q_id, _) = hub
        .write(|store| {
            store.ask_prepare_at(
                AskQuestionInput {
                    run_id: run_id.clone(),
                    sender_dispatch_id: d1_id.clone(),
                    caller_pane_id: Some(21),
                    body: Some("Waiting before lease expires".into()),
                    resume_message_id: None,
                },
                90_000,
            )
        })
        .unwrap();
    // Keep lease_expires_at_ms bounded synchronously via renew at base=100_000 -> expires at 115_000.
    let renewed = hub.renew_dispatch_lease(&d1_id, 100_000).unwrap();
    let exp_at = renewed.lease_expires_at_ms.unwrap();
    assert_eq!(exp_at, 115_000);

    // Drain q_id once + ack so coordinator check_blocking starts clean and blocks until lease_expired escalation arrives.
    let drain = hub
        .write(|store| {
            store.message_check(CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: None,
                types: vec![],
            })
        })
        .unwrap();
    assert_eq!(drain.messages.len(), 1);
    hub.write(|store| {
        store.message_check(CheckMailboxInput {
            run_id: run_id.clone(),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            ack_delivery_id: drain.delivery_id,
            types: vec![],
        })
    })
    .unwrap();

    let barrier = Arc::new(Barrier::new(4));

    let hub_c = Arc::clone(&hub);
    let run_c = run_id.clone();
    let bar_c = Arc::clone(&barrier);
    let coord_waiter = thread::spawn(move || {
        bar_c.wait();
        hub_c.check_blocking(
            CheckMailboxInput {
                run_id: run_c,
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            10_000,
        )
    });

    let hub_a = Arc::clone(&hub);
    let run_a = run_id.clone();
    let d_a = d1_id.clone();
    let bar_a = Arc::clone(&barrier);
    let ask_waiter = thread::spawn(move || {
        bar_a.wait();
        hub_a.ask_blocking(
            AskQuestionInput {
                run_id: run_a,
                sender_dispatch_id: d_a,
                caller_pane_id: Some(21),
                body: None,
                resume_message_id: Some(q_id),
            },
            10_000,
        )
    });

    let hub_w = Arc::clone(&hub);
    let run_w = run_id.clone();
    let d_w = d1_id.clone();
    let bar_w = Arc::clone(&barrier);
    let wkr_check_waiter = thread::spawn(move || {
        bar_w.wait();
        hub_w.check_blocking(
            CheckMailboxInput {
                run_id: run_w,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(d_w),
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            10_000,
        )
    });

    barrier.wait();
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    while hub.notifier().active_waiters() < 3 && Instant::now() < deadline {
        thread::yield_now();
    }
    assert_eq!(hub.notifier().active_waiters(), 3);

    // Initial entry of ask_blocking/check_blocking auto-refreshes with wall clock; read current deadline before expiring.
    let live_exp_at = hub
        .read(|s| s.dispatch_get(&d1_id))
        .unwrap()
        .lease_expires_at_ms
        .unwrap();
    assert!(live_exp_at >= exp_at);

    let expired = hub.expire_dispatch_lease(&d1_id, live_exp_at).unwrap();
    assert_eq!(expired.dispatch.status, DispatchStatus::Stopped);
    assert_eq!(
        expired.dispatch.failure_reason.as_deref(),
        Some("lease_expired")
    );
    assert_eq!(expired.task.status, TaskStatus::Failed);
    let w = expired.worker.unwrap();
    assert!(w.retained);
    assert_eq!(w.abandoned_at_ms, Some(live_exp_at));
    assert_eq!(expired.message.sender_role, SenderRole::System);
    assert_eq!(expired.message.msg_type, MessageType::Escalation);

    let coord_res = coord_waiter.join().unwrap().unwrap();
    assert!(!coord_res.timed_out);
    assert_eq!(coord_res.messages.len(), 1);
    let esc = &coord_res.messages[0];
    assert_eq!(esc.msg_type, MessageType::Escalation);
    assert_eq!(esc.sender_role, SenderRole::System);
    let meta = esc.metadata.as_ref().unwrap();
    assert_eq!(meta["event"], "lease_expired");
    assert_eq!(meta["taskId"], t1_id);
    assert_eq!(meta["dispatchId"], d1_id);
    assert_eq!(meta["attempt"], 1);
    assert_eq!(meta["failureReason"], "lease_expired");

    assert_eq!(
        ask_waiter.join().unwrap().unwrap_err().code(),
        "consumer_fenced"
    );
    assert_eq!(
        wkr_check_waiter.join().unwrap().unwrap_err().code(),
        "consumer_fenced"
    );
    assert_eq!(hub.notifier().active_waiters(), 0);
}

#[test]
fn v1_to_v2_migrated_file_supports_full_6b1_leases_retries_and_fencing() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_6b1.sqlite3");

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")
            .unwrap();
        conn.execute_batch(V1_SCHEMA_SQL).unwrap();
        conn.execute_batch("PRAGMA user_version = 1;").unwrap();

        conn.execute(
            "INSERT INTO runs (id, objective, coordinator_pane_id, status, created_at_ms)
             VALUES ('run_v1', 'Migrate 6B1', 10, 'open', 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, run_id, title, spec, status, created_at_ms, updated_at_ms)
             VALUES ('task_v1', 'run_v1', 'Legacy task', 'Run work', 'in_progress', 110, 110)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dispatches (id, run_id, task_id, attempt, depth, status, created_at_ms)
             VALUES ('dsp_v1', 'run_v1', 'task_v1', 1, 1, 'active', 120)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO workers (id, run_id, dispatch_id, parent_pane_id, pane_id, tab_id, space_id, worktree_path, agent, terminal_state, created_at_ms)
             VALUES ('wkr_v1', 'run_v1', 'dsp_v1', 10, 55, 2, 'sp-55', '/tmp/wt55', 'codex', 'live', 130)",
            [],
        )
        .unwrap();
    }

    let mut store = Store::open(&db_path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);

    let legacy_d = store.dispatch_get("dsp_v1").unwrap();
    assert_eq!(legacy_d.lease_ttl_ms, None);
    assert_eq!(legacy_d.retry_of_dispatch_id, None);
    assert_eq!(legacy_d.failure_reason, None);
    let legacy_w = store.worker_get_by_dispatch("dsp_v1").unwrap();
    assert!(legacy_w.owns_terminal);
    assert!(!legacy_w.retained);
    assert_eq!(legacy_w.abandoned_at_ms, None);

    // Abandon legacy worker, verify fencing, release old row, then retry with a leased attempt 2.
    let abandoned = store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: "dsp_v1".into(),
            reason: Some("abandoned post-upgrade".into()),
        })
        .unwrap();
    assert_eq!(abandoned.task.status, TaskStatus::Failed);
    let persisted_v1_abandoned = store.worker_get_by_dispatch("dsp_v1").unwrap();
    assert!(persisted_v1_abandoned.retained);
    assert_eq!(persisted_v1_abandoned.abandoned_at_ms, abandoned.worker.abandoned_at_ms);
    assert_eq!(
        store.verify_dispatch_not_fenced("dsp_v1").unwrap_err().code(),
        "consumer_fenced"
    );

    store.worker_mark_released("dsp_v1").unwrap();
    let persisted_v1_rel = store.worker_get_by_dispatch("dsp_v1").unwrap();
    assert!(!persisted_v1_rel.retained);
    assert_eq!(persisted_v1_rel.terminal_state, TerminalState::Released);

    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: "task_v1".into(),
            retry_of_dispatch_id: Some("dsp_v1".into()),
            lease_ttl_ms: Some(30_000),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp2.attempt, 2);
    assert_eq!(dsp2.retry_of_dispatch_id.as_deref(), Some("dsp_v1"));
    assert_eq!(
        store.dispatch_get(&dsp2.id).unwrap().retry_of_dispatch_id.as_deref(),
        Some("dsp_v1")
    );

    register_worker_for(&mut store, "run_v1", &dsp2.id, 55);
    let hb = store
        .worker_heartbeat(WorkerHeartbeatInput {
            dispatch_id: dsp2.id.clone(),
            caller_pane_id: Some(55),
            phase: Some("migrated_run".into()),
        })
        .unwrap();
    assert_eq!(hb.heartbeat_phase.as_deref(), Some("migrated_run"));

    let exp_time = hb.lease_expires_at_ms.unwrap();
    let expired = store.expire_dispatch_lease(&dsp2.id, exp_time).unwrap();
    assert_eq!(expired.dispatch.failure_reason.as_deref(), Some("lease_expired"));
    assert_eq!(expired.task.status, TaskStatus::Failed);
    let persisted_exp_w = store.worker_get_by_dispatch(&dsp2.id).unwrap();
    assert!(persisted_exp_w.retained);
    assert_eq!(persisted_exp_w.abandoned_at_ms, Some(exp_time));

    let summary = store.run_show("run_v1").unwrap();
    assert_eq!(summary.dispatches.len(), 2);
    assert_eq!(summary.workers.len(), 2);
    let _ = now_ms();
}

#[test]
fn checked_integer_conversions_and_lease_expiry_overflow_bounds() {
    assert_eq!(u64_from_i64("f", 0).unwrap(), 0);
    assert_eq!(u64_from_i64("f", 42).unwrap(), 42);
    assert!(u64_from_i64("f", -1).is_err());

    assert_eq!(positive_u64_from_i64("lease_ttl_ms", 1).unwrap(), 1);
    assert!(positive_u64_from_i64("lease_ttl_ms", 0).is_err());
    assert!(positive_u64_from_i64("lease_ttl_ms", -5).is_err());

    assert!(!bool_from_i64("retained", 0).unwrap());
    assert!(bool_from_i64("retained", 1).unwrap());
    assert!(bool_from_i64("retained", -1).is_err());
    assert!(bool_from_i64("retained", 2).is_err());

    assert_eq!(
        compute_lease_expiry(1_000, (i64::MAX as u64) + 1)
            .unwrap_err()
            .code(),
        "invalid_params"
    );
    assert_eq!(
        compute_lease_expiry(i64::MAX - 5_000, MIN_LEASE_TTL_MS)
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    let (mut store, run_id, task1_id) = setup_run_and_task(Some(10));
    assert_eq!(
        store
            .dispatch_create_at(
                CreateDispatchInput {
                    task_id: task1_id.clone(),
                    lease_ttl_ms: Some(MIN_LEASE_TTL_MS),
                    ..Default::default()
                },
                i64::MAX - 5_000,
            )
            .unwrap_err()
            .code(),
        "invalid_params"
    );
    assert!(store.dispatch_list_for_task(&task1_id).unwrap().is_empty());
    assert_eq!(store.task_get(&task1_id).unwrap().status, TaskStatus::Pending);

    let task2 = store
        .task_create(CreateTaskInput {
            run_id,
            title: "Overflow active".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task2.id,
                lease_ttl_ms: Some(MIN_LEASE_TTL_MS),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    for overflow_err in [
        store
            .worker_heartbeat_at(
                WorkerHeartbeatInput {
                    dispatch_id: dsp.id.clone(),
                    caller_pane_id: None,
                    phase: Some("overflow".into()),
                },
                i64::MAX,
            )
            .unwrap_err(),
        store.renew_dispatch_lease(&dsp.id, i64::MAX).unwrap_err(),
    ] {
        assert_eq!(overflow_err.code(), "invalid_params");
    }
    let unchanged = store.dispatch_get(&dsp.id).unwrap();
    assert_eq!(
        unchanged.lease_expires_at_ms,
        Some(1_000 + MIN_LEASE_TTL_MS as i64)
    );
}

#[test]
fn renew_dispatch_lease_enforces_fencing_open_run_settled_and_monotonic_clock() {
    let (mut store, run_id, task1_id) = setup_run_and_task(Some(10));
    let task2 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 2".into(),
            spec: "Spec 2".into(),
            deps: vec![],
        })
        .unwrap();
    let task3 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 3".into(),
            spec: "Spec 3".into(),
            deps: vec![],
        })
        .unwrap();

    assert_eq!(store.renew_dispatch_lease("   ", 1_000).unwrap_err().code(), "invalid_params");
    assert_eq!(
        store.renew_dispatch_lease("dsp_missing", 1_000).unwrap_err().code(),
        "dispatch_not_found"
    );

    let unleased = store
        .dispatch_create(CreateDispatchInput {
            task_id: task1_id.clone(),
            lease_ttl_ms: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        store.renew_dispatch_lease(&unleased.id, 2_000).unwrap_err().code(),
        "invalid_params"
    );
    store
        .dispatch_settle(&unleased.id, DispatchStatus::Succeeded, Some("done".into()), vec![], None)
        .unwrap();
    assert_eq!(
        store.renew_dispatch_lease(&unleased.id, 3_000).unwrap_err().code(),
        "already_settled"
    );

    let leased = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task2.id,
                lease_ttl_ms: Some(30_000),
                ..Default::default()
            },
            10_000,
        )
        .unwrap();
    register_worker_for(&mut store, &run_id, &leased.id, 22);

    // Negative timestamps are rejected explicitly across heartbeat, renew, and expire.
    assert_eq!(
        store
            .worker_heartbeat_at(
                WorkerHeartbeatInput {
                    dispatch_id: leased.id.clone(),
                    caller_pane_id: Some(22),
                    phase: None,
                },
                -1,
            )
            .unwrap_err()
            .code(),
        "invalid_params"
    );
    assert_eq!(
        store.renew_dispatch_lease(&leased.id, -1).unwrap_err().code(),
        "invalid_params"
    );
    assert_eq!(
        store.expire_dispatch_lease(&leased.id, -1).unwrap_err().code(),
        "invalid_params"
    );

    // Exact now_ms == 0 boundary is accepted by worker_heartbeat_at, renew_dispatch_lease, and expire_dispatch_lease.
    let task_zero = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task Zero".into(),
            spec: "Spec Zero".into(),
            deps: vec![],
        })
        .unwrap();
    let d_zero = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task_zero.id,
                lease_ttl_ms: Some(MIN_LEASE_TTL_MS),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let hb_zero = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: d_zero.id.clone(),
                caller_pane_id: None,
                phase: None,
            },
            0,
        )
        .unwrap();
    assert_eq!(hb_zero.last_heartbeat_at_ms, Some(0));
    assert_eq!(hb_zero.lease_expires_at_ms, Some(MIN_LEASE_TTL_MS as i64));
    let renew_zero = store.renew_dispatch_lease(&d_zero.id, 0).unwrap();
    assert_eq!(renew_zero.last_heartbeat_at_ms, Some(0));
    assert_eq!(renew_zero.lease_expires_at_ms, Some(MIN_LEASE_TTL_MS as i64));
    let expire_zero_err = store.expire_dispatch_lease(&d_zero.id, 0).unwrap_err();
    assert_eq!(expire_zero_err.code(), "invalid_transition");
    assert!(expire_zero_err.to_string().contains("lease expires at 10000, after 0"));
    store
        .dispatch_settle(&d_zero.id, DispatchStatus::Succeeded, Some("zero ok".into()), vec![], None)
        .unwrap();

    // Non-monotonic backward timestamps never shrink last_heartbeat_at_ms or lease_expires_at_ms.
    let fwd = store.renew_dispatch_lease(&leased.id, 25_000).unwrap();
    assert_eq!(fwd.last_heartbeat_at_ms, Some(25_000));
    assert_eq!(fwd.lease_expires_at_ms, Some(55_000));

    let back_renew = store.renew_dispatch_lease(&leased.id, 12_000).unwrap();
    assert_eq!(back_renew.last_heartbeat_at_ms, Some(25_000));
    assert_eq!(back_renew.lease_expires_at_ms, Some(55_000));

    let back_hb = store
        .worker_heartbeat_at(
            WorkerHeartbeatInput {
                dispatch_id: leased.id.clone(),
                caller_pane_id: Some(22),
                phase: Some("monotonic".into()),
            },
            15_000,
        )
        .unwrap();
    assert_eq!(back_hb.last_heartbeat_at_ms, Some(25_000));
    assert_eq!(back_hb.lease_expires_at_ms, Some(55_000));
    assert_eq!(back_hb.heartbeat_phase.as_deref(), Some("monotonic"));

    store
        .message_send_at(
            SendMessageInput {
                run_id: run_id.clone(),
                sender_role: SenderRole::Worker,
                sender_dispatch_id: Some(leased.id.clone()),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::Note,
                body: "older ts".into(),
                reply_to_message_id: None,
                metadata: None,
            },
            18_000,
        )
        .unwrap();
    let after_send = store.dispatch_get(&leased.id).unwrap();
    assert_eq!(after_send.last_heartbeat_at_ms, Some(25_000));
    assert_eq!(after_send.lease_expires_at_ms, Some(55_000));

    // Expire -> renew returns consumer_fenced.
    store.expire_dispatch_lease(&leased.id, 55_000).unwrap();
    assert_eq!(
        store.renew_dispatch_lease(&leased.id, 60_000).unwrap_err().code(),
        "consumer_fenced"
    );

    // Abandon -> renew returns consumer_fenced.
    let leased3 = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task3.id,
                lease_ttl_ms: Some(30_000),
                ..Default::default()
            },
            20_000,
        )
        .unwrap();
    register_worker_for(&mut store, &run_id, &leased3.id, 23);
    store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: leased3.id.clone(),
            reason: None,
        })
        .unwrap();
    assert_eq!(
        store.renew_dispatch_lease(&leased3.id, 30_000).unwrap_err().code(),
        "consumer_fenced"
    );

    // Closed run -> renew returns run_closed, and message_check / ask_prepare(resume) freeze lease refresh.
    let run2 = store
        .run_create(CreateRunInput {
            objective: "Close check".into(),
            coordinator_pane_id: Some(12),
        })
        .unwrap();
    let t_close = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "T close".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let d_close = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: t_close.id,
                lease_ttl_ms: Some(30_000),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    let (q_close_id, _) = store
        .ask_prepare_at(
            AskQuestionInput {
                run_id: run2.id.clone(),
                sender_dispatch_id: d_close.id.clone(),
                caller_pane_id: None,
                body: Some("pending before close".into()),
                resume_message_id: None,
            },
            2_000,
        )
        .unwrap();
    let pre_close = store.dispatch_get(&d_close.id).unwrap();
    assert_eq!(pre_close.last_heartbeat_at_ms, Some(2_000));
    assert_eq!(pre_close.lease_expires_at_ms, Some(32_000));

    store.run_close(&run2.id).unwrap();
    assert_eq!(
        store.renew_dispatch_lease(&d_close.id, 40_000).unwrap_err().code(),
        "run_closed"
    );
    store
        .message_check_with_options(
            CheckMailboxInput {
                run_id: run2.id.clone(),
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(d_close.id.clone()),
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            9_000,
        )
        .unwrap();
    let frozen_after_check = store.dispatch_get(&d_close.id).unwrap();
    assert_eq!(frozen_after_check.last_heartbeat_at_ms, Some(2_000));
    assert_eq!(frozen_after_check.lease_expires_at_ms, Some(32_000));

    let (resumed_id, answered) = store
        .ask_prepare_at(
            AskQuestionInput {
                run_id: run2.id,
                sender_dispatch_id: d_close.id.clone(),
                caller_pane_id: None,
                body: None,
                resume_message_id: Some(q_close_id.clone()),
            },
            10_000,
        )
        .unwrap();
    assert_eq!(resumed_id, q_close_id);
    assert!(!answered);
    let frozen_after_resume = store.dispatch_get(&d_close.id).unwrap();
    assert_eq!(frozen_after_resume.last_heartbeat_at_ms, Some(2_000));
    assert_eq!(frozen_after_resume.lease_expires_at_ms, Some(32_000));
}

#[test]
fn check_blocking_wakeup_records_nonzero_delivery_created_at_ms() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(OrchHub::open(dir.path().join("delivery_ts.sqlite3")).unwrap());

    let (run_id, dsp_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Delivery timestamps".into(),
                coordinator_pane_id: Some(10),
            })?;
            let task = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Task".into(),
                spec: "Spec".into(),
                deps: vec![],
            })?;
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: task.id,
                ..Default::default()
            })?;
            Ok((run.id, dsp.id))
        })
        .unwrap();

    let before_ms = now_ms();
    let barrier = Arc::new(Barrier::new(3));

    let hub_c = Arc::clone(&hub);
    let run_c = run_id.clone();
    let bar_c = Arc::clone(&barrier);
    let coord_waiter = thread::spawn(move || {
        bar_c.wait();
        hub_c.check_blocking(
            CheckMailboxInput {
                run_id: run_c,
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            5_000,
        )
    });

    let hub_w = Arc::clone(&hub);
    let run_w = run_id.clone();
    let dsp_w = dsp_id.clone();
    let bar_w = Arc::clone(&barrier);
    let worker_waiter = thread::spawn(move || {
        bar_w.wait();
        hub_w.check_blocking(
            CheckMailboxInput {
                run_id: run_w,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp_w),
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            5_000,
        )
    });

    barrier.wait();
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    while hub.notifier().active_waiters() < 2 && Instant::now() < deadline {
        thread::yield_now();
    }
    assert_eq!(hub.notifier().active_waiters(), 2);

    hub.write(|store| {
        store.message_send(SendMessageInput {
            run_id: run_id.clone(),
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Worker,
            recipient_dispatch_id: Some(dsp_id.clone()),
            msg_type: MessageType::Note,
            body: "to worker".into(),
            reply_to_message_id: None,
            metadata: None,
        })?;
        store.message_send(SendMessageInput {
            run_id,
            sender_role: SenderRole::Worker,
            sender_dispatch_id: Some(dsp_id),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Note,
            body: "to coord".into(),
            reply_to_message_id: None,
            metadata: None,
        })
    })
    .unwrap();

    let c_res = coord_waiter.join().unwrap().unwrap();
    let w_res = worker_waiter.join().unwrap().unwrap();
    let c_dlv = c_res.delivery_id.expect("coordinator delivery id");
    let w_dlv = w_res.delivery_id.expect("worker delivery id");

    hub.read(|store| {
        for dlv_id in [&c_dlv, &w_dlv] {
            let created_at_ms: i64 = store.conn().query_row(
                "SELECT created_at_ms FROM deliveries WHERE id = ?1",
                [dlv_id],
                |row| row.get(0),
            )?;
            assert!(
                created_at_ms >= before_ms,
                "expected nonzero delivery timestamp >= {before_ms}, got {created_at_ms}"
            );
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn expire_dispatch_lease_handles_workerless_dispatch_and_exact_deadline_boundary() {
    let (mut store, run_id, task_id) = setup_run_and_task(Some(10));
    let dsp = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task_id.clone(),
                lease_ttl_ms: Some(MIN_LEASE_TTL_MS),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    let expires_at = dsp.lease_expires_at_ms.unwrap();
    assert_eq!(expires_at, 11_000);

    // Prepare an unanswered question at synthetic clock t=2_000 before expiry so deadline remains deterministic (12_000).
    let (q_id, _) = store
        .ask_prepare_at(
            AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: dsp.id.clone(),
                caller_pane_id: None,
                body: Some("Workerless question".into()),
                resume_message_id: None,
            },
            2_000,
        )
        .unwrap();
    let expires_at = store.dispatch_get(&dsp.id).unwrap().lease_expires_at_ms.unwrap();
    assert_eq!(expires_at, 12_000);

    // 1ms before deadline fails with non-inverted message, keeps dispatch Active and zero escalations.
    let early_err = store
        .expire_dispatch_lease(&dsp.id, expires_at - 1)
        .unwrap_err();
    assert_eq!(early_err.code(), "invalid_transition");
    assert!(
        early_err
            .to_string()
            .contains(&format!("lease expires at {expires_at}, after {}", expires_at - 1)),
        "unexpected error wording: {early_err}"
    );
    assert_eq!(store.dispatch_get(&dsp.id).unwrap().status, DispatchStatus::Active);

    // Exact deadline now_ms == expires_at succeeds for workerless dispatch (worker: None).
    let expired = store.expire_dispatch_lease(&dsp.id, expires_at).unwrap();
    assert_eq!(expired.worker, None);
    assert_eq!(expired.dispatch.status, DispatchStatus::Stopped);
    assert_eq!(
        expired.dispatch.failure_reason.as_deref(),
        Some("lease_expired")
    );
    assert_eq!(expired.dispatch.settled_at_ms, Some(expires_at));
    assert_eq!(expired.task.status, TaskStatus::Failed);
    let msg = expired.message;
    assert_eq!(msg.sender_role, SenderRole::System);
    assert_eq!(msg.recipient_role, RecipientRole::Coordinator);
    assert_eq!(msg.msg_type, MessageType::Escalation);
    let meta = msg.metadata.unwrap();
    assert_eq!(meta["event"], "lease_expired");
    assert_eq!(meta["taskId"], task_id);
    assert_eq!(meta["dispatchId"], dsp.id);
    assert_eq!(meta["attempt"], 1);
    assert_eq!(meta["failureReason"], "lease_expired");
    assert_eq!(meta["leaseTtlMs"], MIN_LEASE_TTL_MS);
    assert!(meta["lastHeartbeatAtMs"].is_i64());
    assert_eq!(meta["leaseExpiresAtMs"], expires_at);

    // Workerless expired dispatch is still fenced via failure_reason across every operation.
    for fenced_err in [
        store.verify_dispatch_not_fenced(&dsp.id).unwrap_err(),
        store
            .worker_heartbeat(WorkerHeartbeatInput {
                dispatch_id: dsp.id.clone(),
                caller_pane_id: None,
                phase: None,
            })
            .unwrap_err(),
        store
            .message_send(SendMessageInput {
                run_id: run_id.clone(),
                sender_role: SenderRole::Worker,
                sender_dispatch_id: Some(dsp.id.clone()),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::Note,
                body: "z".into(),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err(),
        store
            .message_check(CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp.id.clone()),
                ack_delivery_id: None,
                types: vec![],
            })
            .unwrap_err(),
        store
            .ask_prepare(AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: dsp.id.clone(),
                caller_pane_id: None,
                body: Some("z".into()),
                resume_message_id: None,
            })
            .unwrap_err(),
        store
            .ask_prepare(AskQuestionInput {
                run_id,
                sender_dispatch_id: dsp.id.clone(),
                caller_pane_id: None,
                body: None,
                resume_message_id: Some(q_id),
            })
            .unwrap_err(),
        store
            .worker_done(WorkerDoneInput {
                task_id,
                dispatch_id: dsp.id.clone(),
                caller_pane_id: None,
                outcome: DispatchStatus::Succeeded,
                summary: "z".into(),
                files_modified: vec![],
                report_path: None,
            })
            .unwrap_err(),
        store.renew_dispatch_lease(&dsp.id, expires_at + 100).unwrap_err(),
    ] {
        assert_eq!(fenced_err.code(), "consumer_fenced");
    }
}

#[test]
fn worker_register_enforces_cross_run_pane_occupancy_and_duplicate_dispatch_guard() {
    let (mut store, run_a_id, task_a1_id) = setup_run_and_task(Some(10));
    let task_a2 = store
        .task_create(CreateTaskInput {
            run_id: run_a_id.clone(),
            title: "Task A2".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let run_b = store
        .run_create(CreateRunInput {
            objective: "Open Run B".into(),
            coordinator_pane_id: Some(11),
        })
        .unwrap();
    let task_b1 = store
        .task_create(CreateTaskInput {
            run_id: run_b.id.clone(),
            title: "Task B1".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();

    let dsp_a1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_a1_id,
            ..Default::default()
        })
        .unwrap();
    let dsp_a2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_a2.id,
            ..Default::default()
        })
        .unwrap();
    let dsp_b1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_b1.id,
            ..Default::default()
        })
        .unwrap();

    // Registering on open Run A's coordinator pane 10 from Run B is blocked, and duplicate dispatch registration on a different pane returns dispatch_active.
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_b.id.clone(),
                dispatch_id: dsp_b1.id.clone(),
                parent_pane_id: Some(11),
                pane_id: 10,
                tab_id: 1,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "wrong_terminal"
    );

    register_worker_for(&mut store, &run_a_id, &dsp_a1.id, 61);
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_a_id.clone(),
                dispatch_id: dsp_a1.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 62,
                tab_id: 2,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "dispatch_active"
    );

    // Active worker pane 61 in Run A also blocks registration in Run B.
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_b.id.clone(),
                dispatch_id: dsp_b1.id.clone(),
                parent_pane_id: Some(11),
                pane_id: 61,
                tab_id: 2,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "dispatch_active"
    );

    // Abandoning dsp_a1 keeps pane 61 blocked cross-run with invalid_transition until released.
    store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: dsp_a1.id.clone(),
            reason: None,
        })
        .unwrap();
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_b.id.clone(),
                dispatch_id: dsp_b1.id.clone(),
                parent_pane_id: Some(11),
                pane_id: 61,
                tab_id: 2,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );
    store.worker_mark_released(&dsp_a1.id).unwrap();
    register_worker_for(&mut store, &run_b.id, &dsp_b1.id, 61);

    // Closing Run A unblocks Run A's former coordinator pane 10 for Run B (after closing Run A).
    store.run_close(&run_a_id).unwrap();
    let _ = dsp_a2;
    let task_b2 = store
        .task_create(CreateTaskInput {
            run_id: run_b.id.clone(),
            title: "Task B2".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp_b2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_b2.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_b.id, &dsp_b2.id, 10);
}

#[test]
fn worker_retain_lifecycle_across_live_stopped_settled_and_released_states() {
    let (mut store, run_id, task_id) = setup_run_and_task(Some(10));
    assert_eq!(store.worker_retain("   ").unwrap_err().code(), "invalid_params");
    assert_eq!(
        store.worker_retain("dsp_missing").unwrap_err().code(),
        "worker_not_found"
    );

    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_id.clone(),
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp1.id, 70);

    // Active worker cannot be released before settlement.
    assert_eq!(
        store.worker_mark_released(&dsp1.id).unwrap_err().code(),
        "dispatch_not_settled"
    );

    // Live retain is idempotent and leaves terminal_state/abandoned_at_ms unchanged.
    let w_live = store.worker_retain(&dsp1.id).unwrap();
    assert!(w_live.retained);
    assert_eq!(w_live.terminal_state, TerminalState::Live);
    assert_eq!(w_live.abandoned_at_ms, None);
    let persisted_live = store.worker_get_by_dispatch(&dsp1.id).unwrap();
    assert!(persisted_live.retained);
    assert_eq!(persisted_live.terminal_state, TerminalState::Live);
    assert_eq!(persisted_live.abandoned_at_ms, None);

    // Stopped + settled worker can be retained cleanly.
    store
        .dispatch_settle(&dsp1.id, DispatchStatus::Stopped, Some("stop".into()), vec![], None)
        .unwrap();
    store.worker_mark_stopped(&dsp1.id).unwrap();
    let w_stopped = store.worker_retain(&dsp1.id).unwrap();
    assert!(w_stopped.retained);
    assert_eq!(w_stopped.terminal_state, TerminalState::Stopped);
    assert_eq!(w_stopped.abandoned_at_ms, None);
    let persisted_stopped = store.worker_get_by_dispatch(&dsp1.id).unwrap();
    assert!(persisted_stopped.retained);
    assert_eq!(persisted_stopped.terminal_state, TerminalState::Stopped);
    assert_eq!(persisted_stopped.abandoned_at_ms, None);

    let w_released = store.worker_mark_released(&dsp1.id).unwrap();
    assert_eq!(w_released.terminal_state, TerminalState::Released);
    assert!(!w_released.retained);
    let persisted_released = store.worker_get_by_dispatch(&dsp1.id).unwrap();
    assert_eq!(persisted_released.terminal_state, TerminalState::Released);
    assert!(!persisted_released.retained);
    assert_eq!(
        store.worker_retain(&dsp1.id).unwrap_err().code(),
        "invalid_transition"
    );
    assert_eq!(
        store
            .worker_abandon(AbandonWorkerInput {
                dispatch_id: dsp1.id,
                reason: None,
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );
}

#[test]
fn worker_abandon_reason_bounds_and_settle_dispatch_failure_reason_guards() {
    let (mut store, run_id, task1_id) = setup_run_and_task(Some(10));
    let task2 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 2".into(),
            spec: "Spec 2".into(),
            deps: vec![],
        })
        .unwrap();
    let task3 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 3".into(),
            spec: "Spec 3".into(),
            deps: vec![],
        })
        .unwrap();

    // Unregistered dispatch fails with worker_not_found.
    let unreg = store
        .dispatch_create(CreateDispatchInput {
            task_id: task1_id,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        store
            .worker_abandon(AbandonWorkerInput {
                dispatch_id: unreg.id.clone(),
                reason: None,
            })
            .unwrap_err()
            .code(),
        "worker_not_found"
    );

    // Direct settle_dispatch_in_tx failure_reason validation.
    let too_long_fr = "f".repeat(MAX_FAILURE_REASON_BYTES + 1);
    let exact_fr = "f".repeat(MAX_FAILURE_REASON_BYTES);
    {
        let tx = store.conn_mut().transaction().unwrap();
        assert_eq!(
            settle_dispatch_in_tx(
                &tx,
                &unreg.id,
                SettleDispatchInput {
                    status: DispatchStatus::Succeeded,
                    summary: None,
                    files_modified: vec![],
                    report_path: None,
                    failure_reason: Some("bad".into()),
                },
                5_000,
            )
            .unwrap_err()
            .code(),
            "invalid_params"
        );
        for bad_fr in ["", "   ", "bad\0fr", too_long_fr.as_str()] {
            assert_eq!(
                settle_dispatch_in_tx(
                    &tx,
                    &unreg.id,
                    SettleDispatchInput {
                        status: DispatchStatus::Failed,
                        summary: None,
                        files_modified: vec![],
                        report_path: None,
                        failure_reason: Some(bad_fr.into()),
                    },
                    5_000,
                )
                .unwrap_err()
                .code(),
                "invalid_params"
            );
        }
        let (settled, _, _) = settle_dispatch_in_tx(
            &tx,
            &unreg.id,
            SettleDispatchInput {
                status: DispatchStatus::Failed,
                summary: None,
                files_modified: vec![],
                report_path: None,
                failure_reason: Some(exact_fr.clone()),
            },
            5_000,
        )
        .unwrap();
        assert_eq!(settled.failure_reason.as_deref(), Some(exact_fr.as_str()));
        tx.commit().unwrap();
    }

    // worker_abandon reason bounds + default summary on active worker.
    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task2.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp2.id, 71);
    let over_reason = "r".repeat(MAX_SUMMARY_BYTES + 1);
    for bad_reason in ["", "   ", "bad\0reason", over_reason.as_str()] {
        assert_eq!(
            store
                .worker_abandon(AbandonWorkerInput {
                    dispatch_id: dsp2.id.clone(),
                    reason: Some(bad_reason.into()),
                })
                .unwrap_err()
                .code(),
            "invalid_params"
        );
    }
    assert_eq!(store.dispatch_get(&dsp2.id).unwrap().status, DispatchStatus::Active);

    let default_ab = store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: dsp2.id,
            reason: None,
        })
        .unwrap();
    assert_eq!(default_ab.dispatch.summary.as_deref(), Some("worker abandoned"));
    assert_eq!(default_ab.dispatch.failure_reason.as_deref(), Some("abandoned"));
    assert!(default_ab.worker.retained);

    let dsp3 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task3.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp3.id, 72);
    let exact_reason = "r".repeat(MAX_SUMMARY_BYTES);
    let exact_ab = store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: dsp3.id,
            reason: Some(exact_reason.clone()),
        })
        .unwrap();
    assert_eq!(exact_ab.dispatch.summary.as_deref(), Some(exact_reason.as_str()));

    // Closed run rejects worker_abandon.
    let task4 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 4".into(),
            spec: "Spec 4".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp4 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task4.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp4.id, 73);
    store.run_close(&run_id).unwrap();
    assert_eq!(
        store
            .worker_abandon(AbandonWorkerInput {
                dispatch_id: dsp4.id,
                reason: None,
            })
            .unwrap_err()
            .code(),
        "run_closed"
    );
}

#[test]
fn concurrent_hub_waiters_abort_with_consumer_fenced_on_abandon_and_pane_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(OrchHub::open(dir.path().join("concurrent_fencing.sqlite3")).unwrap());

    let (run_id, t2_id, dsp1_id, q_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Concurrent abandon + reuse".into(),
                coordinator_pane_id: Some(10),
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
            let dsp1 = store.dispatch_create(CreateDispatchInput {
                task_id: t1.id,
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run.id.clone(),
                dispatch_id: dsp1.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 40,
                tab_id: 2,
                space_id: "sp-40".into(),
                worktree_path: "/tmp/wt-40".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            let (q_id, _) = store.ask_prepare(AskQuestionInput {
                run_id: run.id.clone(),
                sender_dispatch_id: dsp1.id.clone(),
                caller_pane_id: Some(40),
                body: Some("blocked before abandon".into()),
                resume_message_id: None,
            })?;
            Ok((run.id, t2.id, dsp1.id, q_id))
        })
        .unwrap();

    // Part A: worker_abandon wakes blocked ask_blocking + check_blocking with consumer_fenced.
    let barrier = Arc::new(Barrier::new(3));
    let hub_a = Arc::clone(&hub);
    let run_a = run_id.clone();
    let d_a = dsp1_id.clone();
    let bar_a = Arc::clone(&barrier);
    let ask_waiter = thread::spawn(move || {
        bar_a.wait();
        hub_a.ask_blocking(
            AskQuestionInput {
                run_id: run_a,
                sender_dispatch_id: d_a,
                caller_pane_id: Some(40),
                body: None,
                resume_message_id: Some(q_id),
            },
            10_000,
        )
    });

    let hub_c = Arc::clone(&hub);
    let run_c = run_id.clone();
    let d_c = dsp1_id.clone();
    let bar_c = Arc::clone(&barrier);
    let check_waiter = thread::spawn(move || {
        bar_c.wait();
        hub_c.check_blocking(
            CheckMailboxInput {
                run_id: run_c,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(d_c),
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            10_000,
        )
    });

    barrier.wait();
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    while hub.notifier().active_waiters() < 2 && Instant::now() < deadline {
        thread::yield_now();
    }
    assert_eq!(hub.notifier().active_waiters(), 2);

    hub.write(|store| {
        store.worker_abandon(AbandonWorkerInput {
            dispatch_id: dsp1_id.clone(),
            reason: None,
        })
    })
    .unwrap();
    assert_eq!(ask_waiter.join().unwrap().unwrap_err().code(), "consumer_fenced");
    assert_eq!(
        check_waiter.join().unwrap().unwrap_err().code(),
        "consumer_fenced"
    );
    assert_eq!(hub.notifier().active_waiters(), 0);

    // Release pane 40, register normal dsp_prev on pane 40, settle normally (unfenced),
    // block dsp_prev in check_blocking, then register dsp_next on pane 40 -> wakes with consumer_fenced.
    hub.write(|store| store.worker_mark_released(&dsp1_id)).unwrap();
    let dsp_prev = hub
        .write(|store| {
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: t2_id.clone(),
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 40,
                tab_id: 2,
                space_id: "sp-40".into(),
                worktree_path: "/tmp/wt-40".into(),
                worktree_name: None,
                project_id: None,
                agent: "claude".into(),
            })?;
            store.worker_done(WorkerDoneInput {
                task_id: t2_id,
                dispatch_id: dsp.id.clone(),
                caller_pane_id: Some(40),
                outcome: DispatchStatus::Succeeded,
                summary: "normal settle".into(),
                files_modified: vec![],
                report_path: None,
            })?;
            store.worker_mark_released(&dsp.id)?;
            Ok(dsp.id)
        })
        .unwrap();

    let bar2 = Arc::new(Barrier::new(2));
    let hub_prev = Arc::clone(&hub);
    let run_prev = run_id.clone();
    let dsp_prev_w = dsp_prev;
    let bar2_w = Arc::clone(&bar2);
    let prev_waiter = thread::spawn(move || {
        bar2_w.wait();
        hub_prev.check_blocking(
            CheckMailboxInput {
                run_id: run_prev,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp_prev_w),
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            10_000,
        )
    });
    bar2.wait();
    let deadline2 = Instant::now() + std::time::Duration::from_secs(3);
    while hub.notifier().active_waiters() == 0 && Instant::now() < deadline2 {
        thread::yield_now();
    }
    assert_eq!(hub.notifier().active_waiters(), 1);

    hub.write(|store| {
        let t3 = store.task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "T3 reuse".into(),
            spec: "S3".into(),
            deps: vec![],
        })?;
        let dsp_next = store.dispatch_create(CreateDispatchInput {
            task_id: t3.id,
            ..Default::default()
        })?;
        store.worker_register(RegisterWorkerInput {
            run_id,
            dispatch_id: dsp_next.id,
            parent_pane_id: Some(10),
            pane_id: 40,
            tab_id: 2,
            space_id: "sp-40".into(),
            worktree_path: "/tmp/wt-40".into(),
            worktree_name: None,
            project_id: None,
            agent: "claude".into(),
        })?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        prev_waiter.join().unwrap().unwrap_err().code(),
        "consumer_fenced"
    );
    assert_eq!(hub.notifier().active_waiters(), 0);
}

#[test]
fn post_lease_expiry_retry_preserves_pending_post_gates_and_unlocks_downstream_dag() {
    let (mut store, run_id, task_a_id) = setup_run_and_task(Some(10));
    let task_b = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task B downstream".into(),
            spec: "Depends on A".into(),
            deps: vec![task_a_id.clone()],
        })
        .unwrap();
    let g_post = store
        .gate_create(CreateGateInput {
            run_id: None,
            task_id: task_a_id.clone(),
            stage: GateStage::PostCompletion,
            question: "Approve Task A?".into(),
            options: vec!["yes".into(), "no".into()],
        })
        .unwrap();

    let dsp1 = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: task_a_id.clone(),
                lease_ttl_ms: Some(20_000),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    register_worker_for(&mut store, &run_id, &dsp1.id, 50);

    let exp = dsp1.lease_expires_at_ms.unwrap();
    store.expire_dispatch_lease(&dsp1.id, exp).unwrap();
    let persisted_exp_worker = store.worker_get_by_dispatch(&dsp1.id).unwrap();
    assert!(persisted_exp_worker.retained);
    assert_eq!(persisted_exp_worker.abandoned_at_ms, Some(exp));
    assert_eq!(persisted_exp_worker.terminal_state, TerminalState::Live);
    assert_eq!(store.task_get(&task_a_id).unwrap().status, TaskStatus::Failed);
    let g_after_exp = store.gate_get(&g_post.id).unwrap();
    assert_eq!(g_after_exp.status, GateStatus::Pending);
    assert_eq!(g_after_exp.superseded_by_dispatch_id, None);
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task_b.id.clone(),
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "dependencies_pending"
    );

    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_a_id.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp2.attempt, 2);
    assert_eq!(dsp2.retry_of_dispatch_id.as_deref(), Some(dsp1.id.as_str()));
    assert_eq!(
        store.dispatch_get(&dsp2.id).unwrap().retry_of_dispatch_id.as_deref(),
        Some(dsp1.id.as_str())
    );

    // Unreleased lease-expired worker still owns pane 50 until released.
    assert_eq!(
        store
            .worker_register(RegisterWorkerInput {
                run_id: run_id.clone(),
                dispatch_id: dsp2.id.clone(),
                parent_pane_id: Some(10),
                pane_id: 50,
                tab_id: 2,
                space_id: "sp".into(),
                worktree_path: "/tmp".into(),
                worktree_name: None,
                project_id: None,
                agent: "codex".into(),
            })
            .unwrap_err()
            .code(),
        "invalid_transition"
    );

    let released_exp_w = store.worker_mark_released(&dsp1.id).unwrap();
    assert!(!released_exp_w.retained);
    assert!(!store.worker_get_by_dispatch(&dsp1.id).unwrap().retained);
    register_worker_for(&mut store, &run_id, &dsp2.id, 50);
    assert_eq!(
        store.verify_dispatch_not_fenced(&dsp1.id).unwrap_err().code(),
        "consumer_fenced"
    );

    let done = store
        .worker_done(WorkerDoneInput {
            task_id: task_a_id.clone(),
            dispatch_id: dsp2.id,
            caller_pane_id: Some(50),
            outcome: DispatchStatus::Succeeded,
            summary: "attempt 2 done".into(),
            files_modified: vec![],
            report_path: None,
        })
        .unwrap();
    assert_eq!(done.task.status, TaskStatus::InProgress);
    let pending_ids = done
        .message
        .metadata
        .unwrap()["pendingPostGateIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(pending_ids, vec![g_post.id.clone()]);
    assert_eq!(
        store
            .dispatch_create(CreateDispatchInput {
                task_id: task_b.id.clone(),
                ..Default::default()
            })
            .unwrap_err()
            .code(),
        "dependencies_pending"
    );

    let resolved = store
        .gate_resolve(ResolveGateInput {
            gate_id: g_post.id,
            status: GateStatus::Approved,
            resolution: "yes".into(),
            resolved_by_pane_id: Some(10),
        })
        .unwrap();
    assert_eq!(resolved.task.status, TaskStatus::Completed);

    let dsp_b = store
        .dispatch_create(CreateDispatchInput {
            task_id: task_b.id,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dsp_b.attempt, 1);
}

#[test]
fn worker_register_existing_pane_transfers_and_preserves_terminal_ownership() {
    let (mut store, run_id, task1_id) = setup_run_and_task(Some(10));
    let task2 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 2".into(),
            spec: "Spec 2".into(),
            deps: vec![],
        })
        .unwrap();
    let task3 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 3".into(),
            spec: "Spec 3".into(),
            deps: vec![],
        })
        .unwrap();
    let task4 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 4".into(),
            spec: "Spec 4".into(),
            deps: vec![],
        })
        .unwrap();

    // Live Worker A on separate pane 39 must keep owns_terminal=true across operations on panes 40/41.
    let task39 = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Task 39".into(),
            spec: "Spec 39".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp39 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task39.id,
            ..Default::default()
        })
        .unwrap();
    let w39 = register_worker_for(&mut store, &run_id, &dsp39.id, 39);
    assert!(w39.owns_terminal);

    // Case 1: Orchestration-owned pane (owns_terminal=true) reused twice transfers ownership cleanly.
    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task1_id,
            ..Default::default()
        })
        .unwrap();
    let w1 = register_worker_for(&mut store, &run_id, &dsp1.id, 40);
    assert!(w1.owns_terminal);
    assert!(!w1.retained);
    assert!(store.pane_has_non_released_worker(40).unwrap());

    store
        .dispatch_settle(&dsp1.id, DispatchStatus::Succeeded, Some("ok 1".into()), vec![], None)
        .unwrap();

    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task2.id,
            ..Default::default()
        })
        .unwrap();
    let w2 = store
        .worker_register_existing_pane(RegisterWorkerInput {
            run_id: run_id.clone(),
            dispatch_id: dsp2.id.clone(),
            parent_pane_id: Some(10),
            pane_id: 40,
            tab_id: 2,
            space_id: "sp-40".into(),
            worktree_path: "/tmp/wt-40".into(),
            worktree_name: Some("wt-40".into()),
            project_id: None,
            agent: "claude".into(),
        })
        .unwrap();
    assert!(w2.owns_terminal);
    assert!(!w2.retained);
    let w2_persisted = store.worker_get_by_dispatch(&dsp2.id).unwrap();
    assert!(w2_persisted.owns_terminal);
    assert!(!w2_persisted.retained);

    let w1_after = store.worker_get_by_dispatch(&dsp1.id).unwrap();
    assert_eq!(w1_after.terminal_state, TerminalState::Released);
    assert!(!w1_after.owns_terminal);
    assert!(!w1_after.retained);
    assert!(w1_after.released_at_ms.is_some());

    // Case 2: Pre-existing user pane (zero prior owned rows) sets owns_terminal=false, retained=true across reuses.
    let u1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task3.id,
            ..Default::default()
        })
        .unwrap();
    let uw1 = store
        .worker_register_existing_pane(RegisterWorkerInput {
            run_id: run_id.clone(),
            dispatch_id: u1.id.clone(),
            parent_pane_id: Some(10),
            pane_id: 77,
            tab_id: 3,
            space_id: "sp-77".into(),
            worktree_path: "/tmp/wt-77".into(),
            worktree_name: None,
            project_id: None,
            agent: "codex".into(),
        })
        .unwrap();
    assert!(!uw1.owns_terminal);
    assert!(uw1.retained);
    let uw1_persisted = store.worker_get_by_dispatch(&u1.id).unwrap();
    assert!(!uw1_persisted.owns_terminal);
    assert!(uw1_persisted.retained);

    store
        .dispatch_settle(&u1.id, DispatchStatus::Succeeded, Some("u1 ok".into()), vec![], None)
        .unwrap();
    let u2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task4.id,
            ..Default::default()
        })
        .unwrap();
    let uw2 = store
        .worker_register_existing_pane(RegisterWorkerInput {
            run_id: run_id.clone(),
            dispatch_id: u2.id.clone(),
            parent_pane_id: Some(10),
            pane_id: 77,
            tab_id: 3,
            space_id: "sp-77".into(),
            worktree_path: "/tmp/wt-77".into(),
            worktree_name: None,
            project_id: None,
            agent: "codex".into(),
        })
        .unwrap();
    assert!(!uw2.owns_terminal);
    assert!(uw2.retained);
    let uw2_persisted = store.worker_get_by_dispatch(&u2.id).unwrap();
    assert!(!uw2_persisted.owns_terminal);
    assert!(uw2_persisted.retained);
    let uw1_after = store.worker_get_by_dispatch(&u1.id).unwrap();
    assert_eq!(uw1_after.terminal_state, TerminalState::Released);
    assert!(!uw1_after.owns_terminal);
    assert!(!uw1_after.retained);
    assert!(uw1_after.released_at_ms.is_some());

    // Case 3: Closed/released pane ID reused later (no prior non-released owned row) behaves as unowned user pane.
    store
        .dispatch_settle(&dsp2.id, DispatchStatus::Succeeded, Some("ok 2".into()), vec![], None)
        .unwrap();
    store.worker_mark_released(&dsp2.id).unwrap();
    assert!(!store.pane_has_non_released_worker(40).unwrap());

    let recycled_task = store
        .task_create(CreateTaskInput {
            run_id: run_id.clone(),
            title: "Recycled".into(),
            spec: "Recycled pane".into(),
            deps: vec![],
        })
        .unwrap();
    let d_recycled = store
        .dispatch_create(CreateDispatchInput {
            task_id: recycled_task.id,
            ..Default::default()
        })
        .unwrap();
    let w_recycled = store
        .worker_register_existing_pane(RegisterWorkerInput {
            run_id: run_id.clone(),
            dispatch_id: d_recycled.id.clone(),
            parent_pane_id: Some(10),
            pane_id: 40,
            tab_id: 2,
            space_id: "sp-40".into(),
            worktree_path: "/tmp/wt-40".into(),
            worktree_name: None,
            project_id: None,
            agent: "claude".into(),
        })
        .unwrap();
    assert!(!w_recycled.owns_terminal);
    assert!(w_recycled.retained);
    let w_recycled_persisted = store.worker_get_by_dispatch(&d_recycled.id).unwrap();
    assert!(!w_recycled_persisted.owns_terminal);
    assert!(w_recycled_persisted.retained);

    // pane_has_non_released_worker stays true across run_close until worker_mark_released clears it.
    store
        .dispatch_settle(&u2.id, DispatchStatus::Succeeded, Some("u2 ok".into()), vec![], None)
        .unwrap();
    store
        .dispatch_settle(&d_recycled.id, DispatchStatus::Succeeded, Some("rec ok".into()), vec![], None)
        .unwrap();
    store.run_close(&run_id).unwrap();
    assert!(store.pane_has_non_released_worker(40).unwrap());
    store.worker_mark_released(&d_recycled.id).unwrap();
    assert!(!store.pane_has_non_released_worker(40).unwrap());

    // Case 4: Stale non-released row on recycled pane disowned by fresh worker_register does not block newer owner release.
    assert_eq!(
        store.pane_has_blocking_worker_for_release(41, "  ").unwrap_err().code(),
        "invalid_params"
    );
    assert_eq!(
        store
            .pane_has_blocking_worker_for_release(41, "dsp_missing")
            .unwrap_err()
            .code(),
        "worker_not_found"
    );

    let r_stale = store
        .run_create(CreateRunInput {
            objective: "Stale closed run".into(),
            coordinator_pane_id: Some(12),
        })
        .unwrap();
    let t_stale = store
        .task_create(CreateTaskInput {
            run_id: r_stale.id.clone(),
            title: "Stale".into(),
            spec: "Stale".into(),
            deps: vec![],
        })
        .unwrap();
    let d_stale = store
        .dispatch_create(CreateDispatchInput {
            task_id: t_stale.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &r_stale.id, &d_stale.id, 41);
    store.run_close(&r_stale.id).unwrap();

    let r_open = store
        .run_create(CreateRunInput {
            objective: "Fresh owner run".into(),
            coordinator_pane_id: Some(13),
        })
        .unwrap();
    let t_owner = store
        .task_create(CreateTaskInput {
            run_id: r_open.id.clone(),
            title: "Owner".into(),
            spec: "Owner".into(),
            deps: vec![],
        })
        .unwrap();
    let d_owner = store
        .dispatch_create(CreateDispatchInput {
            task_id: t_owner.id,
            ..Default::default()
        })
        .unwrap();
    let w_owner = register_worker_for(&mut store, &r_open.id, &d_owner.id, 41);
    assert!(w_owner.owns_terminal);
    assert!(!store.worker_get_by_dispatch(&d_stale.id).unwrap().owns_terminal);
    assert_eq!(
        store.worker_get_by_dispatch(&d_stale.id).unwrap().terminal_state,
        TerminalState::Live
    );
    assert!(store.pane_has_blocking_worker_for_release(41, &d_stale.id).unwrap());
    // Self-check before release ignores own row (w.dispatch_id != ?2) and ignores live worker on pane 39 (w.pane_id = ?1).
    assert!(!store.pane_has_blocking_worker_for_release(41, &d_owner.id).unwrap());

    store
        .dispatch_settle(&d_owner.id, DispatchStatus::Succeeded, Some("owner ok".into()), vec![], None)
        .unwrap();
    let rel_owner = store.worker_mark_released(&d_owner.id).unwrap();
    assert!(rel_owner.owns_terminal);
    assert!(store.pane_has_non_released_worker(41).unwrap());
    assert!(!store.pane_has_blocking_worker_for_release(41, &d_owner.id).unwrap());
    // Pane 39 worker still retains owns_terminal=true across fresh registrations on other panes.
    assert!(store.worker_get_by_dispatch(&dsp39.id).unwrap().owns_terminal);

    // Case 5: Isolate each OR disjunct in pane_has_blocking_worker_for_release independently.
    // Disjunct 1 alone: newer rowid non-released settled row with owns_terminal=0 in a closed run.
    let r_d1 = store
        .run_create(CreateRunInput {
            objective: "Disjunct 1".into(),
            coordinator_pane_id: Some(14),
        })
        .unwrap();
    let t42a = store.task_create(CreateTaskInput { run_id: r_d1.id.clone(), title: "42a".into(), spec: "S".into(), deps: vec![] }).unwrap();
    let t42b = store.task_create(CreateTaskInput { run_id: r_d1.id.clone(), title: "42b".into(), spec: "S".into(), deps: vec![] }).unwrap();
    let d42a = store.dispatch_create(CreateDispatchInput { task_id: t42a.id, ..Default::default() }).unwrap();
    register_worker_for(&mut store, &r_d1.id, &d42a.id, 42);
    store.dispatch_settle(&d42a.id, DispatchStatus::Succeeded, Some("a".into()), vec![], None).unwrap();
    let d42b = store.dispatch_create(CreateDispatchInput { task_id: t42b.id, ..Default::default() }).unwrap();
    register_worker_for(&mut store, &r_d1.id, &d42b.id, 42);
    store.dispatch_settle(&d42b.id, DispatchStatus::Succeeded, Some("b".into()), vec![], None).unwrap();
    store.run_close(&r_d1.id).unwrap();
    store.conn().execute("UPDATE workers SET owns_terminal = 0 WHERE dispatch_id = ?1", [&d42b.id]).unwrap();
    assert!(store.pane_has_blocking_worker_for_release(42, &d42a.id).unwrap());

    // Disjunct 2 alone: active dispatch in open run with rowid < current and owns_terminal=0.
    let t43a = store.task_create(CreateTaskInput { run_id: r_open.id.clone(), title: "43a".into(), spec: "S".into(), deps: vec![] }).unwrap();
    let t43b = store.task_create(CreateTaskInput { run_id: r_open.id.clone(), title: "43b".into(), spec: "S".into(), deps: vec![] }).unwrap();
    let d43a = store.dispatch_create(CreateDispatchInput { task_id: t43a.id, ..Default::default() }).unwrap();
    register_worker_for(&mut store, &r_open.id, &d43a.id, 43);
    store.dispatch_settle(&d43a.id, DispatchStatus::Succeeded, Some("a".into()), vec![], None).unwrap();
    let d43b = store.dispatch_create(CreateDispatchInput { task_id: t43b.id, ..Default::default() }).unwrap();
    register_worker_for(&mut store, &r_open.id, &d43b.id, 43);
    store.dispatch_settle(&d43b.id, DispatchStatus::Succeeded, Some("b".into()), vec![], None).unwrap();
    store.conn().execute("UPDATE dispatches SET status = 'active', settled_at_ms = NULL WHERE id = ?1", [&d43a.id]).unwrap();
    assert!(store.pane_has_blocking_worker_for_release(43, &d43b.id).unwrap());

    // Disjunct 3 alone: older rowid settled/closed row with owns_terminal=1 and terminal_state != released.
    let r_d3 = store.run_create(CreateRunInput { objective: "Disjunct 3".into(), coordinator_pane_id: Some(15) }).unwrap();
    let t44_1 = store.task_create(CreateTaskInput { run_id: r_d3.id.clone(), title: "44_1".into(), spec: "S".into(), deps: vec![] }).unwrap();
    let t44_2 = store.task_create(CreateTaskInput { run_id: r_d3.id.clone(), title: "44_2".into(), spec: "S".into(), deps: vec![] }).unwrap();
    let d44_1 = store.dispatch_create(CreateDispatchInput { task_id: t44_1.id, ..Default::default() }).unwrap();
    register_worker_for(&mut store, &r_d3.id, &d44_1.id, 44);
    store.dispatch_settle(&d44_1.id, DispatchStatus::Succeeded, Some("1".into()), vec![], None).unwrap();
    let d44_2 = store.dispatch_create(CreateDispatchInput { task_id: t44_2.id, ..Default::default() }).unwrap();
    register_worker_for(&mut store, &r_d3.id, &d44_2.id, 44);
    store.dispatch_settle(&d44_2.id, DispatchStatus::Succeeded, Some("2".into()), vec![], None).unwrap();
    store.run_close(&r_d3.id).unwrap();
    store.conn().execute("UPDATE workers SET owns_terminal = 1 WHERE dispatch_id = ?1", [&d44_1.id]).unwrap();
    assert!(store.pane_has_blocking_worker_for_release(44, &d44_2.id).unwrap());
}

#[test]
fn pane_reusability_and_caller_pane_fencing_checks() {
    let (mut store, run1_id, t1_id) = setup_run_and_task(Some(10));
    let t2 = store
        .task_create(CreateTaskInput {
            run_id: run1_id.clone(),
            title: "T2".into(),
            spec: "S2".into(),
            deps: vec![],
        })
        .unwrap();
    let t3 = store
        .task_create(CreateTaskInput {
            run_id: run1_id.clone(),
            title: "T3".into(),
            spec: "S3".into(),
            deps: vec![],
        })
        .unwrap();

    // Coordinator pane fails with wrong_terminal; unbound pane passes.
    assert_eq!(
        store.verify_pane_reusable_for_worker(10).unwrap_err().code(),
        "wrong_terminal"
    );
    store.verify_pane_reusable_for_worker(88).unwrap();
    store.check_caller_pane_not_fenced(88, None).unwrap();

    // Active worker pane fails with dispatch_active.
    let d1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: t1_id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run1_id, &d1.id, 88);
    assert_eq!(
        store.verify_pane_reusable_for_worker(88).unwrap_err().code(),
        "dispatch_active"
    );

    // Abandoned unreleased worker pane fails with invalid_transition, and caller-pane check reports consumer_fenced.
    store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: d1.id.clone(),
            reason: Some("hung".into()),
        })
        .unwrap();
    assert_eq!(
        store.verify_pane_reusable_for_worker(88).unwrap_err().code(),
        "invalid_transition"
    );
    assert_eq!(
        store.check_caller_pane_not_fenced(88, None).unwrap_err().code(),
        "consumer_fenced"
    );
    assert_eq!(
        store.check_caller_pane_not_fenced(88, Some(&run1_id)).unwrap_err().code(),
        "consumer_fenced"
    );

    store.worker_mark_released(&d1.id).unwrap();
    store.verify_pane_reusable_for_worker(88).unwrap();

    // Normal settled worker is NOT fenced and pane IS reusable.
    let d2 = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: t2.id,
                lease_ttl_ms: Some(15_000),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    register_worker_for(&mut store, &run1_id, &d2.id, 89);
    store
        .dispatch_settle(&d2.id, DispatchStatus::Succeeded, Some("done".into()), vec![], None)
        .unwrap();
    store.verify_pane_reusable_for_worker(89).unwrap();
    store.check_caller_pane_not_fenced(89, None).unwrap();

    // Lease-expired worker fences caller pane even when settled.
    let d3 = store
        .dispatch_create_at(
            CreateDispatchInput {
                task_id: t3.id,
                lease_ttl_ms: Some(15_000),
                ..Default::default()
            },
            1_000,
        )
        .unwrap();
    register_worker_for(&mut store, &run1_id, &d3.id, 90);
    store.expire_dispatch_lease(&d3.id, 16_000).unwrap();
    assert_eq!(
        store.verify_pane_reusable_for_worker(90).unwrap_err().code(),
        "invalid_transition"
    );
    assert_eq!(
        store.check_caller_pane_not_fenced(90, None).unwrap_err().code(),
        "consumer_fenced"
    );
    store.worker_mark_released(&d3.id).unwrap();

    // Cross-run supersession: pane 89 moves to run2, so querying run1 fences pane 89 cleanly.
    let run2 = store
        .run_create(CreateRunInput {
            objective: "Run 2".into(),
            coordinator_pane_id: Some(11),
        })
        .unwrap();
    let r2_task = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "R2".into(),
            spec: "R2".into(),
            deps: vec![],
        })
        .unwrap();
    let d_r2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: r2_task.id,
            ..Default::default()
        })
        .unwrap();
    store
        .worker_register_existing_pane(RegisterWorkerInput {
            run_id: run2.id.clone(),
            dispatch_id: d_r2.id.clone(),
            parent_pane_id: Some(11),
            pane_id: 89,
            tab_id: 2,
            space_id: "sp-89".into(),
            worktree_path: "/tmp/wt-89".into(),
            worktree_name: None,
            project_id: None,
            agent: "codex".into(),
        })
        .unwrap();
    assert_eq!(
        store.check_caller_pane_not_fenced(89, Some(&run1_id)).unwrap_err().code(),
        "consumer_fenced"
    );
    store.check_caller_pane_not_fenced(89, Some(&run2.id)).unwrap();
    store.check_caller_pane_not_fenced(89, None).unwrap();

    // Closing run1 clears implicit None lookup for closed-run fenced workers, while explicit run1 stays fenced.
    store
        .dispatch_settle(&d_r2.id, DispatchStatus::Succeeded, Some("r2".into()), vec![], None)
        .unwrap();
    store.run_close(&run1_id).unwrap();
    store.check_caller_pane_not_fenced(90, None).unwrap();
    assert_eq!(
        store.check_caller_pane_not_fenced(90, Some(&run1_id)).unwrap_err().code(),
        "consumer_fenced"
    );

    // Closed-run unreleased abandoned worker does NOT block verify_pane_reusable_for_worker (`AND r.status = 'open'`).
    let r_ab_close = store
        .run_create(CreateRunInput {
            objective: "Closed abandoned pane".into(),
            coordinator_pane_id: Some(16),
        })
        .unwrap();
    let t_ab_close = store
        .task_create(CreateTaskInput {
            run_id: r_ab_close.id.clone(),
            title: "Ab close".into(),
            spec: "S".into(),
            deps: vec![],
        })
        .unwrap();
    let d_ab_close = store
        .dispatch_create(CreateDispatchInput {
            task_id: t_ab_close.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &r_ab_close.id, &d_ab_close.id, 91);
    store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: d_ab_close.id,
            reason: Some("hung before close".into()),
        })
        .unwrap();
    assert_eq!(
        store.verify_pane_reusable_for_worker(91).unwrap_err().code(),
        "invalid_transition"
    );
    store.run_close(&r_ab_close.id).unwrap();
    store.verify_pane_reusable_for_worker(91).unwrap();

    // Multiple workers on same (pane_id, run_id): older abandoned, newer normally settled -> check_caller_pane_not_fenced picks newest (`ORDER BY rowid DESC`).
    let t92a = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "92a".into(),
            spec: "S".into(),
            deps: vec![],
        })
        .unwrap();
    let t92b = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "92b".into(),
            spec: "S".into(),
            deps: vec![],
        })
        .unwrap();
    let d92a = store
        .dispatch_create(CreateDispatchInput {
            task_id: t92a.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run2.id, &d92a.id, 92);
    store
        .worker_abandon(AbandonWorkerInput {
            dispatch_id: d92a.id.clone(),
            reason: Some("first abandoned".into()),
        })
        .unwrap();
    store.worker_mark_released(&d92a.id).unwrap();

    let d92b = store
        .dispatch_create(CreateDispatchInput {
            task_id: t92b.id,
            ..Default::default()
        })
        .unwrap();
    register_worker_for(&mut store, &run2.id, &d92b.id, 92);
    store
        .dispatch_settle(&d92b.id, DispatchStatus::Succeeded, Some("second ok".into()), vec![], None)
        .unwrap();
    store.check_caller_pane_not_fenced(92, Some(&run2.id)).unwrap();
}
