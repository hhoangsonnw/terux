use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::OrchError;
use crate::hub::OrchHub;
use crate::model::{
    AskQuestionInput, AskStatus, CheckMailboxInput, CreateDispatchInput, CreateRunInput,
    CreateTaskInput, DispatchStatus, MAX_MESSAGE_BODY_BYTES, MessageType, RecipientRole,
    RegisterWorkerInput, ReplyMessageInput, RunStatus, SendMessageInput, SenderRole, TaskStatus,
    TerminalState, WorkerDoneInput,
};

#[test]
fn send_validates_types_bounds_and_recipients() {
    let mut store = crate::Store::open_in_memory().unwrap();
    let run1 = store
        .run_create(CreateRunInput {
            objective: "Validation".into(),
            coordinator_pane_id: Some(10),
        })
        .unwrap();
    let run2 = store
        .run_create(CreateRunInput {
            objective: "Other".into(),
            coordinator_pane_id: Some(20),
        })
        .unwrap();
    let task1 = store
        .task_create(CreateTaskInput {
            run_id: run1.id.clone(),
            title: "T1".into(),
            spec: "Spec 1".into(),
            deps: vec![],
        })
        .unwrap();
    let task2 = store
        .task_create(CreateTaskInput {
            run_id: run2.id.clone(),
            title: "T2".into(),
            spec: "Spec 2".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp1 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task1.id,
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    let dsp2 = store
        .dispatch_create(CreateDispatchInput {
            task_id: task2.id,
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();

    assert_eq!(MessageType::parse("bogus").unwrap_err().code(), "invalid_params");

    // Empty and oversized body rejected
    assert_eq!(
        store
            .message_send(SendMessageInput {
                run_id: run1.id.clone(),
                sender_role: SenderRole::Coordinator,
                sender_dispatch_id: None,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp1.id.clone()),
                msg_type: MessageType::Note,
                body: "   ".into(),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );
    assert_eq!(
        store
            .message_send(SendMessageInput {
                run_id: run1.id.clone(),
                sender_role: SenderRole::Coordinator,
                sender_dispatch_id: None,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp1.id.clone()),
                msg_type: MessageType::Note,
                body: "a".repeat(MAX_MESSAGE_BODY_BYTES + 1),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    // Worker recipient must belong to the same run
    assert_eq!(
        store
            .message_send(SendMessageInput {
                run_id: run1.id.clone(),
                sender_role: SenderRole::Coordinator,
                sender_dispatch_id: None,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(dsp2.id),
                msg_type: MessageType::Note,
                body: "cross run".into(),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    // Coordinator cannot supply recipient_dispatch_id
    assert_eq!(
        store
            .message_send(SendMessageInput {
                run_id: run1.id.clone(),
                sender_role: SenderRole::Worker,
                sender_dispatch_id: Some(dsp1.id),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: Some("dsp_extra".into()),
                msg_type: MessageType::Escalation,
                body: "bad".into(),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err()
            .code(),
        "invalid_params"
    );

    // Closed run rejects send
    store.run_close(&run1.id).unwrap();
    assert_eq!(
        store
            .message_send(SendMessageInput {
                run_id: run1.id,
                sender_role: SenderRole::System,
                sender_dispatch_id: None,
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::Note,
                body: "late".into(),
                reply_to_message_id: None,
                metadata: None,
            })
            .unwrap_err()
            .code(),
        "run_closed"
    );
}

#[test]
fn check_replays_fifo_batch_until_acked_and_separates_later_messages() {
    let mut store = crate::Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "FIFO".into(),
            coordinator_pane_id: Some(1),
        })
        .unwrap();
    let task = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "W".into(),
            spec: "S".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: task.id,
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();

    // Two messages sent to coordinator before first check
    let m1 = store
        .message_send(SendMessageInput {
            run_id: run.id.clone(),
            sender_role: SenderRole::Worker,
            sender_dispatch_id: Some(dsp.id.clone()),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Note,
            body: "note 1".into(),
            reply_to_message_id: None,
            metadata: None,
        })
        .unwrap();
    let m2 = store
        .message_send(SendMessageInput {
            run_id: run.id.clone(),
            sender_role: SenderRole::Worker,
            sender_dispatch_id: Some(dsp.id.clone()),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Escalation,
            body: "esc 1".into(),
            reply_to_message_id: None,
            metadata: None,
        })
        .unwrap();

    // Filter only escalation on first check; note stays undelivered
    let batch_esc = store
        .message_check(CheckMailboxInput {
            run_id: run.id.clone(),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            ack_delivery_id: None,
            types: vec![MessageType::Escalation],
        })
        .unwrap();
    let dlv_esc = batch_esc.delivery_id.clone().unwrap();
    assert_eq!(batch_esc.messages.len(), 1);
    assert_eq!(batch_esc.messages[0].id, m2.id);

    // Send m3 while dlv_esc is still unacked
    let m3 = store
        .message_send(SendMessageInput {
            run_id: run.id.clone(),
            sender_role: SenderRole::Worker,
            sender_dispatch_id: Some(dsp.id),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Escalation,
            body: "esc 2".into(),
            reply_to_message_id: None,
            metadata: None,
        })
        .unwrap();

    // Re-checking without ack replays dlv_esc verbatim (does NOT mix in m1 or m3)
    let replay = store
        .message_check(CheckMailboxInput {
            run_id: run.id.clone(),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            ack_delivery_id: None,
            types: vec![],
        })
        .unwrap();
    assert_eq!(replay.delivery_id.as_deref(), Some(dlv_esc.as_str()));
    assert_eq!(replay.messages.len(), 1);
    assert_eq!(replay.messages[0].id, m2.id);

    // Acking wrong delivery fails
    assert_eq!(
        store
            .message_check(CheckMailboxInput {
                run_id: run.id.clone(),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: Some("dlv_wrong".into()),
                types: vec![],
            })
            .unwrap_err()
            .code(),
        "delivery_not_found"
    );

    // Acking dlv_esc returns next batch [m1, m3] in seq order
    let batch2 = store
        .message_check(CheckMailboxInput {
            run_id: run.id.clone(),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            ack_delivery_id: Some(dlv_esc.clone()),
            types: vec![],
        })
        .unwrap();
    let dlv2 = batch2.delivery_id.unwrap();
    assert_ne!(dlv2, dlv_esc);
    assert_eq!(
        batch2
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec![m1.id.as_str(), m3.id.as_str()]
    );

    // Acking batch2 drains inbox
    let empty = store
        .message_check(CheckMailboxInput {
            run_id: run.id,
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            ack_delivery_id: Some(dlv2),
            types: vec![],
        })
        .unwrap();
    assert_eq!(empty.delivery_id, None);
    assert!(empty.messages.is_empty());
}

#[test]
fn ask_and_reply_round_trip_with_timeout_and_resume() {
    let hub = Arc::new(OrchHub::open_in_memory().unwrap());
    let (run_id, dsp_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Ask/reply".into(),
                coordinator_pane_id: Some(50),
            })?;
            let task = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Ask question".into(),
                spec: "Confirm choice".into(),
                deps: vec![],
            })?;
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: task.id,
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run.id.clone(),
                dispatch_id: dsp.id.clone(),
                parent_pane_id: Some(50),
                pane_id: 51,
                tab_id: 2,
                space_id: "sp-1".into(),
                worktree_path: "/tmp/wt".into(),
                worktree_name: Some("wt".into()),
                project_id: None,
                agent: "claude".into(),
            })?;
            Ok((run.id, dsp.id))
        })
        .unwrap();

    // Ask from wrong pane fails with wrong_terminal
    let wrong = hub
        .ask_blocking(
            AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: dsp_id.clone(),
                caller_pane_id: Some(99),
                body: Some("Wrong terminal".into()),
                resume_message_id: None,
            },
            10,
        )
        .unwrap_err();
    assert_eq!(wrong.code(), "wrong_terminal");

    // Short timeout returns Pending with a messageId
    let timed_out = hub
        .ask_blocking(
            AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: dsp_id.clone(),
                caller_pane_id: Some(51),
                body: Some("Use postgres or sqlite?".into()),
                resume_message_id: None,
            },
            15,
        )
        .unwrap();
    assert_eq!(timed_out.status, AskStatus::Pending);
    assert!(timed_out.reply.is_none());
    let question_id = timed_out.message_id;

    // Reply rejects non-coordinator pane
    assert_eq!(
        hub.write(|store| {
            store.message_reply(ReplyMessageInput {
                message_id: question_id.clone(),
                body: "nope".into(),
                coordinator_pane_id: Some(51),
            })
        })
        .unwrap_err()
        .code(),
        "wrong_terminal"
    );

    // Worker resumes waiting while coordinator replies asynchronously
    let hub_coord = Arc::clone(&hub);
    let qid_coord = question_id.clone();
    let replier = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        hub_coord
            .write(|store| {
                store.message_reply(ReplyMessageInput {
                    message_id: qid_coord,
                    body: "Use sqlite WAL".into(),
                    coordinator_pane_id: Some(50),
                })
            })
            .unwrap()
    });

    let answered = hub
        .ask_blocking(
            AskQuestionInput {
                run_id,
                sender_dispatch_id: dsp_id.clone(),
                caller_pane_id: Some(51),
                body: None,
                resume_message_id: Some(question_id.clone()),
            },
            2_000,
        )
        .unwrap();
    let reply_msg = replier.join().unwrap();
    assert_eq!(answered.status, AskStatus::Answered);
    assert_eq!(answered.message_id, question_id);
    assert_eq!(answered.reply.as_ref().unwrap().id, reply_msg.id);
    assert_eq!(answered.reply.as_ref().unwrap().body, "Use sqlite WAL");
    assert_eq!(
        answered
            .reply
            .as_ref()
            .unwrap()
            .recipient_dispatch_id
            .as_deref(),
        Some(dsp_id.as_str())
    );
}

