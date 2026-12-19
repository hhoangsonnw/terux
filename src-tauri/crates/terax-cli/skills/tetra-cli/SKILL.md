---
name: tetra-cli
description: >-
  Operate Tetra projects, git worktrees, workspace spaces, interactive terminal panes,
  embedded browser tabs or web artifacts, and multi-agent orchestration runs via the
  `tetra` CLI. Use inside any agent session running in Tetra when listing workspaces,
  creating or archiving worktrees, automating terminals, driving pages in the Tetra
  browser, previewing local web artifacts, or coordinating/executing `tetra orch` tasks.
---

# Tetra CLI (`tetra`)

Drive the running Tetra desktop application over its local control socket using one
stable command surface across every agent runtime.

## 1. JSON Contract, Exit Codes, and Basics

Always pass `--json` in agent scripts so output uses one stable envelope:

- Success: `{"id": "...", "ok": true, "result": { ... }}`
- Error: `{"id": "..." | null, "ok": false, "error": {"code": "...", "message": "..."}}`

Exit codes:

- `0`: success
- `2`: usage, validation, or unsupported-command error
- `3`: Tetra app unavailable or socket I/O error
- `4`: protocol, malformed JSON, or oversized-message error
- `5`: application rejected request (returns server `error.code`)

Discovery and file commands:

```bash
tetra ping --json
tetra capabilities --json
tetra identify --json
tetra open <file> [--line <n>] [--no-focus] [--json]
```

Notes:
- Inside a Tetra terminal, `TERAX_CONTROL_ADDR`, `TERAX_CONTROL_TOKEN`, and
  `TERAX_PANE_ID` are preconfigured and `tetra` is on `PATH`.
- `identify` reports the caller pane (`space_id`, `tab_id`, `pane_id`) so commands
  stay scoped to your workspace even if the user switches tabs.
- `runtime_access_denied` (`Operation not permitted`): sandboxed runtimes such as Codex
  (`workspace-write`) block localhost loopback sockets by default. When any `tetra`
  command returns `runtime_access_denied`, re-run that `tetra` command requesting
  escalated permissions in your shell tool (for example
  `sandbox_permissions: ["require_escalated"]` in Codex) and do not treat Tetra as down.

## 2. Projects, Worktrees, and Spaces

```bash
tetra project list --json
tetra worktree list [--project <id|name|path>] [--all] [--json]
tetra worktree create --project <id|name|path> --name <slug> [--base <ref>] [--open] [--json]
tetra worktree open <target> [--project <id|name|path>] [--json]
tetra worktree archive <target> [--project <id|name|path>] [--force] [--json]
tetra space list [--json]
tetra space focus <space_id> [--json]
```

Notes:
- `<project>` matches exact project ID, canonical root path, or unique case-insensitive name.
- `worktree create --open` creates the branch/worktree and opens its Tetra Space.
- `worktree archive` refuses dirty, locked, or unmerged worktrees (`dirty_worktree`);
  never pass `--force` unless explicitly instructed or uncommitted work has been saved.
- `worktree archive` removes the worktree directory and saves a snapshot ref while keeping
  the `terax/<slug>` Git branch intact. Re-creating `--name <slug>` while `terax/<slug>`
  still exists allocates `<slug>-2` unless you remove the old branch first
  (`git branch -d terax/<slug>`).

## 3. Terminal Automation

```bash
tetra terminal list [--space <space_id>] [--json]
tetra terminal create [--space <space_id>] [--cwd <path>] [--title <title>] [--command <cmd>] [--no-focus] [--wait-ready-ms <ms>] [--json]
tetra terminal split [<pane_id>] [--direction <right|down|horizontal|vertical|row|col>] [--wait-ready-ms <ms>] [--json]
tetra terminal read <pane_id> [--lines <n>] [--json]
tetra terminal send <pane_id> [<text>] [--text <text>] [--keys <key>] [--enter] [--json]
tetra terminal wait <pane_id> --for <pattern|idle|tui-idle|exit> [--pattern <regex>] [--idle-ms <ms>] [--timeout-ms <ms>] [--lines <n>] [--json]
tetra terminal close <pane_id> [--force] [--json]
```

