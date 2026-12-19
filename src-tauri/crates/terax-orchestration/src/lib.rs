use std::fs;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

pub mod dispatches;
pub mod error;
pub mod gates;
pub mod hub;
pub mod ids;
pub mod mailbox;
pub mod model;
pub mod runs;
pub mod schema;
pub mod tasks;
pub mod workers;

#[cfg(test)]
mod tests_domain;
#[cfg(test)]
mod tests_gates;
#[cfg(test)]
mod tests_leases;
#[cfg(test)]
mod tests_mailbox;

pub use error::{OrchError, Result};
pub use hub::{Notifier, OrchHub};
pub use model::{
    AbandonWorkerInput, AbandonWorkerResult, AskQuestionInput, AskResult, AskStatus,
    CheckMailboxInput, CheckResult, CreateDispatchInput, CreateGateInput, CreateRunInput,
    CreateTaskInput, DEFAULT_LEASE_TTL_MS, Dispatch, DispatchStatus, ExpireLeaseResult, Gate,
    GateStage, GateStatus, ListGatesInput, MAX_CONCURRENT_WAITERS, MAX_DELIVERY_BATCH,
    MAX_FAILURE_REASON_BYTES, MAX_GATE_OPTION_BYTES, MAX_GATE_OPTIONS, MAX_GATE_QUESTION_BYTES,
    MAX_GATE_RESOLUTION_BYTES, MAX_HEARTBEAT_PHASE_BYTES, MAX_LEASE_TTL_MS,
    MAX_MESSAGE_BODY_BYTES, MAX_NOTE_BYTES, MAX_OBJECTIVE_BYTES, MAX_REPORT_PATH_BYTES,
    MAX_SERVER_WAIT_MS, MAX_SPEC_BYTES, MAX_SUMMARY_BYTES, MAX_TASK_ATTEMPTS, MAX_TITLE_BYTES,
    MAX_WORKER_DEPTH, MIN_LEASE_TTL_MS, Message, MessageType, RecipientRole, RegisterWorkerInput,
    ReplyMessageInput, ResolveGateInput, ResolveGateResult, Run, RunStatus, RunSummary,
    SendMessageInput, SenderRole, Task, TaskStatus, TerminalState, UpdateTaskInput, WaitGateResult,
    Worker, WorkerDoneInput, WorkerDoneResult, WorkerHeartbeatInput,
};
pub use schema::SCHEMA_VERSION;

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens (or creates) a file-backed orchestration SQLite database in WAL mode.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|err| {
                    OrchError::Db(format!(
                        "create orchestration directory {}: {err}",
                        parent.display()
                    ))
                })?;
            }
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Connection::open_with_flags(path, flags)?;
        schema::configure_and_migrate(&mut conn, true)?;
        Ok(Self { conn })
    }

    /// Opens an isolated in-memory orchestration database for deterministic tests.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        schema::configure_and_migrate(&mut conn, false)?;
        Ok(Self { conn })
    }

    pub fn schema_version(&self) -> Result<i32> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))?)
    }

    pub fn journal_mode(&self) -> Result<String> {
        Ok(self
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))?)
    }

    pub fn foreign_keys_enabled(&self) -> Result<bool> {
        let enabled: i64 = self
            .conn
            .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))?;
        Ok(enabled == 1)
    }

    #[allow(dead_code)]
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    #[allow(dead_code)]
    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn sqlite_objects(conn: &Connection, kind: &str) -> BTreeSet<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%'")
            .expect("prepare sqlite_master");
        stmt.query_map([kind], |row| row.get::<_, String>(0))
            .expect("query sqlite_master")
            .collect::<std::result::Result<BTreeSet<_>, _>>()
            .expect("collect names")
    }

    #[test]
    fn open_in_memory_initializes_schema_v2_and_all_tables() {
        let store = Store::open_in_memory().expect("open in-memory store");
        assert_eq!(store.schema_version().unwrap(), 2);
        assert!(store.foreign_keys_enabled().unwrap());

        let tables = sqlite_objects(store.conn(), "table");
        let expected_tables: BTreeSet<String> = [
            "runs",
            "tasks",
            "task_deps",
            "dispatches",
            "workers",
            "gates",
            "messages",
            "deliveries",
            "delivery_messages",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(tables, expected_tables);

        let indexes = sqlite_objects(store.conn(), "index");
        let expected_indexes: BTreeSet<String> = [
            "idx_tasks_run_status",
            "idx_task_deps_depends_on",
            "idx_dispatches_one_active_per_task",
            "idx_dispatches_run_status",
            "idx_workers_run_pane",
            "idx_workers_pane_terminal",
            "idx_gates_run_status",
            "idx_gates_task_stage",
            "idx_messages_inbox",
            "idx_messages_reply_to",
            "idx_deliveries_unacked",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(indexes, expected_indexes);
    }

    #[test]
    fn open_file_enables_wal_and_reopen_is_idempotent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("nested").join("orchestration.sqlite3");

        {
            let store = Store::open(&db_path).expect("initial file open");
            assert_eq!(store.schema_version().unwrap(), 2);
            assert!(store.journal_mode().unwrap().eq_ignore_ascii_case("wal"));
            assert!(store.foreign_keys_enabled().unwrap());

            store
                .conn()
                .execute(
                    "INSERT INTO runs (id, objective, coordinator_pane_id, status, created_at_ms)
                     VALUES (?1, ?2, ?3, 'open', ?4)",
                    rusqlite::params!["run_0000000000000001", "Verify persistence", 10i64, 1000i64],
                )
                .expect("insert run");
        }

        let reopened = Store::open(&db_path).expect("reopen file store");
        assert_eq!(reopened.schema_version().unwrap(), 2);
        assert!(reopened.journal_mode().unwrap().eq_ignore_ascii_case("wal"));
        let objective: String = reopened
            .conn()
            .query_row(
                "SELECT objective FROM runs WHERE id = ?1",
                ["run_0000000000000001"],
                |row| row.get(0),
            )
            .expect("query persisted run");
        assert_eq!(objective, "Verify persistence");
    }

    #[test]
    fn foreign_keys_are_enforced() {
        let store = Store::open_in_memory().expect("open store");
        let err = store
            .conn()
            .execute(
                "INSERT INTO tasks (id, run_id, title, spec, status, created_at_ms, updated_at_ms)
                 VALUES ('task_1', 'run_missing', 'Bad', 'Spec', 'pending', 1, 1)",
                [],
            )
            .unwrap_err();
        let wrapped: OrchError = err.into();
        assert_eq!(wrapped.code(), "db_error");
    }

    #[test]
    fn schema_constraints_enforce_single_active_dispatch_and_no_self_dep() {
        let store = Store::open_in_memory().expect("open store");
        let conn = store.conn();
        conn.execute(
            "INSERT INTO runs (id, objective, status, created_at_ms) VALUES ('run_1', 'Obj', 'open', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, run_id, title, spec, status, created_at_ms, updated_at_ms)
             VALUES ('task_1', 'run_1', 'T1', 'Spec 1', 'in_progress', 1, 1)",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO dispatches (id, run_id, task_id, attempt, depth, status, created_at_ms)
             VALUES ('dsp_1', 'run_1', 'task_1', 1, 1, 'active', 2)",
            [],
        )
        .unwrap();

        let dup_active = conn.execute(
            "INSERT INTO dispatches (id, run_id, task_id, attempt, depth, status, created_at_ms)
             VALUES ('dsp_2', 'run_1', 'task_1', 2, 1, 'active', 3)",
            [],
        );
        assert!(dup_active.is_err());

        conn.execute(
            "UPDATE dispatches SET status = 'failed', settled_at_ms = 4 WHERE id = 'dsp_1'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dispatches (id, run_id, task_id, attempt, depth, status, created_at_ms)
             VALUES ('dsp_2', 'run_1', 'task_1', 2, 1, 'active', 5)",
            [],
        )
        .unwrap();

        let self_dep = conn.execute(
            "INSERT INTO task_deps (task_id, depends_on_task_id) VALUES ('task_1', 'task_1')",
            [],
        );
        assert!(self_dep.is_err());
    }

    #[test]
    fn future_schema_version_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("future.sqlite3");
        {
            let store = Store::open(&db_path).expect("initial open");
            store.conn().execute_batch("PRAGMA user_version = 99;").unwrap();
        }
        let err_v3 = Store::open(&db_path).err().unwrap();
        assert_eq!(
            err_v3,
            OrchError::SchemaTooNew {
                found: 99,
                supported: 2
            }
        );
        assert_eq!(err_v3.code(), "schema_too_new");
        assert!(err_v3.to_string().contains("99"));

        // Boundary SCHEMA_VERSION + 1 via OrchHub::open and negative user_version.
        {
            let store = Store::open(dir.path().join("boundary.sqlite3")).unwrap();
            store.conn().execute_batch("PRAGMA user_version = 3;").unwrap();
        }
        assert_eq!(
            OrchHub::open(dir.path().join("boundary.sqlite3"))
                .err()
                .unwrap()
                .code(),
            "schema_too_new"
        );
        {
            let store = Store::open(dir.path().join("neg.sqlite3")).unwrap();
            store.conn().execute_batch("PRAGMA user_version = -1;").unwrap();
        }
        let neg_err = Store::open(dir.path().join("neg.sqlite3")).err().unwrap();
        assert_eq!(neg_err.code(), "db_error");
        assert!(neg_err.to_string().contains("-1"));
    }

    #[test]
    fn v1_corrupt_fk_rolls_back_and_v2_ddl_constraints_reject_invalid_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bad_v1 = dir.path().join("corrupt_v1.sqlite3");
        {
            let conn = rusqlite::Connection::open(&bad_v1).unwrap();
            conn.execute_batch(schema::V1_SCHEMA_SQL).unwrap();
            conn.execute_batch("PRAGMA user_version = 1;").unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
            conn.execute(
                "INSERT INTO tasks (id, run_id, title, spec, status, created_at_ms, updated_at_ms)
                 VALUES ('t_orphan', 'run_ghost', 'Bad', 'Spec', 'pending', 1, 1)",
                [],
            )
            .unwrap();
        }
        let err = Store::open(&bad_v1).err().unwrap();
        assert_eq!(err.code(), "db_error");
        assert!(err.to_string().contains("foreign key violation"));

        let verify = rusqlite::Connection::open(&bad_v1).unwrap();
        let ver: i32 = verify
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(ver, 1);
        assert!(!sqlite_objects(&verify, "table").contains("gates"));

        // Exercise v2 DDL CHECK and FK constraints.
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        conn.execute(
            "INSERT INTO runs (id, objective, status, created_at_ms) VALUES ('r1', 'Obj', 'open', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (id, run_id, title, spec, status, created_at_ms, updated_at_ms)
             VALUES ('t1', 'r1', 'T1', 'Spec', 'pending', 1, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dispatches (id, run_id, task_id, attempt, depth, status, lease_ttl_ms, created_at_ms)
             VALUES ('d1', 'r1', 't1', 1, 1, 'failed', 1000, 2)",
            [],
        )
        .unwrap();

        for bad_sql in [
            "INSERT INTO gates (id, run_id, task_id, stage, question, status, created_at_ms)
             VALUES ('g1', 'r1', 't1', 'mid_flight', 'Q', 'pending', 1)",
            "INSERT INTO gates (id, run_id, task_id, stage, question, status, resolution, created_at_ms)
             VALUES ('g2', 'r1', 't1', 'pre_dispatch', 'Q', 'pending', 'res', 1)",
            "INSERT INTO gates (id, run_id, task_id, stage, question, status, resolution, created_at_ms)
             VALUES ('g3', 'r1', 't1', 'pre_dispatch', 'Q', 'approved', NULL, 1)",
            "INSERT INTO gates (id, run_id, task_id, stage, question, status, superseded_by_dispatch_id, created_at_ms)
             VALUES ('g4', 'r1', 't1', 'post_completion', 'Q', 'pending', 'd1', 1)",
            "INSERT INTO gates (id, run_id, task_id, stage, question, status, resolution, superseded_by_dispatch_id, created_at_ms, resolved_at_ms)
             VALUES ('g5', 'r1', 't1', 'pre_dispatch', 'Q', 'rejected', 'no', 'd1', 1, 2)",
            "INSERT INTO dispatches (id, run_id, task_id, attempt, depth, status, lease_ttl_ms, created_at_ms)
             VALUES ('d_bad_ttl', 'r1', 't1', 2, 1, 'failed', 0, 2)",
            "INSERT INTO workers (id, run_id, dispatch_id, pane_id, tab_id, space_id, worktree_path, agent, terminal_state, owns_terminal, created_at_ms)
             VALUES ('w_bad', 'r1', 'd1', 1, 1, 'sp', '/tmp', 'codex', 'live', 2, 2)",
        ] {
            assert!(conn.execute(bad_sql, []).is_err(), "expected failure for: {bad_sql}");
        }
        assert!(ids::now_ms() > 0);
    }

    #[test]
    fn id_generators_format_prefixes_and_uniqueness() {
        let samples = [
            (ids::new_run_id().unwrap(), ids::new_run_id().unwrap(), "run_"),
            (ids::new_task_id().unwrap(), ids::new_task_id().unwrap(), "task_"),
            (
                ids::new_dispatch_id().unwrap(),
                ids::new_dispatch_id().unwrap(),
                "dsp_",
            ),
            (
                ids::new_worker_id().unwrap(),
                ids::new_worker_id().unwrap(),
                "wkr_",
            ),
            (
                ids::new_message_id().unwrap(),
                ids::new_message_id().unwrap(),
                "msg_",
            ),
            (
                ids::new_delivery_id().unwrap(),
                ids::new_delivery_id().unwrap(),
                "dlv_",
            ),
            (ids::new_gate_id().unwrap(), ids::new_gate_id().unwrap(), "gate_"),
        ];
        for (a, b, prefix) in samples {
            assert_ne!(a, b);
            for id in [&a, &b] {
                let hex = id.strip_prefix(prefix).expect("expected prefix");
                assert_eq!(hex.len(), 16);
                assert!(
                    hex.bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                );
            }
        }
    }

    #[test]
    fn error_codes_match_all_26_canonical_strings() {
        let cases = [
            (OrchError::InvalidParams("x".into()), "invalid_params"),
            (
                OrchError::SchemaTooNew {
                    found: 3,
                    supported: 2,
                },
                "schema_too_new",
            ),
            (OrchError::RunNotFound("x".into()), "run_not_found"),
            (OrchError::RunClosed("x".into()), "run_closed"),
            (OrchError::TaskNotFound("x".into()), "task_not_found"),
            (
                OrchError::DependencyNotFound("x".into()),
                "dependency_not_found",
            ),
            (
                OrchError::DependenciesPending("x".into()),
                "dependencies_pending",
            ),
            (
                OrchError::InvalidTransition("x".into()),
                "invalid_transition",
            ),
            (
                OrchError::DispatchNotFound("x".into()),
                "dispatch_not_found",
            ),
            (OrchError::DispatchActive("x".into()), "dispatch_active"),
            (
                OrchError::DispatchNotSettled("x".into()),
                "dispatch_not_settled",
            ),
            (OrchError::AlreadySettled("x".into()), "already_settled"),
            (OrchError::WorkerNotFound("x".into()), "worker_not_found"),
            (OrchError::MessageNotFound("x".into()), "message_not_found"),
            (
                OrchError::DeliveryNotFound("x".into()),
                "delivery_not_found",
            ),
            (OrchError::GateNotFound("x".into()), "gate_not_found"),
            (OrchError::GatePending("x".into()), "gate_pending"),
            (OrchError::GateRejected("x".into()), "gate_rejected"),
            (OrchError::ConsumerFenced("x".into()), "consumer_fenced"),
            (OrchError::WrongTerminal("x".into()), "wrong_terminal"),
            (OrchError::DepthExceeded { max: 3 }, "depth_exceeded"),
            (OrchError::RetryLimitExceeded { max: 3 }, "retry_limit_exceeded"),
            (OrchError::TooManyWaiters { max: 8 }, "too_many_waiters"),
            (
                OrchError::UnsupportedAgent("x".into()),
                "unsupported_agent",
            ),
            (
                OrchError::WorkerStartFailed("x".into()),
                "worker_start_failed",
            ),
            (OrchError::Db("x".into()), "db_error"),
        ];
        assert_eq!(cases.len(), 26);
        for (err, expected) in cases {
            assert_eq!(err.code(), expected);
            assert!(!err.to_string().is_empty());
        }
    }
}