#[test]
fn worker_done_settles_atomically_enforces_pane_and_blocks_duplicate() {
    let mut store = crate::Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "Settle worker".into(),
            coordinator_pane_id: Some(1),
        })
        .unwrap();
    let task = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Build".into(),
            spec: "Compile".into(),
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
    store
        .worker_register(RegisterWorkerInput {
            run_id: run.id.clone(),
            dispatch_id: dsp.id.clone(),
            parent_pane_id: Some(1),
            pane_id: 22,
            tab_id: 9,
            space_id: "sp-2".into(),
            worktree_path: "/tmp/wt2".into(),
            worktree_name: Some("wt2".into()),
            project_id: None,
            agent: "codex".into(),
        })
        .unwrap();

    // Release blocked while dispatch is active
    assert_eq!(
        store.worker_mark_released(&dsp.id).unwrap_err().code(),
        "dispatch_not_settled"
    );

    // worker_done from wrong pane rejected
    assert_eq!(
        store
            .worker_done(WorkerDoneInput {
                task_id: task.id.clone(),
                dispatch_id: dsp.id.clone(),
                caller_pane_id: Some(99),
                outcome: DispatchStatus::Succeeded,
                summary: "Done".into(),
                files_modified: vec![],
                report_path: None,
            })
            .unwrap_err()
            .code(),
        "wrong_terminal"
    );

    // worker_done from pane 22 succeeds atomically
    let done = store
        .worker_done(WorkerDoneInput {
            task_id: task.id.clone(),
            dispatch_id: dsp.id.clone(),
            caller_pane_id: Some(22),
            outcome: DispatchStatus::Succeeded,
            summary: "Compiled cleanly with tests passing.".into(),
            files_modified: vec!["src/lib.rs".into()],
            report_path: Some("report.md".into()),
        })
        .unwrap();
    assert_eq!(done.dispatch.status, DispatchStatus::Succeeded);
    assert_eq!(done.task.status, TaskStatus::Completed);
    assert_eq!(done.message.msg_type, MessageType::WorkerDone);
    assert_eq!(done.message.recipient_role, RecipientRole::Coordinator);

    // Second worker_done rejected
    assert_eq!(
        store
            .worker_done(WorkerDoneInput {
                task_id: task.id,
                dispatch_id: dsp.id.clone(),
                caller_pane_id: Some(22),
                outcome: DispatchStatus::Succeeded,
                summary: "Duplicate".into(),
                files_modified: vec![],
                report_path: None,
            })
            .unwrap_err()
            .code(),
        "already_settled"
    );

    // Now worker can be released cleanly
    let released = store.worker_mark_released(&dsp.id).unwrap();
    assert_eq!(released.terminal_state, TerminalState::Released);
    assert!(released.released_at_ms.is_some());
    assert!(store.worker_list_non_released().unwrap().is_empty());
}