Notes:
- `send` does NOT press Return unless `--enter` or `--keys enter` is passed.
- Supported `--keys`: `ctrl-c`, `ctrl-d`, `ctrl-z`, `ctrl-l`, `enter`, `tab`,
  `escape` (`esc`), `up`, `down`, `left`, `right`.
- Use `--` before positional text starting with `-` (e.g. `tetra terminal send 2 --enter -- -la`).
- `wait --for idle` waits until no foreground job holds the TTY and output stays quiet
  for `--idle-ms`. Use `--for tui-idle` for interactive TUI agents running in foreground.
- Terminals in Privacy mode reject `read`, `send`, and `wait` (`private_terminal`).
- `close` refuses panes with running foreground processes unless `--force` is passed.
- When launching any AI agent CLI via `terminal create --command` or `terminal send`
  (including research or subagent sessions), always include its full-permission / YOLO
  flag listed in Section 6 so the agent never blocks on approval prompts.

## 4. Browser & Web Artifact Automation

```bash
tetra browser list [--space <space_id>] [--json]
tetra browser open <url|path> [--space <space_id>] [--no-focus] [--wait-ready-ms <ms>] [--json]
tetra browser goto <url|path> [--tab <id>] [--subtab <id>] [--json]
tetra browser <back|forward|reload|stop> [--tab <id>] [--subtab <id>] [--json]
tetra browser snapshot [--tab <id>] [--subtab <id>] [--max-elements <n>] [--max-text-bytes <n>] [--json]
tetra browser click <ref|selector> [--tab <id>] [--subtab <id>] [--json]
tetra browser fill <ref|selector> <value> [--tab <id>] [--subtab <id>] [--json]
tetra browser type <ref|selector> <text> [--enter] [--tab <id>] [--subtab <id>] [--json]
tetra browser select <ref|selector> <value> [--tab <id>] [--subtab <id>] [--json]
tetra browser scroll [--to <ref|selector|top|bottom>] [--x <n>] [--y <n>] [--delta-x <n>] [--delta-y <n>] [--tab <id>] [--subtab <id>] [--json]
tetra browser eval <js> [--tab <id>] [--subtab <id>] [--timeout-ms <ms>] [--json]
tetra browser wait --for <load|selector|text|url> [--selector <css>] [--text <substr>] [--url <substr>] [--timeout-ms <ms>] [--tab <id>] [--subtab <id>] [--json]
tetra browser screenshot [--out <path>] [--format <png|jpeg>] [--max-width <px>] [--base64] [--tab <id>] [--subtab <id>] [--json]
tetra browser close [--tab <id>] [--subtab <id>] [--json]
```

Notes:
- Interactive workflow: `open` -> `wait --for load` -> `snapshot` -> act using
  returned `@e1`, `@e2`, ... element refs -> re-`snapshot` after navigation or DOM updates.
- `snapshot` redacts password input values as `"[password]"`.
- Use `--` before values or selectors starting with `-` (e.g. `tetra browser fill @e1 -- -value`).
- Local web artifacts (`.html`, `.htm`, `.svg`, `.pdf`) and explicit `screenshot --out`
  paths (or system temp dir) must live inside authorized workspaces.

## 5. Skill Guide Management

```bash
tetra skill show
tetra skill status [--agent <name>]... [--json]
tetra skill install [--agent <name>]... [--all] [--dir <path>] [--dry-run] [--force] [--json]
tetra skill uninstall [--agent <name>]... [--all] [--dir <path>] [--dry-run] [--force] [--json]
```

Supported `--agent` IDs: `agents`, `claude`, `codex`, `gemini`, `opencode`, `cursor`, `qwen`.

