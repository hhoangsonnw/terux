use std::collections::{BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::Store;
use crate::error::{OrchError, Result};
use crate::gates::{
    cancel_pending_gates_for_task_in_tx, check_manual_completion_gates_in_conn,
    check_no_rejected_post_gates_in_conn, check_pre_dispatch_gates_in_conn,
};
use crate::ids::{new_task_id, now_ms};
use crate::model::{
    CreateTaskInput, MAX_NOTE_BYTES, MAX_SPEC_BYTES, MAX_TITLE_BYTES, Task, TaskStatus,
    UpdateTaskInput, validate_bounded_text, validate_optional_bounded_text,
};
use crate::runs::{get_run_in_conn, require_open_run_in_conn};

fn row_to_task(row: &Row<'_>) -> rusqlite::Result<Task> {
    let status_raw: String = row.get(4)?;
    let status = TaskStatus::parse(&status_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(Task {
        id: row.get(0)?,
        run_id: row.get(1)?,
        title: row.get(2)?,
        spec: row.get(3)?,
        status,
        note: row.get(5)?,
        deps: Vec::new(),
        created_at_ms: row.get(6)?,
        updated_at_ms: row.get(7)?,
    })
}

pub(crate) fn get_task_in_conn(conn: &Connection, task_id: &str) -> Result<Task> {
    let trimmed = task_id.trim();
    if trimmed.is_empty() {
        return Err(OrchError::InvalidParams("taskId must not be empty".into()));
    }
    let mut task = conn
        .query_row(
            "SELECT id, run_id, title, spec, status, note, created_at_ms, updated_at_ms
             FROM tasks WHERE id = ?1",
            [trimmed],
            row_to_task,
        )
        .optional()?
        .ok_or_else(|| OrchError::TaskNotFound(format!("task '{trimmed}' was not found")))?;

    let mut dep_stmt = conn.prepare(
        "SELECT depends_on_task_id FROM task_deps WHERE task_id = ?1 ORDER BY depends_on_task_id ASC",
    )?;
    task.deps = dep_stmt
        .query_map([&task.id], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(task)
}

pub(crate) fn list_tasks_in_conn(
    conn: &Connection,
    run_id: &str,
    status: Option<TaskStatus>,
) -> Result<Vec<Task>> {
    let run = get_run_in_conn(conn, run_id)?;
    let mut stmt = match status {
        Some(_) => conn.prepare(
            "SELECT id, run_id, title, spec, status, note, created_at_ms, updated_at_ms
             FROM tasks
             WHERE run_id = ?1 AND status = ?2
             ORDER BY created_at_ms ASC, rowid ASC",
        )?,
        None => conn.prepare(
            "SELECT id, run_id, title, spec, status, note, created_at_ms, updated_at_ms
             FROM tasks
             WHERE run_id = ?1
             ORDER BY created_at_ms ASC, rowid ASC",
        )?,
    };
    let mut tasks = match status {
        Some(st) => stmt
            .query_map(params![run.id, st.as_str()], row_to_task)?
            .collect::<std::result::Result<Vec<_>, _>>()?,
        None => stmt
            .query_map([&run.id], row_to_task)?
            .collect::<std::result::Result<Vec<_>, _>>()?,
    };

    if tasks.is_empty() {
        return Ok(tasks);
    }

    let mut deps_by_task: HashMap<String, Vec<String>> = HashMap::new();
    let mut dep_stmt = conn.prepare(
        "SELECT d.task_id, d.depends_on_task_id
         FROM task_deps d
         JOIN tasks t ON t.id = d.task_id
         WHERE t.run_id = ?1
         ORDER BY d.depends_on_task_id ASC",
    )?;
    let dep_rows = dep_stmt.query_map([&run.id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for pair in dep_rows {
        let (tid, dep_id) = pair?;
        deps_by_task.entry(tid).or_default().push(dep_id);
    }
    for task in &mut tasks {
        if let Some(deps) = deps_by_task.remove(&task.id) {
            task.deps = deps;
        }
    }
    Ok(tasks)
}

pub(crate) fn check_task_dependencies_completed_in_conn(
    conn: &Connection,
    task_id: &str,
) -> Result<()> {
    let mut dep_stmt = conn.prepare(
        "SELECT t.id
         FROM task_deps d
         JOIN tasks t ON t.id = d.depends_on_task_id
         WHERE d.task_id = ?1 AND t.status != 'completed'
         ORDER BY t.id ASC",
    )?;
    let blocking_deps: Vec<String> = dep_stmt
        .query_map([task_id], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if !blocking_deps.is_empty() {
        return Err(OrchError::DependenciesPending(format!(
            "task '{task_id}' is blocked by incomplete dependencies: {}",
            blocking_deps.join(", ")
        )));
    }
    Ok(())
}

pub(crate) fn is_task_in_post_gate_hold_in_conn(
    conn: &Connection,
    task_id: &str,
) -> Result<bool> {
    let hold: Option<(String, i64)> = conn
        .query_row(
            "SELECT status, post_gate_hold FROM tasks WHERE id = ?1",
            [task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(matches!(hold, Some((ref status, 1)) if status == "in_progress"))
}

fn is_valid_manual_transition(from: TaskStatus, to: TaskStatus) -> bool {
    matches!(
        (from, to),
        (
            TaskStatus::Pending,
            TaskStatus::InProgress | TaskStatus::Cancelled
        ) | (
            TaskStatus::InProgress,
            TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled
        ) | (
            TaskStatus::Failed,
            TaskStatus::InProgress | TaskStatus::Cancelled
        )
    )
}

impl Store {
    pub fn task_create(&mut self, input: CreateTaskInput) -> Result<Task> {
        let title = validate_bounded_text("title", &input.title, MAX_TITLE_BYTES)?;
        let spec = validate_bounded_text("spec", &input.spec, MAX_SPEC_BYTES)?;

        let mut dedup_deps = BTreeSet::new();
        for raw_dep in &input.deps {
            let dep = validate_bounded_text("dependency taskId", raw_dep, 128)?;
            dedup_deps.insert(dep);
        }
        let deps: Vec<String> = dedup_deps.into_iter().collect();

        let id = new_task_id()?;
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let run = require_open_run_in_conn(&tx, &input.run_id)?;

        for dep_id in &deps {
            let dep_run: Option<String> = tx
                .query_row(
                    "SELECT run_id FROM tasks WHERE id = ?1",
                    [dep_id],
                    |row| row.get(0),
                )
                .optional()?;
            if dep_run.as_deref() != Some(run.id.as_str()) {
                return Err(OrchError::DependencyNotFound(format!(
                    "dependency task '{dep_id}' was not found in run '{}'",
                    run.id
                )));
            }
        }

        tx.execute(
            "INSERT INTO tasks (id, run_id, title, spec, status, note, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, 'pending', NULL, ?5, ?5)",
            params![id, run.id, title, spec, now],
        )?;
        for dep_id in &deps {
            tx.execute(
                "INSERT INTO task_deps (task_id, depends_on_task_id) VALUES (?1, ?2)",
                params![id, dep_id],
            )?;
        }
        tx.commit()?;

        Ok(Task {
            id,
            run_id: run.id,
            title,
            spec,
            status: TaskStatus::Pending,
            note: None,
            deps,
            created_at_ms: now,
            updated_at_ms: now,
        })
    }

    pub fn task_get(&self, task_id: &str) -> Result<Task> {
        get_task_in_conn(self.conn(), task_id)
    }

    pub fn task_list(&self, run_id: &str, status: Option<TaskStatus>) -> Result<Vec<Task>> {
        list_tasks_in_conn(self.conn(), run_id, status)
    }

    pub fn task_update(&mut self, input: UpdateTaskInput) -> Result<Task> {
        let note = validate_optional_bounded_text("note", input.note.as_deref(), MAX_NOTE_BYTES)?;
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = get_task_in_conn(&tx, &input.task_id)?;
        require_open_run_in_conn(&tx, &task.run_id)?;

        let active_dispatch: Option<String> = tx
            .query_row(
                "SELECT id FROM dispatches WHERE task_id = ?1 AND status = 'active' LIMIT 1",
                [&task.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(dsp_id) = active_dispatch {
            return Err(OrchError::InvalidTransition(format!(
                "cannot manually update task '{}' while dispatch '{dsp_id}' is active",
                task.id
            )));
        }

        if !is_valid_manual_transition(task.status, input.status) {
            return Err(OrchError::InvalidTransition(format!(
                "cannot transition task '{}' from '{}' to '{}'",
                task.id,
                task.status.as_str(),
                input.status.as_str()
            )));
        }

        if matches!(input.status, TaskStatus::InProgress | TaskStatus::Completed) {
            check_task_dependencies_completed_in_conn(&tx, &task.id)?;
        }

        if input.status == TaskStatus::InProgress {
            check_pre_dispatch_gates_in_conn(&tx, &task.id)?;
            if task.status == TaskStatus::Failed {
                check_no_rejected_post_gates_in_conn(&tx, &task.id)?;
            }
        } else if input.status == TaskStatus::Completed {
            check_manual_completion_gates_in_conn(&tx, &task.id)?;
        } else if input.status == TaskStatus::Cancelled {
            cancel_pending_gates_for_task_in_tx(&tx, &task.id, now)?;
        }

        let next_note = note.or(task.note);
        tx.execute(
            "UPDATE tasks
             SET status = ?1, note = ?2, post_gate_hold = 0, updated_at_ms = ?3
             WHERE id = ?4",
            params![input.status.as_str(), next_note, now, task.id],
        )?;
        tx.commit()?;

        task.status = input.status;
        task.note = next_note;
        task.updated_at_ms = now;
        Ok(task)
    }
}
