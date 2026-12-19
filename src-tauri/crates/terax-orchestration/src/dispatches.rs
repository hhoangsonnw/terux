use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use serde_json::json;

use crate::Store;
use crate::error::{OrchError, Result};
use crate::gates::{
    check_pre_dispatch_gates_in_conn, evaluate_post_completion_gates_in_conn,
    supersede_resolved_post_gates_in_tx,
};
use crate::ids::{new_dispatch_id, now_ms};
use crate::mailbox::{InsertMessageParams, insert_message_in_tx};
use crate::model::{
    CreateDispatchInput, Dispatch, DispatchStatus, ExpireLeaseResult, MAX_FAILURE_REASON_BYTES,
    MAX_HEARTBEAT_PHASE_BYTES, MAX_LEASE_TTL_MS, MAX_REPORT_PATH_BYTES, MAX_SUMMARY_BYTES,
    MAX_TASK_ATTEMPTS, MAX_WORKER_DEPTH, MIN_LEASE_TTL_MS, MessageType, RecipientRole,
    SenderRole, SettleDispatchInput, Task, TaskStatus, TerminalState, WorkerHeartbeatInput,
    compute_lease_expiry, positive_u64_from_i64, u32_from_i64, validate_bounded_text,
    validate_optional_bounded_text,
};
use crate::runs::{get_run_in_conn, require_open_run_in_conn};
use crate::tasks::{
    check_task_dependencies_completed_in_conn, get_task_in_conn,
    is_task_in_post_gate_hold_in_conn,
};
use crate::workers::{get_worker_by_dispatch_in_conn, verify_worker_pane_in_conn};

const DISPATCH_COLS: &str = "id, run_id, task_id, attempt, parent_dispatch_id, depth, status,
    summary, files_modified_json, report_path, created_at_ms, settled_at_ms,
    retry_of_dispatch_id, lease_ttl_ms, last_heartbeat_at_ms, lease_expires_at_ms,
    heartbeat_phase, failure_reason";

const DISPATCH_COLS_D: &str = "d.id, d.run_id, d.task_id, d.attempt, d.parent_dispatch_id, d.depth, d.status,
    d.summary, d.files_modified_json, d.report_path, d.created_at_ms, d.settled_at_ms,
    d.retry_of_dispatch_id, d.lease_ttl_ms, d.last_heartbeat_at_ms, d.lease_expires_at_ms,
    d.heartbeat_phase, d.failure_reason";

fn row_to_dispatch(row: &Row<'_>) -> rusqlite::Result<Dispatch> {
    let status_raw: String = row.get(6)?;
    let status = DispatchStatus::parse(&status_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let files_raw: Option<String> = row.get(8)?;
    let files_modified = match files_raw {
        Some(json_str) => serde_json::from_str::<Vec<String>>(&json_str).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(err))
        })?,
        None => Vec::new(),
    };
    let lease_ttl_ms = row
        .get::<_, Option<i64>>(13)?
        .map(|val| positive_u64_from_i64("lease_ttl_ms", val))
        .transpose()?;
    Ok(Dispatch {
        id: row.get(0)?,
        run_id: row.get(1)?,
        task_id: row.get(2)?,
        attempt: u32_from_i64("attempt", row.get(3)?)?,
        parent_dispatch_id: row.get(4)?,
        depth: u32_from_i64("depth", row.get(5)?)?,
        status,
        summary: row.get(7)?,
        files_modified,
        report_path: row.get(9)?,
        created_at_ms: row.get(10)?,
        settled_at_ms: row.get(11)?,
        retry_of_dispatch_id: row.get(12)?,
        lease_ttl_ms,
        last_heartbeat_at_ms: row.get(14)?,
        lease_expires_at_ms: row.get(15)?,
        heartbeat_phase: row.get(16)?,
        failure_reason: row.get(17)?,
    })
}

pub(crate) fn get_dispatch_in_conn(conn: &Connection, dispatch_id: &str) -> Result<Dispatch> {
    let trimmed = dispatch_id.trim();
    if trimmed.is_empty() {
        return Err(OrchError::InvalidParams(
            "dispatchId must not be empty".into(),
        ));
    }
    conn.query_row(
        &format!("SELECT {DISPATCH_COLS} FROM dispatches WHERE id = ?1"),
        [trimmed],
        row_to_dispatch,
    )
    .optional()?
    .ok_or_else(|| {
        OrchError::DispatchNotFound(format!("dispatch '{trimmed}' was not found"))
    })
}

