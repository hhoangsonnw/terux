use rusqlite::{Connection, TransactionBehavior};

use crate::error::{OrchError, Result};

pub const SCHEMA_VERSION: i32 = 2;

pub const V1_SCHEMA_SQL: &str = r#"
CREATE TABLE runs (
    id                  TEXT PRIMARY KEY,
    objective           TEXT NOT NULL,
    coordinator_pane_id INTEGER,
    status              TEXT NOT NULL CHECK (status IN ('open', 'closed')),
    created_at_ms       INTEGER NOT NULL,
    closed_at_ms        INTEGER
);

CREATE TABLE tasks (
    id                  TEXT PRIMARY KEY,
    run_id              TEXT NOT NULL REFERENCES runs(id),
    title               TEXT NOT NULL,
    spec                TEXT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('pending', 'in_progress', 'completed', 'failed', 'cancelled')),
    note                TEXT,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL
);

CREATE TABLE task_deps (
    task_id             TEXT NOT NULL REFERENCES tasks(id),
    depends_on_task_id  TEXT NOT NULL REFERENCES tasks(id),
    PRIMARY KEY (task_id, depends_on_task_id),
    CHECK (task_id != depends_on_task_id)
);

CREATE TABLE dispatches (
    id                  TEXT PRIMARY KEY,
    run_id              TEXT NOT NULL REFERENCES runs(id),
    task_id             TEXT NOT NULL REFERENCES tasks(id),
    attempt             INTEGER NOT NULL CHECK (attempt >= 1),
    parent_dispatch_id  TEXT REFERENCES dispatches(id),
    depth               INTEGER NOT NULL CHECK (depth BETWEEN 1 AND 3),
    status              TEXT NOT NULL CHECK (status IN ('active', 'succeeded', 'failed', 'stopped')),
    summary             TEXT,
    files_modified_json TEXT,
    report_path         TEXT,
    created_at_ms       INTEGER NOT NULL,
    settled_at_ms       INTEGER,
    UNIQUE (task_id, attempt)
);

CREATE TABLE workers (
    id                  TEXT PRIMARY KEY,
    run_id              TEXT NOT NULL REFERENCES runs(id),
    dispatch_id         TEXT NOT NULL UNIQUE REFERENCES dispatches(id),
    parent_pane_id      INTEGER,
    pane_id             INTEGER NOT NULL,
    tab_id              INTEGER NOT NULL,
    space_id            TEXT NOT NULL,
    worktree_path       TEXT NOT NULL,
    worktree_name       TEXT,
    project_id          TEXT,
    agent               TEXT NOT NULL,
    terminal_state      TEXT NOT NULL CHECK (terminal_state IN ('live', 'stopped', 'released')),
    created_at_ms       INTEGER NOT NULL,
    released_at_ms      INTEGER
);

CREATE TABLE messages (
    seq                   INTEGER PRIMARY KEY AUTOINCREMENT,
    id                    TEXT NOT NULL UNIQUE,
    run_id                TEXT NOT NULL REFERENCES runs(id),
    sender_role           TEXT NOT NULL CHECK (sender_role IN ('coordinator', 'worker', 'system')),
    sender_dispatch_id    TEXT REFERENCES dispatches(id),
    recipient_role        TEXT NOT NULL CHECK (recipient_role IN ('coordinator', 'worker')),
    recipient_dispatch_id TEXT REFERENCES dispatches(id),
    msg_type              TEXT NOT NULL CHECK (msg_type IN ('note', 'question', 'reply', 'escalation', 'worker_done')),
    body                  TEXT NOT NULL,
    reply_to_message_id   TEXT REFERENCES messages(id),
    metadata_json         TEXT,
    created_at_ms         INTEGER NOT NULL
);

CREATE TABLE deliveries (
    id                    TEXT PRIMARY KEY,
    run_id                TEXT NOT NULL REFERENCES runs(id),
    recipient_role        TEXT NOT NULL CHECK (recipient_role IN ('coordinator', 'worker')),
    recipient_dispatch_id TEXT REFERENCES dispatches(id),
    created_at_ms         INTEGER NOT NULL,
    acked_at_ms           INTEGER
);

CREATE TABLE delivery_messages (
    delivery_id           TEXT NOT NULL REFERENCES deliveries(id),
    message_seq           INTEGER NOT NULL UNIQUE REFERENCES messages(seq),
    PRIMARY KEY (delivery_id, message_seq)
);

CREATE INDEX idx_tasks_run_status
    ON tasks(run_id, status);

CREATE INDEX idx_task_deps_depends_on
    ON task_deps(depends_on_task_id);

CREATE UNIQUE INDEX idx_dispatches_one_active_per_task
    ON dispatches(task_id) WHERE status = 'active';

CREATE INDEX idx_dispatches_run_status
    ON dispatches(run_id, status);

CREATE INDEX idx_workers_run_pane
    ON workers(run_id, pane_id);

CREATE INDEX idx_workers_pane_terminal
    ON workers(pane_id, terminal_state);

