# Phase P4 Specification: Orchestration v1 + Sidebar Agent Tree

Status: Approved engineering specification for Parts 4B to 4I on `feat/orca-embed`.
Supersedes no existing decisions; implements Decisions 9, 10, and 17 in `DECISIONS.md`.

---

## 1. Overview & Scope (v1 vs v2)

### In Scope (v1)

1. **Pure Rust domain & persistence crate:** `src-tauri/crates/terax-orchestration` (`rusqlite` `0.44` with `bundled`, `serde`, `serde_json`, `getrandom`). Zero dependency on Tauri.
2. **Durable single-writer SQLite store:** Opened lazily on first orchestration request at `<app_data_dir>/orchestration.sqlite3`, configured with `PRAGMA journal_mode = WAL`, `PRAGMA foreign_keys = ON`, `PRAGMA busy_timeout = 5000`, `PRAGMA user_version = 1`. Held behind a single `Mutex` inside Terux; zero idle memory or background timers when unused.
3. **Orchestration domain:** Runs, acyclic Tasks (`depends_on`), Dispatches (single active attempt per Task), Workers (worktree or Space + PTY + agent launch), Mailbox (`send`, FIFO `check` with replay until `--ack`, blocking `ask`/`reply`, and `worker-done` settlement).
4. **Control protocol & CLI:** 18 new `orch.*` methods on the local control socket (`capabilities` count grows 33 -> 45 in 4E -> 51 in 4F), exposed under `terux orchestration` (alias `terux orch`) and documented in `terux-cli/SKILL.md` Section 6.
5. **Sidebar agent tree (Decision 17):** Lazy-loaded inside `web/src/features/projects/ProjectsView.tsx` so main startup JS adds `0 kB`. Renders live AI sessions per worktree (`Running`, `Asking`, `Finished`, `Exited`, `Failed`), nested in-session hook subagents (`session.subagents`), and nested P4 child workers (`parentPaneId`, depth <= 3). Clicking any row focuses its Space, tab, and pane.

### Deferred to v2 (Out of Scope)

- Decision gates (pre-action / post-action policy gates)
- Worker heartbeats and automatic lease expiry sweeps
- `worker-retain` and `worker-abandon` recovery flows
- Remote worker hosts (SSH/WSL orchestration placement)
- Same-terminal worker reuse across Dispatches
- Windows and Linux shell quoting parity (v1 targets POSIX zsh/bash on macOS)

---

## 2. IDs, Identity, and Hard Limits

### Prefixed ID Format

All entity IDs use `<prefix>_<16 lowercase hex chars>` backed by 8 bytes from `getrandom`:

| Entity | Prefix | Example |
|---|---|---|
| Run | `run_` | `run_a1b2c3d4e5f60718` |
| Task | `task_` | `task_0123456789abcdef` |
| Dispatch | `dsp_` | `dsp_fedcba9876543210` |
| Worker | `wkr_` | `wkr_1122334455667788` |
| Message | `msg_` | `msg_8877665544332211` |
| Delivery | `dlv_` | `dlv_00ff11ee22dd33cc` |

### Caller Identity Rules

- Control requests carry the authenticated `caller.pane_id` injected by Terux (`TERAX_PANE_ID`).
- **Coordinator binding:** `run-create` binds `runs.coordinator_pane_id = caller.pane_id` (requires a caller pane unless explicitly created without one by an internal harness, where `coordinator_pane_id` may be `NULL` in tests). Coordinator-scoped `check` and `reply` check coordinator identity when bound.
- **Dispatched worker authority:** `orch.worker.done`, worker-role `orch.message.ask`, and worker-role `orch.message.check` verify that `caller.pane_id` matches the active worker's `workers.pane_id` for the named `dispatchId` (or resolves caller's single active Dispatch from `caller.pane_id`). Calls from any other terminal fail with `wrong_terminal`.

### Hard Limits

