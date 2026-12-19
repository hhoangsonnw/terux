use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::Store;
use crate::error::{OrchError, Result};
use crate::gates::{
    check_pre_dispatch_gates_in_conn, evaluate_post_completion_gates_in_conn,
    supersede_resolved_post_gates_in_tx,
};
use crate::ids::{new_dispatch_id, now_ms};
use crate::model::{
    CreateDispatchInput, Dispatch, DispatchStatus, MAX_REPORT_PATH_BYTES, MAX_SUMMARY_BYTES,
    MAX_WORKER_DEPTH, SettleDispatchInput, Task, TaskStatus, u32_from_i64,
    validate_bounded_text, validate_optional_bounded_text,
};
use crate::runs::{get_run_in_conn, require_open_run_in_conn};
use crate::tasks::{
    check_task_dependencies_completed_in_conn, get_task_in_conn,
    is_task_in_post_gate_hold_in_conn,
};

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
        "SELECT id, run_id, task_id, attempt, parent_dispatch_id, depth, status,
                summary, files_modified_json, report_path, created_at_ms, settled_at_ms
         FROM dispatches WHERE id = ?1",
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
    let mut stmt = conn.prepare(
        "SELECT id, run_id, task_id, attempt, parent_dispatch_id, depth, status,
                summary, files_modified_json, report_path, created_at_ms, settled_at_ms
         FROM dispatches
         WHERE run_id = ?1
         ORDER BY created_at_ms ASC, rowid ASC",
    )?;
    let rows = stmt.query_map([&run.id], row_to_dispatch)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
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
         SET status = ?1, summary = ?2, files_modified_json = ?3, report_path = ?4, settled_at_ms = ?5
         WHERE id = ?6",
        params![
            input.status.as_str(),
            summary,
            files_json,
            report_path,
            now,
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

    let task = get_task_in_conn(tx, &dispatch.task_id)?;
    Ok((dispatch, task, pending_post_gate_ids))
}

impl Store {
    pub fn dispatch_create(&mut self, input: CreateDispatchInput) -> Result<Dispatch> {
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
        let id = new_dispatch_id()?;
        let now = now_ms();

        tx.execute(
            "INSERT INTO dispatches (id, run_id, task_id, attempt, parent_dispatch_id, depth, status, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7)",
            params![
                id,
                task.run_id,
                task.id,
                i64::from(attempt),
                parent_dispatch_id,
                i64::from(depth),
                now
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
        let mut stmt = self.conn().prepare(
            "SELECT id, run_id, task_id, attempt, parent_dispatch_id, depth, status,
                    summary, files_modified_json, report_path, created_at_ms, settled_at_ms
             FROM dispatches
             WHERE task_id = ?1
             ORDER BY attempt ASC",
        )?;
        let rows = stmt.query_map([&task.id], row_to_dispatch)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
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
            },
            now,
        )?;
        tx.commit()?;
        Ok((settled, task))
    }
}