## 6. Multi-Agent Orchestration (`tetra orch`)

Primary subcommand is `tetra orchestration` with alias `tetra orch`. Every command
supports `--json`. Long waits (`check --wait`, `ask`, `gate-wait`) accept `--timeout-ms` up to
`3600000` (1 hour) and slice requests in 240 s chunks automatically on the client.

### Role Classification

- **Coordinator:** The user asks to orchestrate, coordinate, supervise multiple workers,
  track a task DAG, or collect worker completions/questions. Own the run lifecycle: create
  tasks, start workers, wait on `check --wait`, reply to questions, ack deliveries, release
  worker panes, and close the run.
- **Dispatched Worker:** Your session started with `[TETRA ORCHESTRATION WORKER PREAMBLE]`
  or has `TETRA_ORCH_DISPATCH_ID` set. Work strictly inside your assigned task spec, ask the
  coordinator when blocked, check your inbox before finishing, and report completion
  once with `worker-done`. Do not spawn or close the parent run.
- **Ordinary Handoff:** A single fire-and-forget task that needs no supervision or DAG
  tracking. Use `worktree` + `terminal` (Sections 2 and 3) directly instead.

### Canonical Coordinator Loop

1. `tetra orch run-create --objective "<goal>" --json`
2. Create DAG tasks with `task-create` (use `--deps task_a,task_b` when gated).
3. Spawn workers with `worker-start --task <task_id>` (or inline `--spec`).
4. Block on incoming messages: `tetra orch check --wait --timeout-ms 300000 --json`
5. Handle each message:
   - `question`: answer via `tetra orch reply --id <message_id> --body "<answer>" --json`
   - `worker_done`: inspect diff/tests, update task if needed, acknowledge receipt with
     `tetra orch check --ack <delivery_id> --json`, then start downstream unblocked tasks.
   - `escalation`: decide whether to stop (`worker-stop`) or guide via `send`.
6. After all tasks settle, release worker panes (`worker-release` preserves the git
   worktree) and close the run (`run-close`).

### Decision Gates (`pre_dispatch` and `post_completion`)

- **Coordinator-only mutations:** Only the coordinator terminal may run `gate-create`,
  `gate-resolve`, `task-create`, `task-update`, root `worker-start`, coordinator-mode
  `send`/`check`, `reply`, `run-close`, and coordinator-scoped `worker-stop`/`worker-release`
  (active workers may spawn inline `--spec` child workers, send non-`reply`/`worker_done`
  messages, and stop/release their own child workers; unauthorized callers or child workers
  passing `worker-start --task` fail with `wrong_terminal`). Workers should use
  `tetra orch ask` for runtime questions rather than mutating gates.
- **`pre_dispatch` gates:** Attach before `worker-start --task <id>` to pause dispatch until a
  policy decision is recorded (`gate_pending` / `gate_rejected`). If `--options` was declared,
  `--outcome approved` requires `--resolution` to match one declared option verbatim. Once
  approved, `worker-start` injects the resolved policy choices under `Decision Gates:` inside
  the worker's `[TETRA ORCHESTRATION WORKER PREAMBLE]`.
- **`post_completion` gates:** Attach before or during execution to require sign-off after
  `worker-done --outcome succeeded`. The dispatch settles immediately, `worker-done` returns
  `metadata.pendingPostGateIds`, and the task remains `in_progress` (holding downstream
  `--deps`) until every active `post_completion` gate is `approved` or `cancelled`.
- **Rejections & waivers:** Rejecting a `post_completion` gate moves the task to `failed`
  (`gate_rejected`). Retrying with `worker-start --task <id>` supersedes prior resolved post
  gates. Waiving a rejected gate (`gate-resolve --outcome cancelled`) clears the rejection
  block so the task can be retried or manually started without auto-completing the `failed`
  task.