#[test]
fn notifier_wakes_multiple_waiters_and_enforces_waiter_cap() {
    let store = crate::Store::open_in_memory().unwrap();
    let hub = Arc::new(OrchHub::with_max_waiters(store, 2));
    let (run_id, d1, d2) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Waiter cap".into(),
                coordinator_pane_id: Some(1),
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
            let d1 = store.dispatch_create(CreateDispatchInput {
                task_id: t1.id,
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            let d2 = store.dispatch_create(CreateDispatchInput {
                task_id: t2.id,
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            Ok((run.id, d1.id, d2.id))
        })
        .unwrap();

    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for dsp in [d1.clone(), d2.clone()] {
        let h = Arc::clone(&hub);
        let r = run_id.clone();
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            h.check_blocking(
                CheckMailboxInput {
                    run_id: r,
                    recipient_role: RecipientRole::Worker,
                    recipient_dispatch_id: Some(dsp),
                    ack_delivery_id: None,
                    types: vec![],
                },
                true,
                3_000,
            )
        }));
    }

    barrier.wait();
    // Wait until both threads register as active waiters
    let wait_start = Instant::now();
    while hub.notifier().active_waiters() < 2 {
        assert!(wait_start.elapsed() < Duration::from_secs(2));
        thread::sleep(Duration::from_millis(5));
    }

    // 3rd waiter exceeds cap=2 and fails immediately with TooManyWaiters
    let cap_err = hub
        .check_blocking(
            CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            1_000,
        )
        .unwrap_err();
    assert_eq!(cap_err, OrchError::TooManyWaiters { max: 2 });
    assert_eq!(cap_err.code(), "too_many_waiters");

    // Wake both worker waiters by sending one note to each
    hub.write(|store| {
        store.message_send(SendMessageInput {
            run_id: run_id.clone(),
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Worker,
            recipient_dispatch_id: Some(d1),
            msg_type: MessageType::Note,
            body: "go 1".into(),
            reply_to_message_id: None,
            metadata: None,
        })?;
        store.message_send(SendMessageInput {
            run_id,
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Worker,
            recipient_dispatch_id: Some(d2),
            msg_type: MessageType::Note,
            body: "go 2".into(),
            reply_to_message_id: None,
            metadata: None,
        })?;
        Ok(())
    })
    .unwrap();

    for handle in handles {
        let res = handle.join().unwrap().unwrap();
        assert!(!res.timed_out);
        assert_eq!(res.messages.len(), 1);
    }
    assert_eq!(hub.notifier().active_waiters(), 0);
}