| Parameter | Value | Enforcement / Fallback |
|---|---|---|
| `run.objective` length | `1..=4096` bytes (trimmed non-empty) | Rejected with `invalid_params` |
| `task.title` length | `1..=256` bytes (trimmed non-empty) | Rejected with `invalid_params` |
| `task.spec` length | `1..=65536` bytes (trimmed non-empty) | Rejected with `invalid_params` |
| `message.body` length | `1..=32768` bytes (non-empty) | Rejected with `invalid_params` |
| `worker_done.summary` length | `1..=8192` bytes (trimmed non-empty) | Rejected with `invalid_params` |
| Inline preamble limit | `24576` bytes | Spill full preamble/spec to `<app_data_dir>/orchestration/prompts/<dispatch_id>.md`; pass pointer prompt |
| Max nesting depth (`MAX_WORKER_DEPTH`) | `3` | Top-level worker is depth `1`; child worker of depth `3` fails with `depth_exceeded` |
| Server wait slice cap | `240_000` ms | Server clamps each `check`/`ask` wait to `<= 240_000` ms (fits under `MAX_TIMEOUT_MS = 300_000`) |
| CLI total wait cap | `3_600_000` ms | CLI loops 240 s server slices up to `--timeout-ms` (`<= 3_600_000` ms) |
| Max concurrent server waiters | `8` | Global atomic waiter guard; 9th waiter immediately fails with `too_many_waiters` |
| Max messages per delivery batch | `50` | Prevents exceeding the 1 MiB control framing cap |

---

## 3. SQLite Schema v1 (`PRAGMA user_version = 1`)

