use std::collections::HashSet;

use rusqlite::{
    Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params, params_from_iter,
    types::Value as SqlValue,
};

use crate::Store;
use crate::error::{OrchError, Result};
use crate::ids::{new_gate_id, now_ms};
use crate::model::{
    CreateGateInput, Gate, GateStage, GateStatus, ListGatesInput, MAX_GATE_OPTION_BYTES,
    MAX_GATE_OPTIONS, MAX_GATE_QUESTION_BYTES, MAX_GATE_RESOLUTION_BYTES, ResolveGateInput,
    ResolveGateResult, TaskStatus, u32_from_i64, validate_bounded_text,
};
use crate::runs::{get_run_in_conn, require_open_run_in_conn};
use crate::tasks::{get_task_in_conn, is_task_in_post_gate_hold_in_conn};

const GATE_SELECT_COLUMNS: &str = "id, run_id, task_id, stage, question, options_json, status,
     resolution, resolved_by_pane_id, superseded_by_dispatch_id,
     created_at_ms, resolved_at_ms";

fn row_to_gate(row: &Row<'_>) -> rusqlite::Result<Gate> {
    let stage_raw: String = row.get(3)?;
    let stage = GateStage::parse(&stage_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let options_raw: Option<String> = row.get(5)?;
    let options = match options_raw {
        Some(raw) => serde_json::from_str::<Vec<String>>(&raw).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(err))
        })?,
        None => Vec::new(),
    };
    let status_raw: String = row.get(6)?;
    let status = GateStatus::parse(&status_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let resolved_by_raw: Option<i64> = row.get(8)?;
    let resolved_by_pane_id = resolved_by_raw
        .map(|v| u32_from_i64("resolved_by_pane_id", v))
        .transpose()?;

    Ok(Gate {
        id: row.get(0)?,
        run_id: row.get(1)?,
        task_id: row.get(2)?,
        stage,
        question: row.get(4)?,
        options,
        status,
        resolution: row.get(7)?,
        resolved_by_pane_id,
        superseded_by_dispatch_id: row.get(9)?,
        created_at_ms: row.get(10)?,
        resolved_at_ms: row.get(11)?,
    })
}

pub(crate) fn get_gate_in_conn(conn: &Connection, gate_id: &str) -> Result<Gate> {
    let trimmed = gate_id.trim();
    if trimmed.is_empty() {
        return Err(OrchError::InvalidParams("gateId must not be empty".into()));
    }
    let sql = format!("SELECT {GATE_SELECT_COLUMNS} FROM gates WHERE id = ?1");
    conn.query_row(&sql, [trimmed], row_to_gate)
        .optional()?
        .ok_or_else(|| OrchError::GateNotFound(format!("gate '{trimmed}' was not found")))
}