#[test]
fn coordinator_and_two_workers_end_to_end_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("roundtrip.sqlite3");
    let hub = Arc::new(OrchHub::open(&db_path).unwrap());

    let (run_id, t1_id, d1_id, t2_id, d2_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Implement backend and tests in parallel".into(),
                coordinator_pane_id: Some(100),
            })?;
            let t1 = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Worker A".into(),
                spec: "Write module A and report".into(),
                deps: vec![],
            })?;
            let t2 = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "Worker B".into(),
                spec: "Write module B and report".into(),
                deps: vec![],
            })?;
            let d1 = store.dispatch_create(CreateDispatchInput {
                task_id: t1.id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            let d2 = store.dispatch_create(CreateDispatchInput {
                task_id: t2.id.clone(),
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run.id.clone(),
                dispatch_id: d1.id.clone(),
                parent_pane_id: Some(100),
                pane_id: 101,
                tab_id: 10,
                space_id: "sp-a".into(),
                worktree_path: "/tmp/wt-a".into(),
                worktree_name: Some("wt-a".into()),
                project_id: Some("proj_1".into()),
                agent: "claude".into(),
            })?;
            store.worker_register(RegisterWorkerInput {
                run_id: run.id.clone(),
                dispatch_id: d2.id.clone(),
                parent_pane_id: Some(100),
                pane_id: 102,
                tab_id: 11,
                space_id: "sp-b".into(),
                worktree_path: "/tmp/wt-b".into(),
                worktree_name: Some("wt-b".into()),
                project_id: Some("proj_1".into()),
                agent: "codex".into(),
            })?;
            Ok((run.id, t1.id, d1.id, t2.id, d2.id))
        })
        .unwrap();

    // Worker 1 asks a blocking question, receives coordinator's reply, checks notes, and finishes.
    let hub_w1 = Arc::clone(&hub);
    let r_w1 = run_id.clone();
    let t_w1 = t1_id.clone();
    let d_w1 = d1_id.clone();
    let w1 = thread::spawn(move || {
        let answer = hub_w1
            .ask_blocking(
                AskQuestionInput {
                    run_id: r_w1.clone(),
                    sender_dispatch_id: d_w1.clone(),
                    caller_pane_id: Some(101),
                    body: Some("Target schema version?".into()),
                    resume_message_id: None,
                },
                5_000,
            )
            .unwrap();
        assert_eq!(answer.status, AskStatus::Answered);
        assert_eq!(answer.reply.unwrap().body, "Use v1");

        let done = hub_w1
            .write(|store| {
                store.worker_done(WorkerDoneInput {
                    task_id: t_w1,
                    dispatch_id: d_w1,
                    caller_pane_id: Some(101),
                    outcome: DispatchStatus::Succeeded,
                    summary: "Worker A completed with schema v1.".into(),
                    files_modified: vec!["src/a.rs".into()],
                    report_path: None,
                })
            })
            .unwrap();
        assert_eq!(done.dispatch.status, DispatchStatus::Succeeded);
    });

    // Worker 2 sends a progress note, waits for coordinator's ack/note or proceeds, then finishes.
    let hub_w2 = Arc::clone(&hub);
    let r_w2 = run_id.clone();
    let t_w2 = t2_id.clone();
    let d_w2 = d2_id.clone();
    let w2 = thread::spawn(move || {
        let follow = hub_w2
            .check_blocking(
                CheckMailboxInput {
                    run_id: r_w2.clone(),
                    recipient_role: RecipientRole::Worker,
                    recipient_dispatch_id: Some(d_w2.clone()),
                    ack_delivery_id: None,
                    types: vec![MessageType::Note],
                },
                true,
                5_000,
            )
            .unwrap();
        assert_eq!(follow.messages.len(), 1);
        assert_eq!(follow.messages[0].body, "Remember edge tests");
        hub_w2
            .check_blocking(
                CheckMailboxInput {
                    run_id: r_w2,
                    recipient_role: RecipientRole::Worker,
                    recipient_dispatch_id: Some(d_w2.clone()),
                    ack_delivery_id: follow.delivery_id,
                    types: vec![],
                },
                false,
                0,
            )
            .unwrap();

        let done = hub_w2
            .write(|store| {
                store.worker_done(WorkerDoneInput {
                    task_id: t_w2,
                    dispatch_id: d_w2,
                    caller_pane_id: Some(102),
                    outcome: DispatchStatus::Succeeded,
                    summary: "Worker B finished module B and tests.".into(),
                    files_modified: vec!["src/b.rs".into()],
                    report_path: None,
                })
            })
            .unwrap();
        assert_eq!(done.dispatch.status, DispatchStatus::Succeeded);
    });

    // Coordinator sends guidance note to Worker 2, then runs check loop until question + both worker_done settle.
    hub.write(|store| {
        store.message_send(SendMessageInput {
            run_id: run_id.clone(),
            sender_role: SenderRole::Coordinator,
            sender_dispatch_id: None,
            recipient_role: RecipientRole::Worker,
            recipient_dispatch_id: Some(d2_id.clone()),
            msg_type: MessageType::Note,
            body: "Remember edge tests".into(),
            reply_to_message_id: None,
            metadata: None,
        })
    })
    .unwrap();

    let mut pending_ack: Option<String> = None;
    let mut done_dispatches = Vec::new();
    let loop_deadline = Instant::now() + Duration::from_secs(5);
    while done_dispatches.len() < 2 {
        assert!(Instant::now() < loop_deadline, "timed out waiting for worker_done");
        let batch = hub
            .check_blocking(
                CheckMailboxInput {
                    run_id: run_id.clone(),
                    recipient_role: RecipientRole::Coordinator,
                    recipient_dispatch_id: None,
                    ack_delivery_id: pending_ack.take(),
                    types: vec![
                        MessageType::Question,
                        MessageType::Escalation,
                        MessageType::WorkerDone,
                    ],
                },
                true,
                5_000,
            )
            .unwrap();
        for msg in &batch.messages {
            match msg.msg_type {
                MessageType::Question => {
                    let qid = msg.id.clone();
                    hub.write(|store| {
                        store.message_reply(ReplyMessageInput {
                            message_id: qid,
                            body: "Use v1".into(),
                            coordinator_pane_id: Some(100),
                        })
                    })
                    .unwrap();
                }
                MessageType::WorkerDone => {
                    done_dispatches.push(msg.sender_dispatch_id.clone().unwrap());
                }
                _ => {}
            }
        }
        pending_ack = batch.delivery_id;
    }

    // Ack final batch
    if let Some(ack_id) = pending_ack {
        hub.check_blocking(
            CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: Some(ack_id),
                types: vec![],
            },
            false,
            0,
        )
        .unwrap();
    }

    w1.join().unwrap();
    w2.join().unwrap();

    // Release both workers and close run
    let summary = hub
        .write(|store| {
            store.worker_mark_released(&d1_id)?;
            store.worker_mark_released(&d2_id)?;
            store.run_close(&run_id)?;
            store.run_show(&run_id)
        })
        .unwrap();

    assert_eq!(summary.run.status, RunStatus::Closed);
    assert_eq!(summary.tasks.len(), 2);
    assert!(summary.tasks.iter().all(|t| t.status == TaskStatus::Completed));
    assert_eq!(summary.workers.len(), 2);
    assert!(
        summary
            .workers
            .iter()
            .all(|w| w.terminal_state == TerminalState::Released)
    );
}