pub(crate) fn list_dispatches_for_run_in_conn(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<Dispatch>> {
    let run = get_run_in_conn(conn, run_id)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {DISPATCH_COLS}
         FROM dispatches
         WHERE run_id = ?1
         ORDER BY created_at_ms ASC, rowid ASC"
    ))?;
    let rows = stmt.query_map([&run.id], row_to_dispatch)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

pub(crate) fn check_dispatch_not_fenced_in_conn(
    conn: &Connection,
    dispatch: &Dispatch,
) -> Result<()> {
    if let Some(reason) = dispatch.failure_reason.as_deref() {
        if matches!(reason, "abandoned" | "lease_expired") {
            return Err(OrchError::ConsumerFenced(format!(
                "dispatch '{}' is fenced ({reason})",
                dispatch.id
            )));
        }
    }
    let worker_row: Option<(i64, i64, Option<i64>)> = conn
        .query_row(
            "SELECT rowid, pane_id, abandoned_at_ms
             FROM workers
             WHERE dispatch_id = ?1",
            [&dispatch.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((rowid, pane_id, abandoned_at_ms)) = worker_row {
        if abandoned_at_ms.is_some() {
            return Err(OrchError::ConsumerFenced(format!(
                "worker for dispatch '{}' was abandoned and fenced",
                dispatch.id
            )));
        }
        let newer_dispatch: Option<String> = conn
            .query_row(
                "SELECT dispatch_id
                 FROM workers
                 WHERE pane_id = ?1 AND rowid > ?2
                 ORDER BY rowid DESC
                 LIMIT 1",
                params![pane_id, rowid],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(newer) = newer_dispatch {
            return Err(OrchError::ConsumerFenced(format!(
                "dispatch '{}' on pane {pane_id} was superseded by dispatch '{newer}'",
                dispatch.id
            )));
        }
    }
    Ok(())
}

pub(crate) fn compute_monotonic_lease_refresh(
    dispatch: &Dispatch,
    now_ms: i64,
    ttl_ms: u64,
) -> Result<(i64, i64)> {
    let baseline = dispatch
        .last_heartbeat_at_ms
        .unwrap_or(dispatch.created_at_ms);
    let effective_now = now_ms.max(baseline);
    let computed_expires = compute_lease_expiry(effective_now, ttl_ms)?;
    let next_expires = dispatch
        .lease_expires_at_ms
        .map_or(computed_expires, |prev| prev.max(computed_expires));
    Ok((effective_now, next_expires))
}

pub(crate) fn refresh_dispatch_lease_in_tx(
    tx: &Transaction<'_>,
    dispatch: &Dispatch,
    now_ms: i64,
) -> Result<()> {
    if dispatch.status != DispatchStatus::Active {
        return Ok(());
    }
    let Some(ttl) = dispatch.lease_ttl_ms else {
        return Ok(());
    };
    let (effective_now, expires_at) = compute_monotonic_lease_refresh(dispatch, now_ms, ttl)?;
    tx.execute(
        "UPDATE dispatches
         SET last_heartbeat_at_ms = ?1, lease_expires_at_ms = ?2
         WHERE id = ?3",
        params![effective_now, expires_at, dispatch.id],
    )?;
    Ok(())
}

pub(crate) fn settle_dispatch_in_tx(
    tx: &Transaction<'_>,
    dispatch_id: &str,
    input: SettleDispatchInput,
    now: i64,
) -> Result<(Dispatch, Task, Vec<String>)> {
    if input.status == DispatchStatus::Active {
        return Err(OrchError::InvalidParams(
            "settlement status cannot be 'active'".into(),
        ));
    }
    let summary =
        validate_optional_bounded_text("summary", input.summary.as_deref(), MAX_SUMMARY_BYTES)?;
    let report_path = validate_optional_bounded_text(
        "reportPath",
        input.report_path.as_deref(),
        MAX_REPORT_PATH_BYTES,
    )?;
    let failure_reason = validate_optional_bounded_text(
        "failureReason",
        input.failure_reason.as_deref(),
        MAX_FAILURE_REASON_BYTES,
    )?;
    if input.status == DispatchStatus::Succeeded && failure_reason.is_some() {
        return Err(OrchError::InvalidParams(
            "succeeded dispatches must not set failureReason".into(),
        ));
    }

    let mut seen_files = HashSet::new();
    let mut files_modified = Vec::with_capacity(input.files_modified.len());
    for raw in &input.files_modified {
        let cleaned = validate_bounded_text("filesModified item", raw, MAX_REPORT_PATH_BYTES)?;
        if seen_files.insert(cleaned.clone()) {
            files_modified.push(cleaned);
        }
    }

    let mut dispatch = get_dispatch_in_conn(tx, dispatch_id)?;
    if dispatch.status != DispatchStatus::Active {
        return Err(OrchError::AlreadySettled(format!(
            "dispatch '{}' already settled with status '{}'",
            dispatch.id,
            dispatch.status.as_str()
        )));
    }
    require_open_run_in_conn(tx, &dispatch.run_id)?;

    let files_json = if files_modified.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&files_modified).map_err(|err| {
            OrchError::Db(format!("serialize files_modified: {err}"))
        })?)
    };

    tx.execute(
        "UPDATE dispatches
         SET status = ?1, summary = ?2, files_modified_json = ?3, report_path = ?4,
             settled_at_ms = ?5, failure_reason = ?6
         WHERE id = ?7",
        params![
            input.status.as_str(),
            summary,
            files_json,
            report_path,
            now,
            failure_reason,
            dispatch.id
        ],
    )?;

    let (next_task_status, pending_post_gate_ids) = match input.status {
        DispatchStatus::Succeeded => {
            evaluate_post_completion_gates_in_conn(tx, &dispatch.task_id)?
        }
        DispatchStatus::Failed | DispatchStatus::Stopped => (TaskStatus::Failed, Vec::new()),
        DispatchStatus::Active => unreachable!(),
    };
    let post_gate_hold = i64::from(
        input.status == DispatchStatus::Succeeded && next_task_status == TaskStatus::InProgress,
    );
    tx.execute(
        "UPDATE tasks
         SET status = ?1, post_gate_hold = ?2, updated_at_ms = ?3
         WHERE id = ?4",
        params![next_task_status.as_str(), post_gate_hold, now, dispatch.task_id],
    )?;

    dispatch.status = input.status;
    dispatch.summary = summary;
    dispatch.files_modified = files_modified;
    dispatch.report_path = report_path;
    dispatch.settled_at_ms = Some(now);
    dispatch.failure_reason = failure_reason;

    let task = get_task_in_conn(tx, &dispatch.task_id)?;
    Ok((dispatch, task, pending_post_gate_ids))
}

