use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::Store;
use crate::dispatches::{get_dispatch_in_conn, settle_dispatch_in_tx};
use crate::error::{OrchError, Result};
use crate::ids::{new_worker_id, now_ms};
use crate::model::{
    AbandonWorkerInput, AbandonWorkerResult, DispatchStatus, MAX_SUMMARY_BYTES,
    RegisterWorkerInput, SettleDispatchInput, TerminalState, Worker, bool_from_i64, u32_from_i64,
    validate_bounded_text, validate_optional_bounded_text,
};
use crate::runs::{get_run_in_conn, require_open_run_in_conn};

const WORKER_COLS: &str = "id, run_id, dispatch_id, parent_pane_id, pane_id, tab_id, space_id,
    worktree_path, worktree_name, project_id, agent, terminal_state,
    created_at_ms, released_at_ms, owns_terminal, retained, abandoned_at_ms";

const WORKER_COLS_W: &str = "w.id, w.run_id, w.dispatch_id, w.parent_pane_id, w.pane_id, w.tab_id, w.space_id,
    w.worktree_path, w.worktree_name, w.project_id, w.agent, w.terminal_state,
    w.created_at_ms, w.released_at_ms, w.owns_terminal, w.retained, w.abandoned_at_ms";

fn row_to_worker(row: &Row<'_>) -> rusqlite::Result<Worker> {
    let state_raw: String = row.get(11)?;
    let terminal_state = TerminalState::parse(&state_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let parent_raw: Option<i64> = row.get(3)?;
    let parent_pane_id = parent_raw
        .map(|v| u32_from_i64("parent_pane_id", v))
        .transpose()?;
    Ok(Worker {
        id: row.get(0)?,
        run_id: row.get(1)?,
        dispatch_id: row.get(2)?,
        parent_pane_id,
        pane_id: u32_from_i64("pane_id", row.get(4)?)?,
        tab_id: u32_from_i64("tab_id", row.get(5)?)?,
        space_id: row.get(6)?,
        worktree_path: row.get(7)?,
        worktree_name: row.get(8)?,
        project_id: row.get(9)?,
        agent: row.get(10)?,
        terminal_state,
        created_at_ms: row.get(12)?,
        released_at_ms: row.get(13)?,
        owns_terminal: bool_from_i64("owns_terminal", row.get(14)?)?,
        retained: bool_from_i64("retained", row.get(15)?)?,
        abandoned_at_ms: row.get(16)?,
    })
}

pub(crate) fn get_worker_by_dispatch_in_conn(
    conn: &Connection,
    dispatch_id: &str,
) -> Result<Worker> {
    let trimmed = dispatch_id.trim();
    if trimmed.is_empty() {
        return Err(OrchError::InvalidParams(
            "dispatchId must not be empty".into(),
        ));
    }
    conn.query_row(
        &format!("SELECT {WORKER_COLS} FROM workers WHERE dispatch_id = ?1"),
        [trimmed],
        row_to_worker,
    )
    .optional()?
    .ok_or_else(|| OrchError::WorkerNotFound(format!("worker for dispatch '{trimmed}' was not found")))
}

pub(crate) fn list_workers_for_run_in_conn(
    conn: &Connection,
    run_id: &str,
) -> Result<Vec<Worker>> {
    let run = get_run_in_conn(conn, run_id)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {WORKER_COLS}
         FROM workers
         WHERE run_id = ?1
         ORDER BY created_at_ms ASC, rowid ASC"
    ))?;
    let rows = stmt.query_map([&run.id], row_to_worker)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

/// Checks caller pane authority if a worker row is registered for `dispatch_id`.
pub(crate) fn verify_worker_pane_in_conn(
    conn: &Connection,
    dispatch_id: &str,
    caller_pane_id: Option<u32>,
) -> Result<()> {
    let worker = conn
        .query_row(
            &format!("SELECT {WORKER_COLS} FROM workers WHERE dispatch_id = ?1"),
            [dispatch_id],
            row_to_worker,
        )
        .optional()?;
    if let Some(w) = worker {
        if caller_pane_id != Some(w.pane_id) {
            return Err(OrchError::WrongTerminal(format!(
                "dispatch '{dispatch_id}' belongs to pane {}, got {:?}",
                w.pane_id, caller_pane_id
            )));
        }
    }
    Ok(())
}