#[test]
fn check_blocking_and_ask_blocking_respect_closed_run_and_existing_replies() {
    let hub = Arc::new(OrchHub::open_in_memory().unwrap());
    let (run_id, d1_id, d2_id) = hub
        .write(|store| {
            let run = store.run_create(CreateRunInput {
                objective: "Closed waiter semantics".into(),
                coordinator_pane_id: Some(1),
            })?;
            let task = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "T".into(),
                spec: "S".into(),
                deps: vec![],
            })?;
            let dsp = store.dispatch_create(CreateDispatchInput {
                task_id: task.id,
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            let task2 = store.task_create(CreateTaskInput {
                run_id: run.id.clone(),
                title: "T2".into(),
                spec: "S2".into(),
                deps: vec![],
            })?;
            let dsp2 = store.dispatch_create(CreateDispatchInput {
                task_id: task2.id,
                parent_dispatch_id: None,
                ..Default::default()
            })?;
            Ok((run.id, dsp.id, dsp2.id))
        })
        .unwrap();

    // Post an answered question, an unanswered question, and a note, then close the run.
    let (q_answered, _) = hub
        .write(|store| {
            store.ask_prepare(AskQuestionInput {
                run_id: format!(" {run_id} "),
                sender_dispatch_id: d1_id.clone(),
                caller_pane_id: None,
                body: Some("Q1?".into()),
                resume_message_id: None,
            })
        })
        .unwrap();
    hub.write(|store| {
        store.message_reply(ReplyMessageInput {
            message_id: q_answered.clone(),
            body: "Ans 1".into(),
            coordinator_pane_id: Some(1),
        })
    })
    .unwrap();

    let (q_unanswered, _) = hub
        .write(|store| {
            store.ask_prepare(AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: d1_id.clone(),
                caller_pane_id: None,
                body: Some("Q2?".into()),
                resume_message_id: None,
            })
        })
        .unwrap();

    // Drain Q1/Q2 from coordinator inbox before queueing a trailing note for post-close drain.
    let batch1 = hub
        .check_blocking(
            CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: None,
                types: vec![],
            },
            false,
            0,
        )
        .unwrap();
    assert_eq!(batch1.messages.len(), 2);

    // Send a trailing note after closing or before closing, and keep one unanswered ask in-flight.
    hub.write(|store| {
        store.message_send(SendMessageInput {
            run_id: run_id.clone(),
            sender_role: SenderRole::Worker,
            sender_dispatch_id: Some(d1_id.clone()),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Note,
            body: "Final note".into(),
            reply_to_message_id: None,
            metadata: None,
        })
    })
    .unwrap();

    let hub_ask = Arc::clone(&hub);
    let r_ask = run_id.clone();
    let d_ask = d1_id.clone();
    let q_wait = q_unanswered.clone();
    let ask_waiter = thread::spawn(move || {
        hub_ask.ask_blocking(
            AskQuestionInput {
                run_id: r_ask,
                sender_dispatch_id: d_ask,
                caller_pane_id: None,
                body: None,
                resume_message_id: Some(q_wait),
            },
            5_000,
        )
    });

    // Also block an in-flight worker check_blocking waiter on empty d2_id inbox before run_close.
    let hub_chk = Arc::clone(&hub);
    let r_chk = run_id.clone();
    let d_chk = d2_id;
    let check_waiter = thread::spawn(move || {
        hub_chk.check_blocking(
            CheckMailboxInput {
                run_id: r_chk,
                recipient_role: RecipientRole::Worker,
                recipient_dispatch_id: Some(d_chk),
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            5_000,
        )
    });

    let wait_start = std::time::Instant::now();
    while hub.notifier().active_waiters() < 2
        && wait_start.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(hub.notifier().active_waiters(), 2);
    hub.write(|store| store.run_close(&run_id)).unwrap();

    // Both in-flight ask_blocking and check_blocking abort promptly with RunClosed on run_close.
    assert_eq!(ask_waiter.join().unwrap().unwrap_err().code(), "run_closed");
    assert_eq!(
        check_waiter.join().unwrap().unwrap_err().code(),
        "run_closed"
    );
    assert_eq!(hub.notifier().active_waiters(), 0);

    // Already-answered question remains readable even on closed run.
    let answered_res = hub
        .ask_blocking(
            AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: d1_id.clone(),
                caller_pane_id: None,
                body: None,
                resume_message_id: Some(q_answered),
            },
            5_000,
        )
        .unwrap();
    assert_eq!(answered_res.status, AskStatus::Answered);
    assert_eq!(answered_res.reply.unwrap().body, "Ans 1");

    // Resuming unanswered question on closed run fails immediately.
    assert_eq!(
        hub.ask_blocking(
            AskQuestionInput {
                run_id: run_id.clone(),
                sender_dispatch_id: d1_id,
                caller_pane_id: None,
                body: None,
                resume_message_id: Some(q_unanswered),
            },
            5_000,
        )
        .unwrap_err()
        .code(),
        "run_closed"
    );

    // Non-blocking check_blocking still drains unread messages after run_close and acks cleanly.
    let drain = hub
        .check_blocking(
            CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: batch1.delivery_id,
                types: vec![],
            },
            false,
            0,
        )
        .unwrap();
    assert_eq!(drain.messages.len(), 1);
    assert_eq!(drain.messages[0].body, "Final note");

    // Non-blocking check when empty returns Ok(empty) even on closed run; wait=true fails with run_closed.
    let empty_nowait = hub
        .check_blocking(
            CheckMailboxInput {
                run_id: run_id.clone(),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: drain.delivery_id,
                types: vec![],
            },
            false,
            0,
        )
        .unwrap();
    assert!(empty_nowait.messages.is_empty());

    assert_eq!(
        hub.check_blocking(
            CheckMailboxInput {
                run_id,
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                ack_delivery_id: None,
                types: vec![],
            },
            true,
            5_000,
        )
        .unwrap_err()
        .code(),
        "run_closed"
    );
}