CREATE INDEX idx_messages_inbox
    ON messages(run_id, recipient_role, recipient_dispatch_id, seq);

CREATE INDEX idx_messages_reply_to
    ON messages(reply_to_message_id) WHERE reply_to_message_id IS NOT NULL;

CREATE INDEX idx_deliveries_unacked
    ON deliveries(run_id, recipient_role, recipient_dispatch_id, acked_at_ms);
"#;

pub const V2_MIGRATION_SQL: &str = r#"
CREATE TABLE gates (
    id                        TEXT PRIMARY KEY,
    run_id                    TEXT NOT NULL REFERENCES runs(id),
    task_id                   TEXT NOT NULL REFERENCES tasks(id),
    stage                     TEXT NOT NULL CHECK (stage IN ('pre_dispatch', 'post_completion')),
    question                  TEXT NOT NULL,
    options_json              TEXT,
    status                    TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'rejected', 'cancelled')),
    resolution                TEXT,
    resolved_by_pane_id       INTEGER,
    superseded_by_dispatch_id TEXT REFERENCES dispatches(id),
    created_at_ms             INTEGER NOT NULL,
    resolved_at_ms            INTEGER,
    CHECK (
        (status = 'pending' AND resolution IS NULL AND resolved_at_ms IS NULL AND resolved_by_pane_id IS NULL)
        OR (status IN ('approved', 'rejected', 'cancelled') AND resolution IS NOT NULL AND resolved_at_ms IS NOT NULL)
    ),
    CHECK (
        superseded_by_dispatch_id IS NULL
        OR (stage = 'post_completion' AND status IN ('approved', 'rejected'))
    )
);

CREATE INDEX idx_gates_run_status
    ON gates(run_id, status);

CREATE INDEX idx_gates_task_stage
    ON gates(task_id, stage, status);

ALTER TABLE tasks ADD COLUMN post_gate_hold INTEGER NOT NULL DEFAULT 0 CHECK (post_gate_hold IN (0, 1));

ALTER TABLE dispatches ADD COLUMN retry_of_dispatch_id TEXT REFERENCES dispatches(id);
ALTER TABLE dispatches ADD COLUMN lease_ttl_ms INTEGER CHECK (lease_ttl_ms IS NULL OR lease_ttl_ms > 0);
ALTER TABLE dispatches ADD COLUMN last_heartbeat_at_ms INTEGER;
ALTER TABLE dispatches ADD COLUMN lease_expires_at_ms INTEGER;
ALTER TABLE dispatches ADD COLUMN heartbeat_phase TEXT;
ALTER TABLE dispatches ADD COLUMN failure_reason TEXT;

ALTER TABLE workers ADD COLUMN owns_terminal INTEGER NOT NULL DEFAULT 1 CHECK (owns_terminal IN (0, 1));
ALTER TABLE workers ADD COLUMN retained INTEGER NOT NULL DEFAULT 0 CHECK (retained IN (0, 1));
ALTER TABLE workers ADD COLUMN abandoned_at_ms INTEGER;
"#;

fn check_foreign_keys_in_tx(tx: &Connection) -> Result<()> {
    use rusqlite::OptionalExtension;
    let bad_table = tx
        .query_row("PRAGMA foreign_key_check;", [], |row| row.get::<_, String>(0))
        .optional()?;
    if let Some(table) = bad_table {
        return Err(OrchError::Db(format!(
            "foreign key violation detected in '{table}' after v2 migration"
        )));
    }
    Ok(())
}

pub(crate) fn configure_and_migrate(conn: &mut Connection, is_file_backed: bool) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
    if is_file_backed {
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL;", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(OrchError::Db(format!(
                "expected WAL journal mode, got '{mode}'"
            )));
        }
    }

    let initial_version: i32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    match initial_version {
        v if v == SCHEMA_VERSION => return Ok(()),
        v if v > SCHEMA_VERSION => {
            return Err(OrchError::SchemaTooNew {
                found: v,
                supported: SCHEMA_VERSION,
            });
        }
        v if v < 0 => {
            return Err(OrchError::Db(format!(
                "unexpected negative schema user_version: {v}"
            )));
        }
        _ => {}
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Re-read inside IMMEDIATE transaction to prevent TOCTOU races across concurrent opens.
    let version: i32 = tx.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    match version {
        0 => {
            tx.execute_batch(V1_SCHEMA_SQL)?;
            tx.execute_batch(V2_MIGRATION_SQL)?;
            tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
            tx.commit()?;
            Ok(())
        }
        1 => {
            tx.execute_batch(V2_MIGRATION_SQL)?;
            check_foreign_keys_in_tx(&tx)?;
            tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
            tx.commit()?;
            Ok(())
        }
        v if v == SCHEMA_VERSION => {
            tx.commit()?;
            Ok(())
        }
        v if v > SCHEMA_VERSION => Err(OrchError::SchemaTooNew {
            found: v,
            supported: SCHEMA_VERSION,
        }),
        v => Err(OrchError::Db(format!(
            "unexpected negative schema user_version: {v}"
        ))),
    }
}