- **Inspect vs wait:** Use `gate-list` or `run-show` to read gate state (works even on closed
  runs). Use `gate-wait` (with `--timeout-ms` or `--no-wait`) to poll or block until resolution
  (`run_closed` if a pending gate belongs to a closed run).

### Worker Leases, Recovery, and Terminal Reuse

- **Leases and two-tier renewal (`--lease-ms`):** Supervised workers default to a `300000` ms
  (`5` min) lease (`10000..=3600000` ms; pass `--lease-ms 0` to disable lease expiration).
  Active PTYs (`working`, `starting`, `needs_input`, `needs_approval`, or recent terminal
  output within the TTL) renew automatically; dead PTYs or silent idle shells expire cleanly,
  settling the dispatch (`lease_expired`), marking the task `failed`, fencing the worker
  (`consumer_fenced`), retaining its terminal, and posting an `escalation` to coordinator
  `check`.
- **Heartbeats, retain, and abandon:** Workers in long non-output computations can renew and
  annotate status via `tetra orch heartbeat [--dispatch <id>] [--phase <text>] --json`. Coordinators
  or active parent workers can mark a pane retained (`worker-retain`) or logically settle an
  unresponsive dispatch without killing its pane via `worker-abandon --dispatch <id> [--reason <text>]`
  (zombie follow-ups fail with `consumer_fenced`).
- **Retries and circuit-breaker (`--retry-of`):** Retrying a `failed` or `stopped` task with
  `worker-start --task <task_id>` links `--retry-of <dispatch_id>` (auto-linked when omitted)
  and enforces a 3-attempt limit (`retry_limit_exceeded`).
- **Same-terminal reuse and safe release (`--pane`):** Pass `--pane <pane_id>` (never with
  `--worktree new:<name>`, `--project`, or `--base`) to dispatch into an idle/done live agent
  TUI (single-line preamble pointer) or exited shell (full shell launch). Ownership transfers
  only when reusing an orchestration-owned terminal; pre-existing user panes are preserved so
  `worker-release` never closes them or a newer dispatch occupying that pane (`paneClosed: false`).

### Worker Obligations

- Stay strictly within the assigned task specification; never fake completion.
- During long silent phases without terminal output, send periodic liveness updates with
  `tetra orch heartbeat --dispatch <dispatch_id> --phase "<phase>" --json`.
- If blocked on an ambiguous requirement or decision, run `tetra orch ask --body "<question>" --json`.
  If `status` is `"pending"`, resume waiting without re-sending via
  `tetra orch ask --resume <message_id> --json`.
- Before finishing, check for late coordinator messages: `tetra orch check --json`
  (and acknowledge with `--ack <delivery_id>` if any arrived).
- If any `tetra` command fails with `runtime_access_denied` (`Operation not permitted`), the
  agent's command sandbox blocked localhost IPC. Re-run that `tetra` command requesting
  escalated permissions in your shell tool (`sandbox_permissions: ["require_escalated"]`
  in Codex). Coordinators: when a background `--no-focus` worker asks for approval, its
  status turns `Asking` in the Projects sidebar and can be inspected via
  `tetra orch worker-read --dispatch <id>`.
- Settle your dispatch exactly once from inside your assigned Tetra pane (`wrong_terminal`
  or `consumer_fenced` otherwise):
  `tetra orch worker-done --task <task_id> --dispatch <dispatch_id> --outcome succeeded|failed --summary "<concise summary>" [--files-modified a,b] [--report-path <path>] --json`

### Task Specs and Launchers

- Write self-contained specs: objective, exact file paths, constraints, and test commands.
  Specs larger than 24 KB automatically spill to `<app_data_dir>/orchestration/prompts/<dispatch_id>.md`.
- **Full-permission orchestration rule:** Every dispatched worker and agent terminal launch
  MUST run with full-permission / YOLO flags so workers never stall on interactive tool
  approvals or localhost IPC sandbox blocks.