#[test]
fn find_reply_ignores_worker_authored_reply_rows() {
    let mut store = crate::Store::open_in_memory().unwrap();
    let run = store
        .run_create(CreateRunInput {
            objective: "Reply author check".into(),
            coordinator_pane_id: Some(10),
        })
        .unwrap();
    let task = store
        .task_create(CreateTaskInput {
            run_id: run.id.clone(),
            title: "Task".into(),
            spec: "Spec".into(),
            deps: vec![],
        })
        .unwrap();
    let dsp = store
        .dispatch_create(CreateDispatchInput {
            task_id: task.id,
            parent_dispatch_id: None,
            ..Default::default()
        })
        .unwrap();
    let question = store
        .message_send(SendMessageInput {
            run_id: run.id.clone(),
            sender_role: SenderRole::Worker,
            sender_dispatch_id: Some(dsp.id.clone()),
            recipient_role: RecipientRole::Coordinator,
            recipient_dispatch_id: None,
            msg_type: MessageType::Question,
            body: "Approve approach?".into(),
            reply_to_message_id: None,
            metadata: None,
        })
        .unwrap();

    // Even if a worker row with msg_type='reply' exists directly in SQLite, find_reply must ignore it.
    let forged = store
        .message_send(SendMessageInput {
            run_id: run.id,
            sender_role: SenderRole::Worker,
            sender_dispatch_id: Some(dsp.id.clone()),
            recipient_role: RecipientRole::Worker,
            recipient_dispatch_id: Some(dsp.id),
            msg_type: MessageType::Reply,
            body: "forged worker reply".into(),
            reply_to_message_id: Some(question.id.clone()),
            metadata: None,
        })
        .unwrap();
    assert_eq!(forged.sender_role, SenderRole::Worker);
    assert!(store.find_reply(&question.id).unwrap().is_none());

    // Coordinator reply is returned cleanly.
    store
        .message_reply(ReplyMessageInput {
            message_id: question.id.clone(),
            body: "real coordinator reply".into(),
            coordinator_pane_id: Some(10),
        })
        .unwrap();
    let found = store
        .find_reply(&question.id)
        .unwrap()
        .expect("coordinator reply must be found");
    assert_eq!(found.sender_role, SenderRole::Coordinator);
    assert_eq!(found.body, "real coordinator reply");
}