impl Store {
    pub fn dispatch_create(&mut self, input: CreateDispatchInput) -> Result<Dispatch> {
        self.dispatch_create_at(input, now_ms())
    }

    pub(crate) fn dispatch_create_at(
        &mut self,
        input: CreateDispatchInput,
        now: i64,
    ) -> Result<Dispatch> {
        let lease_ttl_ms = match input.lease_ttl_ms {
            None | Some(0) => None,
            Some(ttl) if (MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&ttl) => Some(ttl),
            Some(ttl) => {
                return Err(OrchError::InvalidParams(format!(
                    "leaseTtlMs must be 0 (disabled) or between {MIN_LEASE_TTL_MS} and {MAX_LEASE_TTL_MS}, got {ttl}"
                )));
            }
        };
        let explicit_retry_of = input
            .retry_of_dispatch_id
            .as_deref()
            .map(|raw| validate_bounded_text("retryOfDispatchId", raw, 128))
            .transpose()?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = get_task_in_conn(&tx, &input.task_id)?;
        require_open_run_in_conn(&tx, &task.run_id)?;

        if matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled) {
            return Err(OrchError::InvalidTransition(format!(
                "cannot dispatch task '{}' with terminal status '{}'",
                task.id,
                task.status.as_str()
            )));
        }

