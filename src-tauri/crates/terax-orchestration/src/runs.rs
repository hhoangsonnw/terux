use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::Store;
use crate::dispatches::list_dispatches_for_run_in_conn;
use crate::error::{OrchError, Result};
use crate::gates::list_gates_for_run_in_conn;
use crate::ids::{new_run_id, now_ms};
use crate::model::{
    CreateRunInput, MAX_OBJECTIVE_BYTES, Run, RunStatus, RunSummary, u32_from_i64,
    validate_bounded_text,
};
use crate::tasks::list_tasks_in_conn;
use crate::workers::list_workers_for_run_in_conn;

pub(crate) fn row_to_run(row: &Row<'_>) -> rusqlite::Result<Run> {
    let status_raw: String = row.get(3)?;
    let status = RunStatus::parse(&status_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let coord_raw: Option<i64> = row.get(2)?;
    let coordinator_pane_id = coord_raw
        .map(|v| u32_from_i64("coordinator_pane_id", v))
        .transpose()?;
    Ok(Run {
        id: row.get(0)?,
        objective: row.get(1)?,
        coordinator_pane_id,
        status,
        created_at_ms: row.get(4)?,
        closed_at_ms: row.get(5)?,
    })
}

pub(crate) fn get_run_in_conn(conn: &Connection, run_id: &str) -> Result<Run> {
    let trimmed = run_id.trim();
    if trimmed.is_empty() {
        return Err(OrchError::InvalidParams("runId must not be empty".into()));
    }
    conn.query_row(
        "SELECT id, objective, coordinator_pane_id, status, created_at_ms, closed_at_ms
         FROM runs WHERE id = ?1",
        [trimmed],
        row_to_run,
    )
    .optional()?
    .ok_or_else(|| OrchError::RunNotFound(format!("orchestration run '{trimmed}' was not found")))
}

pub(crate) fn require_open_run_in_conn(conn: &Connection, run_id: &str) -> Result<Run> {
    let run = get_run_in_conn(conn, run_id)?;
    if run.status != RunStatus::Open {
        return Err(OrchError::RunClosed(format!(
            "orchestration run '{}' is closed",
            run.id
        )));
    }
    Ok(run)
}

impl Store {
    pub fn run_create(&mut self, input: CreateRunInput) -> Result<Run> {
        let objective = validate_bounded_text("objective", &input.objective, MAX_OBJECTIVE_BYTES)?;
        let id = new_run_id()?;
        let created_at_ms = now_ms();
        let coord = input.coordinator_pane_id.map(i64::from);

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO runs (id, objective, coordinator_pane_id, status, created_at_ms, closed_at_ms)
             VALUES (?1, ?2, ?3, 'open', ?4, NULL)",
            params![id, objective, coord, created_at_ms],
        )?;
        tx.commit()?;

        Ok(Run {
            id,
            objective,
            coordinator_pane_id: input.coordinator_pane_id,
            status: RunStatus::Open,
            created_at_ms,
            closed_at_ms: None,
        })
    }

    pub fn run_get(&self, run_id: &str) -> Result<Run> {
        get_run_in_conn(self.conn(), run_id)
    }

    pub fn run_list(&self, status: Option<RunStatus>) -> Result<Vec<Run>> {
        let mut stmt = match status {
            Some(_) => self.conn().prepare(
                "SELECT id, objective, coordinator_pane_id, status, created_at_ms, closed_at_ms
                 FROM runs WHERE status = ?1 ORDER BY created_at_ms DESC, rowid DESC",
            )?,
            None => self.conn().prepare(
                "SELECT id, objective, coordinator_pane_id, status, created_at_ms, closed_at_ms
                 FROM runs ORDER BY created_at_ms DESC, rowid DESC",
            )?,
        };
        let rows = match status {
            Some(st) => stmt.query_map([st.as_str()], row_to_run)?,
            None => stmt.query_map([], row_to_run)?,
        };
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn run_for_coordinator_pane(&self, pane_id: u32) -> Result<Option<Run>> {
        self.conn()
            .query_row(
                "SELECT id, objective, coordinator_pane_id, status, created_at_ms, closed_at_ms
                 FROM runs
                 WHERE coordinator_pane_id = ?1 AND status = 'open'
                 ORDER BY created_at_ms DESC, rowid DESC
                 LIMIT 1",
                [i64::from(pane_id)],
                row_to_run,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn run_show(&self, run_id: &str) -> Result<RunSummary> {
        let tx = self.conn().unchecked_transaction()?;
        let run = get_run_in_conn(&tx, run_id)?;
        let tasks = list_tasks_in_conn(&tx, &run.id, None)?;
        let dispatches = list_dispatches_for_run_in_conn(&tx, &run.id)?;
        let workers = list_workers_for_run_in_conn(&tx, &run.id)?;
        let gates = list_gates_for_run_in_conn(&tx, &run.id)?;
        Ok(RunSummary {
            run,
            tasks,
            dispatches,
            workers,
            gates,
        })
    }

    pub fn run_close(&mut self, run_id: &str) -> Result<Run> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut run = get_run_in_conn(&tx, run_id)?;
        if run.status == RunStatus::Closed {
            return Err(OrchError::InvalidTransition(format!(
                "orchestration run '{}' is already closed",
                run.id
            )));
        }
        let closed_at_ms = now_ms();
        tx.execute(
            "UPDATE runs SET status = 'closed', closed_at_ms = ?1 WHERE id = ?2",
            params![closed_at_ms, run.id],
        )?;
        tx.commit()?;
        run.status = RunStatus::Closed;
        run.closed_at_ms = Some(closed_at_ms);
        Ok(run)
    }
}
