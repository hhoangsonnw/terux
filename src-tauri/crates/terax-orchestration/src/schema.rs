use rusqlite::{Connection, TransactionBehavior};

use crate::error::{OrchError, Result};

pub const SCHEMA_VERSION: i32 = 1;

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

    let version: i32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    match version {
        0 => {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(V1_SCHEMA_SQL)?;
            tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
            tx.commit()?;
            Ok(())
        }
        v if v == SCHEMA_VERSION => Ok(()),
        v if v > SCHEMA_VERSION => Err(OrchError::SchemaTooNew {
            found: v,
            supported: SCHEMA_VERSION,
        }),
        v => Err(OrchError::Db(format!(
            "unexpected negative schema user_version: {v}"
        ))),
    }
}