Connection pragmas set on every open before migrations:

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
```

Migration policy:
- `user_version == 0`: execute the v1 DDL below inside `BEGIN IMMEDIATE ... COMMIT` and execute `PRAGMA user_version = 1`.
- `user_version == 1`: verify schema version and continue (idempotent reopen).
- `user_version > 1`: close and return `schema_too_new` (refuse downgrades).

### v1 DDL

```sql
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
```

Same-run invariant on `task_deps`: `task_create` validates in Rust inside the write transaction that every `depends_on_task_id` exists in the same `run_id`. Since dependencies are supplied only at task creation time, every dependency points strictly backward in creation order, guaranteeing the Task graph is acyclic by construction.

---

## 4. State Machines & Invariants

### Entity Transitions

1. **Run (`runs.status`):**
   - `open -> closed` (sets `closed_at_ms`)
   - Terminal state: `closed` refuses new tasks, dispatches, workers, and messages (`run_closed`).

2. **Task (`tasks.status`):**
   - `pending -> in_progress` (allowed explicitly via `task-update` or automatically on `dispatch_create`)
   - `pending -> cancelled`
   - `in_progress -> completed` (atomic via `worker-done --outcome succeeded` or explicit `task-update` when no active dispatch)
   - `in_progress -> failed` (atomic via `worker-done --outcome failed`, `worker-stop`, or explicit `task-update`)
   - `in_progress -> cancelled` (only when no active dispatch remains)
   - `failed -> in_progress` (on retry dispatch creation or `task-update`)
   - `failed -> cancelled`
   - `completed`, `cancelled`: terminal (`invalid_transition` on any mutation).

3. **Dispatch (`dispatches.status`):**
   - `active -> succeeded` (via `worker-done --outcome succeeded`, sets Task `completed`)
   - `active -> failed` (via `worker-done --outcome failed`, sets Task `failed`)
   - `active -> stopped` (via `worker-stop`, sets Task `failed` unless explicitly cancelled)
   - All settled states (`succeeded`, `failed`, `stopped`) are terminal (`already_settled` on duplicate `worker-done` or `worker-stop`).
   - Only one `active` dispatch may exist per Task (`idx_dispatches_one_active_per_task`, returning `dispatch_active`). Creating a dispatch requires all `task_deps` dependencies to have `status = 'completed'` (`dependencies_pending` otherwise).

4. **Worker (`workers.terminal_state`):**
   - `live -> stopped` (when `worker-stop` terminates the PTY or PTY exits)
   - `live -> released` (via `worker-release`, only if associated Dispatch is already settled; else `dispatch_not_settled`)
   - `stopped -> released` (via `worker-release`, only if associated Dispatch is already settled)
   - **Worktree retention rule:** `worker-release` closes the Terux terminal pane and keeps the git worktree and branch intact on disk so user or worker commits are never destroyed.

### Mailbox Delivery Semantics

- **Enqueue (`send`):** Validates `msg_type` (`note`, `question`, `reply`, `escalation`, `worker_done`), non-empty body `<= 32768` B, open run, and valid recipient (`coordinator` or a dispatch in `run_id`). Inserts a row in `messages`.
- **FIFO Check (`check`):**
  1. If `--ack <delivery_id>` is passed, mark that delivery `acked_at_ms = now` (requires matching run and recipient; else `delivery_not_found`).
  2. If the caller already has an unacked delivery in `deliveries` for this `(run_id, recipient_role, recipient_dispatch_id)`, replay that exact `deliveries` batch verbatim until acked (ignores newly arrived messages until the current batch is acked).
  3. Otherwise, select up to 50 undelivered messages in `messages` matching recipient (and optional `msg_type IN types`, skipping already-assigned `delivery_messages.message_seq`), create a new `deliveries` row, attach them in `delivery_messages`, and return `{ deliveryId, messages }`.
  4. If `--wait` is true and no matching messages exist yet, wait on the `Notifier` (`Mutex<u64>` generation + `Condvar`) until either a matching message is committed or the server slice timeout expires (returning `deliveryId: null, messages: []`).
- **`ask` / `reply`:**
  - `ask` inserts a `question` message to `coordinator` (returning its `msg_id`) and waits via `Notifier` for a `reply` message with `reply_to_message_id = msg_id`.
  - If the wait times out before a reply arrives, `ask` returns `ok: true` with `status: "pending"` and `messageId: msg_id` (not an error) so the worker can resume waiting via `ask --resume <message_id>` without creating a duplicate question.
  - `reply` requires an existing `message_id` in the open run (else `message_not_found`), sends a `reply` message with `reply_to_message_id = message_id` back to the question sender, and notifies `Notifier`.
- **Settlement (`worker-done`):**
  - Verifies `caller.pane_id` owns `dispatch_id` (`wrong_terminal` otherwise), verifies Dispatch is `active` (`already_settled` otherwise), and runs one atomic SQLite transaction updating `dispatches`, `tasks`, and inserting a `worker_done` message addressed to `coordinator`.

### Wakeups & UI Events

- Every committed SQLite write bumps the `Notifier` generation counter and calls `condvar.notify_all()`, waking any blocked `check --wait` or `ask` threads immediately.
- In `modules/orchestration/mod.rs` (Part 4E), every committed state mutation emits Tauri event `terax:orchestration-changed` with `{ runId }` so the frontend sidebar refreshes on demand without polling.

---

## 5. Control Protocol Methods (18 New `orch.*` Methods)

All requests use the existing `{ protocol: 1, id, token, method, params, caller: { pane_id }, timeout_ms }` wire framing and return `{ id, ok: true, result }` or `{ id, ok: false, error: { code, message } }`.

Total methods in `capabilities`: 33 (end of P3) + 12 (Part 4E) + 6 (Part 4F) = **51**.

| Part | Method | Auth / Caller Rule | Key Request Params | Key Result Fields |
|---|---|---|---|---|
| 4E | `orch.run.create` | Control auth + `caller.pane_id` bound | `objective` | `run` (`id`, `objective`, `coordinatorPaneId`, `status`) |
| 4E | `orch.run.list` | Control auth | `status?` | `runs: [...]` |
| 4E | `orch.run.show` | Control auth | `runId?` (defaults from caller pane) | `run`, `tasks`, `dispatches`, `workers` |
| 4E | `orch.run.close` | Control auth | `runId` | `run` (`status: "closed"`) |
| 4E | `orch.task.create` | Control auth | `runId?`, `title`, `spec`, `deps?` | `task` |
| 4E | `orch.task.list` | Control auth | `runId?`, `status?` | `tasks: [...]` |
| 4E | `orch.task.update` | Control auth | `taskId`, `status`, `note?` | `task` |
| 4E | `orch.message.send` | Control auth | `runId?`, `to` (`coordinator` or `dispatchId`), `type`, `body` | `message` |
| 4E | `orch.message.check` | Control auth (worker callers matched by `caller.pane_id`) | `runId?`, `dispatchId?`, `ack?`, `types?`, `wait?`, `timeoutMs?` | `deliveryId`, `messages`, `timedOut` |
| 4E | `orch.message.ask` | Active worker matching `caller.pane_id` (else `wrong_terminal`) | `runId?`, `dispatchId?`, `body?`, `resumeMessageId?`, `timeoutMs?` | `status` (`answered` \| `pending`), `messageId`, `reply?` |
| 4E | `orch.message.reply` | Coordinator pane (when bound) | `messageId`, `body` | `message` |
| 4E | `orch.worker.done` | Active worker matching `caller.pane_id` (else `wrong_terminal`) | `taskId`, `dispatchId`, `outcome` (`succeeded`\|`failed`), `summary`, `filesModified?`, `reportPath?` | `dispatch`, `task`, `message` |
| 4F | `orch.worker.start` | Control auth (inherits depth from caller dispatch if nested, max 3) | `runId?`, `spec?`, `taskId?`, `worktree?` (`new:<name>`\|`current`), `spaceId?`, `agent?`, `command?` | `worker`, `dispatch`, `task`, `space`, `paneId` (or failure receipt) |
| 4F | `orch.worker.list` | Control auth | `runId?` | `workers: [...]` (with PTY liveness + agent state) |
| 4F | `orch.worker.show` | Control auth | `dispatchId` | `worker`, `dispatch`, `task`, `liveness` |
| 4F | `orch.worker.read` | Control auth | `dispatchId`, `lines?` | `paneId`, `ptyId`, `text`, `lineCount` |
| 4F | `orch.worker.stop` | Control auth | `dispatchId`, `reason?` | `worker`, `dispatch`, `task` |
| 4F | `orch.worker.release` | Control auth (requires settled dispatch) | `dispatchId` | `released: true`, `worker`, `closedPaneId` |

---

## 6. CLI Command Surface (`terux orchestration` / `terux orch`)

Primary subcommand is `terux orchestration` with alias `terux orch`. Every command supports `--json`.
Client-side wait slicing (Decision 5): `check --wait` and `ask` loop 240,000 ms server slices up to `--timeout-ms` (`<= 3,600,000` ms), preserving `resumeMessageId` on `ask` across slices so no duplicate question is ever sent.

```text
terux orch run-create --objective <text> [--json]
terux orch run-list [--status <open|closed>] [--json]
terux orch run-show [--run <run_id>] [--json]
terux orch run-close --run <run_id> [--json]