pub(crate) fn list_gates_for_run_in_conn(conn: &Connection, run_id: &str) -> Result<Vec<Gate>> {
    let run = get_run_in_conn(conn, run_id)?;
    let sql = format!(
        "SELECT {GATE_SELECT_COLUMNS}
         FROM gates
         WHERE run_id = ?1
         ORDER BY created_at_ms ASC, rowid ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([&run.id], row_to_gate)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn check_gates_in_conn(
    conn: &Connection,
    task_id: &str,
    stage: GateStage,
    include_pending: bool,
) -> Result<()> {
    let sql = if include_pending {
        "SELECT id, status
         FROM gates
         WHERE task_id = ?1 AND stage = ?2 AND superseded_by_dispatch_id IS NULL
           AND status IN ('pending', 'rejected')
         ORDER BY created_at_ms ASC, rowid ASC"
    } else {
        "SELECT id, status
         FROM gates
         WHERE task_id = ?1 AND stage = ?2 AND superseded_by_dispatch_id IS NULL
           AND status = 'rejected'
         ORDER BY created_at_ms ASC, rowid ASC"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows: Vec<(String, String)> = stmt
        .query_map(params![task_id, stage.as_str()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut rejected = Vec::new();
    let mut pending = Vec::new();
    for (id, status) in rows {
        if status == "rejected" {
            rejected.push(id);
        } else {
            pending.push(id);
        }
    }

    if !rejected.is_empty() {
        return Err(OrchError::GateRejected(format!(
            "task '{task_id}' has rejected {} gate(s): {}",
            stage.as_str(),
            rejected.join(", ")
        )));
    }
    if !pending.is_empty() {
        return Err(OrchError::GatePending(format!(
            "task '{task_id}' is blocked by pending {} gate(s): {}",
            stage.as_str(),
            pending.join(", ")
        )));
    }
    Ok(())
}

pub(crate) fn check_pre_dispatch_gates_in_conn(conn: &Connection, task_id: &str) -> Result<()> {
    check_gates_in_conn(conn, task_id, GateStage::PreDispatch, true)
}

/// Evaluates active (non-superseded) `post_completion` gates for `task_id`.
pub(crate) fn evaluate_post_completion_gates_in_conn(
    conn: &Connection,
    task_id: &str,
) -> Result<(TaskStatus, Vec<String>)> {
    let mut stmt = conn.prepare(
        "SELECT id, status
         FROM gates
         WHERE task_id = ?1 AND stage = 'post_completion' AND superseded_by_dispatch_id IS NULL
         ORDER BY created_at_ms ASC, rowid ASC",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map([task_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut has_rejected = false;
    let mut pending_ids = Vec::new();
    for (id, status) in rows {
        match status.as_str() {
            "rejected" => has_rejected = true,
            "pending" => pending_ids.push(id),
            _ => {}
        }
    }

    let next_status = if has_rejected {
        TaskStatus::Failed
    } else if !pending_ids.is_empty() {
        TaskStatus::InProgress
    } else {
        TaskStatus::Completed
    };
    Ok((next_status, pending_ids))
}

pub(crate) fn check_manual_completion_gates_in_conn(conn: &Connection, task_id: &str) -> Result<()> {
    check_gates_in_conn(conn, task_id, GateStage::PostCompletion, true)
}

pub(crate) fn check_no_rejected_post_gates_in_conn(conn: &Connection, task_id: &str) -> Result<()> {
    check_gates_in_conn(conn, task_id, GateStage::PostCompletion, false)
}

pub(crate) fn supersede_resolved_post_gates_in_tx(
    tx: &Transaction<'_>,
    task_id: &str,
    new_dispatch_id: &str,
) -> Result<()> {
    tx.execute(
        "UPDATE gates
         SET superseded_by_dispatch_id = ?1
         WHERE task_id = ?2 AND stage = 'post_completion'
           AND status IN ('approved', 'rejected') AND superseded_by_dispatch_id IS NULL",
        params![new_dispatch_id, task_id],
    )?;
    Ok(())
}

pub(crate) fn cancel_pending_gates_for_task_in_tx(
    tx: &Transaction<'_>,
    task_id: &str,
    now: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE gates
         SET status = 'cancelled', resolution = 'task cancelled', resolved_at_ms = ?1
         WHERE task_id = ?2 AND status = 'pending'",
        params![now, task_id],
    )?;
    Ok(())
}

fn reconcile_task_after_gate_resolve_in_tx(
    tx: &Transaction<'_>,
    gate: &Gate,
    now: i64,
) -> Result<()> {
    let task = get_task_in_conn(tx, &gate.task_id)?;
    match gate.stage {
        GateStage::PreDispatch => {
            if gate.status == GateStatus::Rejected && task.status == TaskStatus::Pending {
                tx.execute(
                    "UPDATE tasks
                     SET status = 'failed', post_gate_hold = 0, updated_at_ms = ?1
                     WHERE id = ?2",
                    params![now, task.id],
                )?;
            }
        }
        GateStage::PostCompletion => {
            if gate.superseded_by_dispatch_id.is_some() {
                return Ok(());
            }
            let has_active: bool = tx
                .query_row(
                    "SELECT 1 FROM dispatches WHERE task_id = ?1 AND status = 'active' LIMIT 1",
                    [&task.id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if has_active || task.status != TaskStatus::InProgress {
                return Ok(());
            }

            if gate.status == GateStatus::Rejected {
                tx.execute(
                    "UPDATE tasks
                     SET status = 'failed', post_gate_hold = 0, updated_at_ms = ?1
                     WHERE id = ?2",
                    params![now, task.id],
                )?;
                return Ok(());
            }

            if is_task_in_post_gate_hold_in_conn(tx, &task.id)? {
                let (next_status, _) = evaluate_post_completion_gates_in_conn(tx, &task.id)?;
                if next_status != task.status {
                    tx.execute(
                        "UPDATE tasks
                         SET status = ?1, post_gate_hold = 0, updated_at_ms = ?2
                         WHERE id = ?3",
                        params![next_status.as_str(), now, task.id],
                    )?;
                }
            }
        }
    }
    Ok(())
}

impl Store {
    pub fn gate_create(&mut self, input: CreateGateInput) -> Result<Gate> {
        let question = validate_bounded_text("question", &input.question, MAX_GATE_QUESTION_BYTES)?;
        if input.options.len() > MAX_GATE_OPTIONS {
            return Err(OrchError::InvalidParams(format!(
                "gate options exceed maximum of {MAX_GATE_OPTIONS} items"
            )));
        }

        let mut seen = HashSet::with_capacity(input.options.len());
        let mut options = Vec::with_capacity(input.options.len());
        for raw in &input.options {
            let opt = validate_bounded_text("option", raw, MAX_GATE_OPTION_BYTES)?;
            if !seen.insert(opt.clone()) {
                return Err(OrchError::InvalidParams(format!(
                    "duplicate gate option '{opt}'"
                )));
            }
            options.push(opt);
        }

        let options_json = if options.is_empty() {
            None
        } else {
            Some(
                serde_json::to_string(&options)
                    .map_err(|err| OrchError::Db(format!("serialize gate options: {err}")))?,
            )
        };

        let id = new_gate_id()?;
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = get_task_in_conn(&tx, &input.task_id)?;
        if let Some(ref raw_run_id) = input.run_id {
            let explicit_run = raw_run_id.trim();
            if explicit_run.is_empty() {
                return Err(OrchError::InvalidParams("runId must not be empty".into()));
            }
            if explicit_run != task.run_id {
                return Err(OrchError::InvalidParams(format!(
                    "task '{}' belongs to run '{}', not '{explicit_run}'",
                    task.id, task.run_id
                )));
            }
        }
        require_open_run_in_conn(&tx, &task.run_id)?;

        if matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled) {
            return Err(OrchError::InvalidTransition(format!(
                "cannot create gate on task '{}' with terminal status '{}'",
                task.id,
                task.status.as_str()
            )));
        }

        if input.stage == GateStage::PreDispatch {
            let active_dispatch: Option<String> = tx
                .query_row(
                    "SELECT id FROM dispatches WHERE task_id = ?1 AND status = 'active' LIMIT 1",
                    [&task.id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(dsp_id) = active_dispatch {
                return Err(OrchError::DispatchActive(format!(
                    "cannot create pre_dispatch gate on task '{}' while dispatch '{dsp_id}' is active",
                    task.id
                )));
            }
            if task.status == TaskStatus::InProgress {
                return Err(OrchError::InvalidTransition(format!(
                    "cannot create pre_dispatch gate on task '{}' while status is 'in_progress'",
                    task.id
                )));
            }
        }

        tx.execute(
            "INSERT INTO gates (
                id, run_id, task_id, stage, question, options_json, status,
                resolution, resolved_by_pane_id, superseded_by_dispatch_id,
                created_at_ms, resolved_at_ms
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', NULL, NULL, NULL, ?7, NULL)",
            params![
                id,
                task.run_id,
                task.id,
                input.stage.as_str(),
                question,
                options_json,
                now
            ],
        )?;
        tx.commit()?;

        Ok(Gate {
            id,
            run_id: task.run_id,
            task_id: task.id,
            stage: input.stage,
            question,
            options,
            status: GateStatus::Pending,
            resolution: None,
            resolved_by_pane_id: None,
            superseded_by_dispatch_id: None,
            created_at_ms: now,
            resolved_at_ms: None,
        })
    }

    pub fn gate_get(&self, gate_id: &str) -> Result<Gate> {
        get_gate_in_conn(self.conn(), gate_id)
    }

    pub fn gate_list(&self, input: ListGatesInput) -> Result<Vec<Gate>> {
        let run = get_run_in_conn(self.conn(), &input.run_id)?;
        let mut sql = format!("SELECT {GATE_SELECT_COLUMNS} FROM gates WHERE run_id = ?1");
        let mut bind_values: Vec<SqlValue> = vec![SqlValue::Text(run.id.clone())];
        let mut idx = 2usize;

        if let Some(ref raw_task_id) = input.task_id {
            let task = get_task_in_conn(self.conn(), raw_task_id)?;
            if task.run_id != run.id {
                return Err(OrchError::InvalidParams(format!(
                    "task '{}' belongs to run '{}', not '{}'",
                    task.id, task.run_id, run.id
                )));
            }
            sql.push_str(&format!(" AND task_id = ?{idx}"));
            bind_values.push(SqlValue::Text(task.id));
            idx += 1;
        }

        if let Some(status) = input.status {
            sql.push_str(&format!(" AND status = ?{idx}"));
            bind_values.push(SqlValue::Text(status.as_str().to_owned()));
        }

        sql.push_str(" ORDER BY created_at_ms ASC, rowid ASC");

        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(bind_values), row_to_gate)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn gate_resolve(&mut self, input: ResolveGateInput) -> Result<ResolveGateResult> {
        if input.status == GateStatus::Pending {
            return Err(OrchError::InvalidParams(
                "gate resolution status cannot be 'pending'".into(),
            ));
        }
        let resolution =
            validate_bounded_text("resolution", &input.resolution, MAX_GATE_RESOLUTION_BYTES)?;
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gate = get_gate_in_conn(&tx, &input.gate_id)?;
        require_open_run_in_conn(&tx, &gate.run_id)?;

        if let Some(ref dsp_id) = gate.superseded_by_dispatch_id {
            return Err(OrchError::AlreadySettled(format!(
                "gate '{}' was already superseded by dispatch '{dsp_id}'",
                gate.id
            )));
        }

        match gate.status {
            GateStatus::Pending => {}
            GateStatus::Rejected if input.status == GateStatus::Cancelled => {}
            _ => {
                return Err(OrchError::AlreadySettled(format!(
                    "gate '{}' already resolved with status '{}'",
                    gate.id,
                    gate.status.as_str()
                )));
            }
        }

        let task = get_task_in_conn(&tx, &gate.task_id)?;
        if matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled) {
            return Err(OrchError::InvalidTransition(format!(
                "cannot resolve gate '{}' on task '{}' with terminal status '{}'",
                gate.id,
                task.id,
                task.status.as_str()
            )));
        }

        if gate.stage == GateStage::PostCompletion
            && matches!(input.status, GateStatus::Approved | GateStatus::Rejected)
        {
            let active_dispatch: Option<String> = tx
                .query_row(
                    "SELECT id FROM dispatches WHERE task_id = ?1 AND status = 'active' LIMIT 1",
                    [&task.id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(dsp_id) = active_dispatch {
                return Err(OrchError::DispatchActive(format!(
                    "cannot resolve post_completion gate '{}' while dispatch '{dsp_id}' is active",
                    gate.id
                )));
            }
            if task.status != TaskStatus::InProgress {
                return Err(OrchError::InvalidTransition(format!(
                    "cannot resolve post_completion gate '{}' while task '{}' status is '{}' (expected 'in_progress')",
                    gate.id,
                    task.id,
                    task.status.as_str()
                )));
            }
        }

        if input.status == GateStatus::Approved
            && !gate.options.is_empty()
            && !gate.options.iter().any(|opt| opt == &resolution)
        {
            return Err(OrchError::InvalidParams(format!(
                "resolution '{resolution}' does not match allowed gate options: {}",
                gate.options.join(", ")
            )));
        }

        tx.execute(
            "UPDATE gates
             SET status = ?1, resolution = ?2, resolved_by_pane_id = ?3, resolved_at_ms = ?4
             WHERE id = ?5",
            params![
                input.status.as_str(),
                resolution,
                input.resolved_by_pane_id.map(i64::from),
                now,
                gate.id
            ],
        )?;

        gate.status = input.status;
        gate.resolution = Some(resolution);
        gate.resolved_by_pane_id = input.resolved_by_pane_id;
        gate.resolved_at_ms = Some(now);

        reconcile_task_after_gate_resolve_in_tx(&tx, &gate, now)?;
        let task = get_task_in_conn(&tx, &gate.task_id)?;
        tx.commit()?;

        Ok(ResolveGateResult { gate, task })
    }
}