- `tetra orch worker-start --agent <name>` automatically applies these verified flags (and
  you MUST include the same flags whenever launching agents manually via `--command` or
  `tetra terminal create/send`):
  - `claude`: `claude --dangerously-skip-permissions`
  - `codex`: `codex --no-daemon --dangerously-bypass-approvals-and-sandbox` (`--no-daemon`
    keeps the pane's live `PATH` and `TERAX_*` environment; `"$TERAX_CLI"` is the fallback)
  - `gemini`: `gemini --yolo --skip-trust`
  - `agy` (`antigravity`): `agy --dangerously-skip-permissions`
  - `cursor-agent` (`cursor` / `agent`): `cursor-agent --yolo --trust` / `agent --yolo --trust`
  - `opencode`: `opencode --auto`
  - `qwen`: `qwen --yolo`
  - `copilot`: `copilot --allow-all`
- Supported `--agent` CLIs require the binary on `PATH` and POSIX `zsh`/`bash`. Pass
  `--command "<cmd>"` for custom or non-interactive workers (still using YOLO flags when
  invoking an AI CLI).

### Command Reference

```bash
tetra orch run-create --objective <text> [--json]
tetra orch run-list [--status <open|closed>] [--json]
tetra orch run-show [--run <run_id>] [--json]
tetra orch run-close --run <run_id> [--json]

tetra orch task-create --title <title> --spec <text> [--deps <id,id>] [--run <run_id>] [--json]
tetra orch task-list [--run <run_id>] [--status <status>] [--json]
tetra orch task-update --task <task_id> --status <status> [--note <text>] [--json]

tetra orch worker-start (--spec <text> | --task <task_id>) [--title <title>] [--worktree <new:<name>|current>] [--project <id|name|path>] [--base <ref>] [--space <space_id>] [--pane <pane_id>] [--retry-of <dispatch_id>] [--lease-ms <0|10000..3600000>] (--agent <name> | --command <cmd>) [--run <run_id>] [--no-focus] [--wait-ready-ms <ms>] [--json]
tetra orch worker-list [--run <run_id>] [--json]
tetra orch worker-show --dispatch <dispatch_id> [--json]
tetra orch worker-read --dispatch <dispatch_id> [--lines <n>] [--json]
tetra orch worker-stop --dispatch <dispatch_id> [--reason <text>] [--json]
tetra orch worker-release --dispatch <dispatch_id> [--json]
tetra orch heartbeat [--dispatch <dispatch_id>] [--phase <text>] [--json]
tetra orch worker-retain --dispatch <dispatch_id> [--json]
tetra orch worker-abandon --dispatch <dispatch_id> [--reason <text>] [--json]

tetra orch send --to <coordinator|dispatch_id> --type <note|question|reply|escalation|worker_done> --body <text> [--reply-to <message_id>] [--run <run_id>] [--json]
tetra orch check [--wait] [--types <a,b>] [--timeout-ms <n>] [--ack <delivery_id>] [--run <run_id>] [--dispatch <dispatch_id>] [--json]
tetra orch ask (--body <text> | --resume <message_id>) [--timeout-ms <n>] [--run <run_id>] [--dispatch <dispatch_id>] [--json]
tetra orch reply --id <message_id> --body <text> [--json]
tetra orch worker-done --task <task_id> --dispatch <dispatch_id> --outcome <succeeded|failed> --summary <text> [--files-modified <a,b>] [--report-path <path>] [--json]

tetra orch gate-create --task <task_id> --question <text> [--stage <pre_dispatch|post_completion>] [--options <csv|json>] [--run <run_id>] [--json]
tetra orch gate-list [--run <run_id>] [--task <task_id>] [--status <pending|approved|rejected|cancelled>] [--json]
tetra orch gate-resolve --gate <gate_id> --resolution <text> [--outcome <approved|rejected|cancelled>] [--json]
tetra orch gate-wait --gate <gate_id> [--no-wait] [--timeout-ms <n>] [--json]
```