terux orch task-create --title <title> --spec <text> [--deps <id,id>] [--run <run_id>] [--json]
terux orch task-list [--run <run_id>] [--status <status>] [--json]
terux orch task-update --task <task_id> --status <status> [--note <text>] [--json]

terux orch worker-start (--spec <text> | --task <task_id>) [--worktree <new:<name>|current>] [--space <space_id>] (--agent <name> | --command <cmd>) [--run <run_id>] [--json]
terux orch worker-list [--run <run_id>] [--json]
terux orch worker-show --dispatch <dispatch_id> [--json]
terux orch worker-read --dispatch <dispatch_id> [--lines <n>] [--json]
terux orch worker-stop --dispatch <dispatch_id> [--reason <text>] [--json]
terux orch worker-release --dispatch <dispatch_id> [--json]

terux orch send --to <coordinator|dispatch_id> --type <type> --body <text> [--run <run_id>] [--json]
terux orch check [--wait] [--types <a,b>] [--timeout-ms <n>] [--ack <delivery_id>] [--run <run_id>] [--dispatch <dispatch_id>] [--json]
terux orch ask --body <text> [--timeout-ms <n>] [--resume <message_id>] [--run <run_id>] [--dispatch <dispatch_id>] [--json]
terux orch reply --id <message_id> --body <text> [--json]
terux orch worker-done --task <task_id> --dispatch <dispatch_id> --outcome <succeeded|failed> --summary <text> [--files-modified <a,b>] [--report-path <path>] [--json]
```

---

## 7. Error Codes (21 Canonical Codes)

| Code | When Returned | Caller Guidance |
|---|---|---|
| `invalid_params` | Missing required fields, length bounds exceeded, invalid status/type/outcome | Fix arguments and retry |
| `schema_too_new` | SQLite `PRAGMA user_version > 1` | Upgrade Terux; refuse downgrade |
| `run_not_found` | `run_id` does not exist or caller pane has no bound open run | Pass explicit `--run <run_id>` or create run |
| `run_closed` | Write attempted against a `closed` run | Start a new run |
| `task_not_found` | `task_id` missing in target run | Check `task-list` |
| `dependency_not_found` | A `--deps` task ID does not exist in the same run | Create dependencies first in the same run |
| `dependencies_pending` | `dispatch_create` called before all deps reached `completed` | Wait for upstream tasks to settle |
| `invalid_transition` | Disallowed Task/Run status transition or cycle attempt | Respect Section 4 state table |
| `dispatch_not_found` | `dispatch_id` does not exist | Check `worker-list` |
| `dispatch_active` | Task already has an `active` dispatch | Wait or stop active dispatch before retrying |
| `dispatch_not_settled` | `worker-release` called while dispatch is still `active` | Wait for `worker-done` or run `worker-stop` |
| `already_settled` | `worker-done` or `worker-stop` on a settled dispatch | Report existing outcome; do not retry |
| `worker_not_found` | No worker record for `dispatch_id` | Check `worker-list` |
| `message_not_found` | `reply --id` or `ask --resume` references unknown `message_id` | Verify ID from `check` / prior `ask` |
| `delivery_not_found` | `check --ack` references unknown or already-acked/mismatched delivery | Run `check` without `--ack` to inspect inbox |
| `wrong_terminal` | `worker-done` / worker `ask` / worker `check` called from wrong `caller.pane_id` | Run from inside the worker's own Terux pane |
| `depth_exceeded` | Nested `worker-start` exceeds `MAX_WORKER_DEPTH = 3` | Execute locally or report back to parent |
| `too_many_waiters` | More than `8` concurrent blocking waits on the control server | Retry after backoff; avoid busy parallel polling |
| `unsupported_agent` | `--agent` CLI is missing or lacks verified prompt template (and no `--command`) | Install CLI or supply `--command "<cmd>"` |
| `worker_start_failed` | Multi-stage start failed; receipt includes `failedStage` and `residualResources` | Inspect receipt and clean/recover residual resources |
| `db_error` | Unexpected SQLite I/O or constraint failure | Inspect error message and DB permissions |

---

## 8. Worker Launch, Preamble Template, and Failure Receipts

### Agent Launch & Quoting Contract

- Exact per-CLI non-flag vs flag prompt arguments for `claude`, `codex`, `gemini`, `opencode`, `qwen`, and `cursor-agent` are verified from each binary's `--help` output in Part 4F Step 1 and encoded as a typed table in Rust. Unsupported or unverified CLIs fail with `unsupported_agent` unless `--command <cmd>` is specified.
- `--command <cmd>` runs a custom command (e.g. a deterministic shell test worker) inside the created pane after exporting `TERUX_ORCH_RUN_ID`, `TERUX_ORCH_TASK_ID`, and `TERUX_ORCH_DISPATCH_ID`.
- POSIX single-quote escaping replaces `'` with `'\''` for `zsh` and `bash`. `fish` shell is explicitly unsupported in v1 (documented in user guide and Part 4F tests).
- If the rendered preamble exceeds `24,576` bytes, Terux writes the full prompt to `<app_data_dir>/orchestration/prompts/<dispatch_id>.md` and passes a concise pointer command instructing the agent to read that file first.

### Worker Preamble Template

```text
[TERUX ORCHESTRATION WORKER PREAMBLE]
You are a dispatched worker inside Terux. Authority belongs solely to this assignment:
- Run ID: <run_id>
- Task ID: <task_id>
- Dispatch ID: <dispatch_id>
- Parent Pane: <parent_pane_id>
- Binary: terux (already on PATH inside this Terux terminal)