        let active_existing: Option<String> = tx
            .query_row(
                "SELECT id FROM dispatches WHERE task_id = ?1 AND status = 'active' LIMIT 1",
                [&task.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(active_id) = active_existing {
            return Err(OrchError::DispatchActive(format!(
                "task '{}' already has active dispatch '{active_id}'",
                task.id
            )));
        }

        if is_task_in_post_gate_hold_in_conn(&tx, &task.id)? {
            return Err(OrchError::GatePending(format!(
                "task '{}' is awaiting post_completion gate resolution",
                task.id
            )));
        }

        check_task_dependencies_completed_in_conn(&tx, &task.id)?;

        check_pre_dispatch_gates_in_conn(&tx, &task.id)?;

        let (parent_dispatch_id, depth) = match input.parent_dispatch_id {
            Some(ref raw_parent) => {
                let parent = get_dispatch_in_conn(&tx, raw_parent)?;
                if parent.run_id != task.run_id {
                    return Err(OrchError::InvalidParams(format!(
                        "parent dispatch '{}' belongs to run '{}', expected '{}'",
                        parent.id, parent.run_id, task.run_id
                    )));
                }
                let next_depth = parent.depth + 1;
                if next_depth > MAX_WORKER_DEPTH {
                    return Err(OrchError::DepthExceeded {
                        max: MAX_WORKER_DEPTH,
                    });
                }
                (Some(parent.id), next_depth)
            }
            None => (None, 1),
        };

        let attempt_i64: i64 = tx.query_row(
            "SELECT COALESCE(MAX(attempt), 0) + 1 FROM dispatches WHERE task_id = ?1",
            [&task.id],
            |row| row.get(0),
        )?;
        let attempt = u32_from_i64("attempt", attempt_i64)?;
        let retry_of_dispatch_id = if attempt == 1 {
            if explicit_retry_of.is_some() {
                return Err(OrchError::InvalidParams(
                    "retryOfDispatchId cannot be specified on the first dispatch attempt".into(),
                ));
            }
            None
        } else {
            let prev: Dispatch = tx
                .query_row(
                    &format!(
                        "SELECT {DISPATCH_COLS} FROM dispatches WHERE task_id = ?1 AND attempt = ?2"
                    ),
                    params![task.id, i64::from(attempt - 1)],
                    row_to_dispatch,
                )
                .optional()?
                .ok_or_else(|| {
                    OrchError::Db(format!(
                        "missing prior attempt {} for task '{}'",
                        attempt - 1,
                        task.id
                    ))
                })?;
            if let Some(ref raw_retry) = explicit_retry_of {
                let target = get_dispatch_in_conn(&tx, raw_retry)?;
                if target.task_id != task.id || target.id != prev.id {
                    return Err(OrchError::InvalidParams(format!(
                        "retryOfDispatchId '{}' must match immediately prior attempt '{}' of task '{}'",
                        target.id, prev.id, task.id
                    )));
                }
            }
            if attempt > MAX_TASK_ATTEMPTS {
                return Err(OrchError::RetryLimitExceeded {
                    max: MAX_TASK_ATTEMPTS,
                });
            }
            Some(prev.id)
        };

        let (last_heartbeat_at_ms, lease_expires_at_ms) = match lease_ttl_ms {
            Some(ttl) => (Some(now), Some(compute_lease_expiry(now, ttl)?)),
            None => (None, None),
        };
        let id = new_dispatch_id()?;

        tx.execute(
            "INSERT INTO dispatches (
                id, run_id, task_id, attempt, parent_dispatch_id, depth, status, created_at_ms,
                retry_of_dispatch_id, lease_ttl_ms, last_heartbeat_at_ms, lease_expires_at_ms
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                task.run_id,
                task.id,
                i64::from(attempt),
                parent_dispatch_id,
                i64::from(depth),
                now,
                retry_of_dispatch_id,
                lease_ttl_ms.map(|v| i64::try_from(v).expect("validated lease_ttl_ms fits i64")),
                last_heartbeat_at_ms,
                lease_expires_at_ms,
            ],
        )?;
        tx.execute(
            "UPDATE tasks
             SET status = 'in_progress', post_gate_hold = 0, updated_at_ms = ?1
             WHERE id = ?2",
            params![now, task.id],
        )?;
        supersede_resolved_post_gates_in_tx(&tx, &task.id, &id)?;
        tx.commit()?;

        Ok(Dispatch {
            id,
            run_id: task.run_id,
            task_id: task.id,
            attempt,
            parent_dispatch_id,
            depth,
            status: DispatchStatus::Active,
            summary: None,
            files_modified: Vec::new(),
            report_path: None,
            created_at_ms: now,
            settled_at_ms: None,
            retry_of_dispatch_id,
            lease_ttl_ms,
            last_heartbeat_at_ms,
            lease_expires_at_ms,
            heartbeat_phase: None,
            failure_reason: None,
        })
    }

    pub fn dispatch_get(&self, dispatch_id: &str) -> Result<Dispatch> {
        get_dispatch_in_conn(self.conn(), dispatch_id)
    }