impl Store {
    pub fn worker_register(&mut self, input: RegisterWorkerInput) -> Result<Worker> {
        let space_id = validate_bounded_text("spaceId", &input.space_id, 256)?;
        let worktree_path = validate_bounded_text("worktreePath", &input.worktree_path, 4_096)?;
        let worktree_name =
            validate_optional_bounded_text("worktreeName", input.worktree_name.as_deref(), 256)?;
        let project_id =
            validate_optional_bounded_text("projectId", input.project_id.as_deref(), 256)?;
        let agent = validate_bounded_text("agent", &input.agent, 256)?;

        let id = new_worker_id()?;
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let run = require_open_run_in_conn(&tx, &input.run_id)?;
        let dispatch = get_dispatch_in_conn(&tx, &input.dispatch_id)?;
        if dispatch.run_id != run.id {
            return Err(OrchError::InvalidParams(format!(
                "dispatch '{}' belongs to run '{}', expected '{}'",
                dispatch.id, dispatch.run_id, run.id
            )));
        }
        if dispatch.status != DispatchStatus::Active {
            return Err(OrchError::AlreadySettled(format!(
                "dispatch '{}' is not active",
                dispatch.id
            )));
        }

        let existing_pane: Option<i64> = tx
            .query_row(
                "SELECT pane_id FROM workers WHERE dispatch_id = ?1 LIMIT 1",
                [&dispatch.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(pane) = existing_pane {
            return Err(OrchError::DispatchActive(format!(
                "dispatch '{}' is already registered on pane {pane}",
                dispatch.id
            )));
        }

        let pane_i64 = i64::from(input.pane_id);
        let coord_run: Option<String> = tx
            .query_row(
                "SELECT id FROM runs WHERE coordinator_pane_id = ?1 AND status = 'open' LIMIT 1",
                [pane_i64],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(coord_run_id) = coord_run {
            return Err(OrchError::WrongTerminal(format!(
                "pane {} is bound as coordinator for open run '{coord_run_id}'",
                input.pane_id
            )));
        }

        let active_on_pane: Option<String> = tx
            .query_row(
                "SELECT w.dispatch_id
                 FROM workers w
                 JOIN dispatches d ON d.id = w.dispatch_id
                 JOIN runs r ON r.id = w.run_id
                 WHERE w.pane_id = ?1
                   AND d.status = 'active'
                   AND r.status = 'open'
                 LIMIT 1",
                [pane_i64],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(active_dsp) = active_on_pane {
            return Err(OrchError::DispatchActive(format!(
                "pane {} already hosts active dispatch '{active_dsp}'",
                input.pane_id
            )));
        }

        let abandoned_on_pane: Option<String> = tx
            .query_row(
                "SELECT w.dispatch_id
                 FROM workers w
                 JOIN runs r ON r.id = w.run_id
                 WHERE w.pane_id = ?1
                   AND w.abandoned_at_ms IS NOT NULL
                   AND w.terminal_state != 'released'
                   AND r.status = 'open'
                 LIMIT 1",
                [pane_i64],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(abandoned_dsp) = abandoned_on_pane {
            return Err(OrchError::InvalidTransition(format!(
                "pane {} still holds unreleased abandoned dispatch '{abandoned_dsp}'",
                input.pane_id
            )));
        }

        tx.execute(
            "INSERT INTO workers (
                id, run_id, dispatch_id, parent_pane_id, pane_id, tab_id, space_id,
                worktree_path, worktree_name, project_id, agent, terminal_state,
                created_at_ms, released_at_ms, owns_terminal, retained, abandoned_at_ms
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'live', ?12, NULL, 1, 0, NULL)",
            params![
                id,
                run.id,
                dispatch.id,
                input.parent_pane_id.map(i64::from),
                pane_i64,
                i64::from(input.tab_id),
                space_id,
                worktree_path,
                worktree_name,
                project_id,
                agent,
                now
            ],
        )?;
        tx.commit()?;

        Ok(Worker {
            id,
            run_id: run.id,
            dispatch_id: dispatch.id,
            parent_pane_id: input.parent_pane_id,
            pane_id: input.pane_id,
            tab_id: input.tab_id,
            space_id,
            worktree_path,
            worktree_name,
            project_id,
            agent,
            terminal_state: TerminalState::Live,
            created_at_ms: now,
            released_at_ms: None,
            owns_terminal: true,
            retained: false,
            abandoned_at_ms: None,
        })
    }

    pub fn worker_get_by_dispatch(&self, dispatch_id: &str) -> Result<Worker> {
        get_worker_by_dispatch_in_conn(self.conn(), dispatch_id)
    }

    pub fn worker_active_for_pane(&self, pane_id: u32) -> Result<Option<Worker>> {
        self.conn()
            .query_row(
                &format!(
                    "SELECT {WORKER_COLS_W}
                     FROM workers w
                     JOIN dispatches d ON d.id = w.dispatch_id
                     JOIN runs r ON r.id = w.run_id
                     WHERE w.pane_id = ?1
                       AND d.status = 'active'
                       AND r.status = 'open'
                     ORDER BY w.created_at_ms DESC, w.rowid DESC
                     LIMIT 1"
                ),
                [i64::from(pane_id)],
                row_to_worker,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn worker_has_non_released_in_open_run(&self, pane_id: u32) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT EXISTS(
                     SELECT 1
                     FROM workers w
                     JOIN runs r ON r.id = w.run_id
                     WHERE w.pane_id = ?1
                       AND w.terminal_state != 'released'
                       AND r.status = 'open'
                 )",
                [i64::from(pane_id)],
                |row| row.get::<_, i64>(0),
            )
            .map(|flag| flag != 0)
            .map_err(Into::into)
    }

    pub fn worker_list_for_run(&self, run_id: &str) -> Result<Vec<Worker>> {
        list_workers_for_run_in_conn(self.conn(), run_id)
    }

    pub fn worker_list_non_released(&self) -> Result<Vec<Worker>> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {WORKER_COLS}
             FROM workers
             WHERE terminal_state != 'released'
             ORDER BY created_at_ms ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([], row_to_worker)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn worker_mark_stopped(&mut self, dispatch_id: &str) -> Result<Worker> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut worker = get_worker_by_dispatch_in_conn(&tx, dispatch_id)?;
        match worker.terminal_state {
            TerminalState::Released => {
                return Err(OrchError::InvalidTransition(format!(
                    "worker for dispatch '{}' is already released",
                    worker.dispatch_id
                )));
            }
            TerminalState::Stopped => return Ok(worker),
            TerminalState::Live => {}
        }
        tx.execute(
            "UPDATE workers SET terminal_state = 'stopped' WHERE id = ?1",
            [&worker.id],
        )?;
        tx.commit()?;
        worker.terminal_state = TerminalState::Stopped;
        Ok(worker)
    }

    pub fn worker_mark_released(&mut self, dispatch_id: &str) -> Result<Worker> {
        let now = now_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut worker = get_worker_by_dispatch_in_conn(&tx, dispatch_id)?;
        if worker.terminal_state == TerminalState::Released {
            return Err(OrchError::InvalidTransition(format!(
                "worker for dispatch '{}' is already released",
                worker.dispatch_id
            )));
        }
        let dispatch = get_dispatch_in_conn(&tx, &worker.dispatch_id)?;
        if dispatch.status == DispatchStatus::Active {
            return Err(OrchError::DispatchNotSettled(format!(
                "dispatch '{}' is still active; wait for settlement or stop worker before releasing",
                dispatch.id
            )));
        }
        tx.execute(
            "UPDATE workers SET terminal_state = 'released', retained = 0, released_at_ms = ?1 WHERE id = ?2",
            params![now, worker.id],
        )?;
        tx.commit()?;
        worker.terminal_state = TerminalState::Released;
        worker.retained = false;
        worker.released_at_ms = Some(now);
        Ok(worker)
    }

    pub fn worker_retain(&mut self, dispatch_id: &str) -> Result<Worker> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut worker = get_worker_by_dispatch_in_conn(&tx, dispatch_id)?;
        if worker.terminal_state == TerminalState::Released {
            return Err(OrchError::InvalidTransition(format!(
                "cannot retain released worker for dispatch '{}'",
                worker.dispatch_id
            )));
        }
        if !worker.retained {
            tx.execute("UPDATE workers SET retained = 1 WHERE id = ?1", [&worker.id])?;
            worker.retained = true;
        }
        tx.commit()?;
        Ok(worker)
    }

    pub fn worker_abandon(&mut self, input: AbandonWorkerInput) -> Result<AbandonWorkerResult> {
        let summary = validate_optional_bounded_text("reason", input.reason.as_deref(), MAX_SUMMARY_BYTES)?
            .unwrap_or_else(|| "worker abandoned".to_owned());
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut worker = get_worker_by_dispatch_in_conn(&tx, &input.dispatch_id)?;
        require_open_run_in_conn(&tx, &worker.run_id)?;
        if worker.terminal_state == TerminalState::Released {
            return Err(OrchError::InvalidTransition(format!(
                "cannot abandon released worker for dispatch '{}'",
                worker.dispatch_id
            )));
        }
        let existing_dispatch = get_dispatch_in_conn(&tx, &worker.dispatch_id)?;
        if existing_dispatch.status != DispatchStatus::Active {
            return Err(OrchError::AlreadySettled(format!(
                "dispatch '{}' already settled with status '{}'",
                existing_dispatch.id,
                existing_dispatch.status.as_str()
            )));
        }

        let (dispatch, task, _) = settle_dispatch_in_tx(
            &tx,
            &existing_dispatch.id,
            SettleDispatchInput {
                status: DispatchStatus::Stopped,
                summary: Some(summary),
                files_modified: Vec::new(),
                report_path: None,
                failure_reason: Some("abandoned".into()),
            },
            now,
        )?;
        tx.execute(
            "UPDATE workers SET retained = 1, abandoned_at_ms = ?1 WHERE id = ?2",
            params![now, worker.id],
        )?;
        tx.commit()?;

        worker.retained = true;
        worker.abandoned_at_ms = Some(now);
        Ok(AbandonWorkerResult {
            worker,
            dispatch,
            task,
        })
    }
}