Rules:
1. Work strictly within the Task specification below.
2. When you need coordinator input, run:
   terux orch ask --body "<question>" --json
   (If status=="pending", resume with: terux orch ask --resume <message_id> --json)
3. Before finishing, check for coordinator follow-ups:
   terux orch check --json
4. Report completion exactly once by running:
   terux orch worker-done --task <task_id> --dispatch <dispatch_id> --outcome succeeded|failed --summary "<3-sentence summary>" --json
   (Include --files-modified a,b when files changed.)

Task Title: <task_title>
Task Spec:
<task_spec_or_prompt_file_pointer>
```

### Partial-Failure Receipt (`worker-start`)

`worker-start` composes steps cleanly in order: (1) validate params & depth (`dispatch_init`), (2) resolve or create worktree (`worktree_create`), (3) open Space / terminal (`terminal_create`), (4) write prompt file & launch agent command (`agent_launch`). If any stage fails, created DB rows are marked stopped/failed cleanly (never abandoned in `active`) and the error payload includes:

```json
{
  "failedStage": "worktree_create | terminal_create | agent_launch",
  "residualResources": {
    "worktreePath": "/path/if/created",
    "spaceId": "sp-.../if/opened",
    "paneId": 12,
    "promptFile": "/path/if/written",
    "dispatchId": "dsp_..."
  }
}
```

---

## 9. Sidebar Agent Tree Contract (Decision 17, Part 4H)

- **Bundle placement:** All sidebar UI logic (`agentTree.ts`, `AgentTreeRows.tsx`) loads lazily inside `ProjectsView.tsx`. Startup JS (`main`) stays `<= 157.6 kB` (`0 kB` delta).
- **Backend Tauri command:** `orchestration_agent_tree` (bindings regenerated via `TERAX_UPDATE_BINDINGS=1`):

```json
{
  "panes": [
    { "paneId": 12, "tabId": 11, "spaceId": "sp-2" }
  ],
  "workers": [
    {
      "workerId": "wkr_...",
      "runId": "run_...",
      "dispatchId": "dsp_...",
      "paneId": 12,
      "parentPaneId": 6,
      "taskId": "task_...",
      "taskTitle": "Implement parser",
      "status": "active"
    }
  ]
}
```

- **State mapping (joined with live `agents` topic via `paneId == leafId`):**

| Live `AgentState` | Badge Label | Meaning |
|---|---|---|
| `starting`, `working` | `Running` | Agent process or turn actively running |
| `needs-input`, `needs-approval` | `Asking` | Waiting on user question or tool approval hook |
| `done`, `idle` | `Finished` | Turn finished; waiting in interactive prompt |
| `exited` | `Exited` | Agent process exited |
| `error` | `Failed` | Turn or worker failed |

- **Hierarchy inside each worktree Space row:**
  1. Top-level AI terminal sessions matched to that Space (`panes` lookup, fallback to Space root / `session.cwd`).
  2. **Nested under each session:**
     - In-session hook subagents from `session.subagents` (`id`, `type`, `running`/`done`).
     - Child P4 orchestrated workers where `child.parentPaneId == session.paneId` (recursively nested up to depth 3), even if the child worker runs in another Space.
- **Interaction & refresh:**
  - Clicking any session or child worker row switches active Space (if needed), focuses its `tabId`, and focuses its `paneId`.
  - Refetches `orchestration_agent_tree` only while `ProjectsView` is visible, and only when the set of live agent pane IDs changes, on a `terax:orchestration-changed` event, or on mount.
  - If an active CLI without hooks is detected (only OSC/process transitions present), render a subtle hint: `"Install agent hooks for live questions and subagents"`.