    pub fn dispatch_list_for_run(&self, run_id: &str) -> Result<Vec<Dispatch>> {
        list_dispatches_for_run_in_conn(self.conn(), run_id)
    }

    pub fn dispatch_list_for_task(&self, task_id: &str) -> Result<Vec<Dispatch>> {
        let task = get_task_in_conn(self.conn(), task_id)?;
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {DISPATCH_COLS}
             FROM dispatches
             WHERE task_id = ?1
             ORDER BY attempt ASC"
        ))?;
        let rows = stmt.query_map([&task.id], row_to_dispatch)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn verify_dispatch_not_fenced(&self, dispatch_id: &str) -> Result<()> {
        let dispatch = get_dispatch_in_conn(self.conn(), dispatch_id)?;
        check_dispatch_not_fenced_in_conn(self.conn(), &dispatch)
    }

    pub fn worker_heartbeat(&mut self, input: WorkerHeartbeatInput) -> Result<Dispatch> {
        self.worker_heartbeat_at(input, now_ms())
    }

    pub(crate) fn worker_heartbeat_at(
        &mut self,
        input: WorkerHeartbeatInput,
        now: i64,
    ) -> Result<Dispatch> {
        if now < 0 {
            return Err(OrchError::InvalidParams("nowMs must be non-negative".into()));
        }
        let phase =
            validate_optional_bounded_text("phase", input.phase.as_deref(), MAX_HEARTBEAT_PHASE_BYTES)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut dispatch = get_dispatch_in_conn(&tx, &input.dispatch_id)?;
        verify_worker_pane_in_conn(&tx, &dispatch.id, input.caller_pane_id)?;
        check_dispatch_not_fenced_in_conn(&tx, &dispatch)?;
        require_open_run_in_conn(&tx, &dispatch.run_id)?;
        if dispatch.status != DispatchStatus::Active {
            return Err(OrchError::AlreadySettled(format!(
                "dispatch '{}' already settled with status '{}'",
                dispatch.id,
                dispatch.status.as_str()
            )));
        }

        let (effective_now, next_expires) = match dispatch.lease_ttl_ms {
            Some(ttl) => {
                let (eff, exp) = compute_monotonic_lease_refresh(&dispatch, now, ttl)?;
                (eff, Some(exp))
            }
            None => (
                now.max(dispatch.last_heartbeat_at_ms.unwrap_or(dispatch.created_at_ms)),
                None,
            ),
        };
        let next_phase = phase.or(dispatch.heartbeat_phase);

        tx.execute(
            "UPDATE dispatches
             SET last_heartbeat_at_ms = ?1, lease_expires_at_ms = ?2, heartbeat_phase = ?3
             WHERE id = ?4",
            params![effective_now, next_expires, next_phase, dispatch.id],
        )?;
        tx.commit()?;

        dispatch.last_heartbeat_at_ms = Some(effective_now);
        dispatch.lease_expires_at_ms = next_expires;
        dispatch.heartbeat_phase = next_phase;
        Ok(dispatch)
    }

    pub fn list_active_leased_dispatches(&self) -> Result<Vec<Dispatch>> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {DISPATCH_COLS_D}
             FROM dispatches d
             JOIN runs r ON r.id = d.run_id
             WHERE d.status = 'active'
               AND d.lease_expires_at_ms IS NOT NULL
               AND r.status = 'open'
             ORDER BY d.lease_expires_at_ms ASC, d.created_at_ms ASC, d.rowid ASC"
        ))?;
        let rows = stmt.query_map([], row_to_dispatch)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn renew_dispatch_lease(&mut self, dispatch_id: &str, now_ms: i64) -> Result<Dispatch> {
        if now_ms < 0 {
            return Err(OrchError::InvalidParams("nowMs must be non-negative".into()));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut dispatch = get_dispatch_in_conn(&tx, dispatch_id)?;
        check_dispatch_not_fenced_in_conn(&tx, &dispatch)?;
        require_open_run_in_conn(&tx, &dispatch.run_id)?;
        if dispatch.status != DispatchStatus::Active {
            return Err(OrchError::AlreadySettled(format!(
                "dispatch '{}' already settled with status '{}'",
                dispatch.id,
                dispatch.status.as_str()
            )));
        }
        let Some(ttl) = dispatch.lease_ttl_ms else {
            return Err(OrchError::InvalidParams(format!(
                "dispatch '{}' does not have an active lease",
                dispatch.id
            )));
        };
        let (effective_now, next_expires) = compute_monotonic_lease_refresh(&dispatch, now_ms, ttl)?;
        tx.execute(
            "UPDATE dispatches
             SET last_heartbeat_at_ms = ?1, lease_expires_at_ms = ?2
             WHERE id = ?3",
            params![effective_now, next_expires, dispatch.id],
        )?;
        tx.commit()?;

        dispatch.last_heartbeat_at_ms = Some(effective_now);
        dispatch.lease_expires_at_ms = Some(next_expires);
        Ok(dispatch)
    }

    pub fn expire_dispatch_lease(
        &mut self,
        dispatch_id: &str,
        now_ms: i64,
    ) -> Result<ExpireLeaseResult> {
        if now_ms < 0 {
            return Err(OrchError::InvalidParams("nowMs must be non-negative".into()));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = get_dispatch_in_conn(&tx, dispatch_id)?;
        require_open_run_in_conn(&tx, &existing.run_id)?;
        if existing.status != DispatchStatus::Active {
            return Err(OrchError::AlreadySettled(format!(
                "dispatch '{}' already settled with status '{}'",
                existing.id,
                existing.status.as_str()
            )));
        }
        let Some(expires_at) = existing.lease_expires_at_ms else {
            return Err(OrchError::InvalidParams(format!(
                "dispatch '{}' does not have an expiring lease",
                existing.id
            )));
        };
        if now_ms < expires_at {
            return Err(OrchError::InvalidTransition(format!(
                "dispatch '{}' lease expires at {expires_at}, after {now_ms}",
                existing.id
            )));
        }

        let summary = format!(
            "worker lease expired without heartbeat (ttl={}ms)",
            existing.lease_ttl_ms.unwrap_or(0)
        );
        let (dispatch, task, _) = settle_dispatch_in_tx(
            &tx,
            &existing.id,
            SettleDispatchInput {
                status: DispatchStatus::Stopped,
                summary: Some(summary),
                files_modified: Vec::new(),
                report_path: None,
                failure_reason: Some("lease_expired".into()),
            },
            now_ms,
        )?;

        let worker = match get_worker_by_dispatch_in_conn(&tx, &dispatch.id) {
            Ok(mut w) => {
                if w.terminal_state != TerminalState::Released {
                    tx.execute(
                        "UPDATE workers SET retained = 1, abandoned_at_ms = ?1 WHERE id = ?2",
                        params![now_ms, w.id],
                    )?;
                    w.retained = true;
                    w.abandoned_at_ms = Some(now_ms);
                }
                Some(w)
            }
            Err(OrchError::WorkerNotFound(_)) => None,
            Err(err) => return Err(err),
        };

        let body = format!(
            "Worker dispatch '{}' for task '{}' lease expired without heartbeat (attempt {})",
            dispatch.id, task.id, dispatch.attempt
        );
        let metadata = json!({
            "event": "lease_expired",
            "taskId": task.id,
            "dispatchId": dispatch.id,
            "attempt": dispatch.attempt,
            "failureReason": "lease_expired",
            "leaseTtlMs": dispatch.lease_ttl_ms,
            "lastHeartbeatAtMs": dispatch.last_heartbeat_at_ms,
            "leaseExpiresAtMs": dispatch.lease_expires_at_ms,
        });
        let message = insert_message_in_tx(
            &tx,
            InsertMessageParams {
                run_id: &dispatch.run_id,
                sender_role: SenderRole::System,
                sender_dispatch_id: None,
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::Escalation,
                body,
                reply_to_message_id: None,
                metadata: Some(metadata),
                now: now_ms,
            },
        )?;
        tx.commit()?;

        Ok(ExpireLeaseResult {
            dispatch,
            task,
            worker,
            message,
        })
    }

    pub fn dispatch_settle(
        &mut self,
        dispatch_id: &str,
        status: DispatchStatus,
        summary: Option<String>,
        files_modified: Vec<String>,
        report_path: Option<String>,
    ) -> Result<(Dispatch, Task)> {
        let now = now_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (settled, task, _) = settle_dispatch_in_tx(
            &tx,
            dispatch_id,
            SettleDispatchInput {
                status,
                summary,
                files_modified,
                report_path,
                failure_reason: None,
            },
            now,
        )?;
        tx.commit()?;
        Ok((settled, task))
    }
}
