---
name: terux-cli
description: >-
  Operate Terux projects, git worktrees, workspace spaces, interactive terminal panes,
  and embedded browser tabs or web artifacts via the `terux` CLI. Use inside any
  agent session running in Terux when listing workspaces, creating or archiving
  worktrees, automating terminals, driving pages in the Terux browser, or previewing
  local web artifacts.
---

# Terux CLI (`terux`)

Drive the running Terux desktop application over its local control socket using one
stable command surface across every agent runtime.

## 1. JSON Contract, Exit Codes, and Basics

Always pass `--json` in agent scripts so output uses one stable envelope:

- Success: `{"id": "...", "ok": true, "result": { ... }}`
- Error: `{"id": "..." | null, "ok": false, "error": {"code": "...", "message": "..."}}`

Exit codes:

- `0`: success
- `2`: usage, validation, or unsupported-command error
- `3`: Terux app unavailable or socket I/O error
- `4`: protocol, malformed JSON, or oversized-message error
- `5`: application rejected request (returns server `error.code`)

Discovery and file commands:

```bash
terux ping --json
terux capabilities --json
terux identify --json
terux open <file> [--line <n>] [--no-focus] [--json]
```

Notes:
- Inside a Terux terminal, `TERAX_CONTROL_ADDR`, `TERAX_CONTROL_TOKEN`, and
  `TERAX_PANE_ID` are preconfigured and `terux` is on `PATH`.
- `identify` reports the caller pane (`space_id`, `tab_id`, `pane_id`) so commands
  stay scoped to your workspace even if the user switches tabs.

## 2. Projects, Worktrees, and Spaces

```bash
terux project list --json
terux worktree list [--project <id|name|path>] [--all] [--json]
terux worktree create --project <id|name|path> --name <slug> [--base <ref>] [--open] [--json]
terux worktree open <target> [--project <id|name|path>] [--json]
terux worktree archive <target> [--project <id|name|path>] [--force] [--json]
terux space list [--json]
terux space focus <space_id> [--json]
```

Notes:
- `<project>` matches exact project ID, canonical root path, or unique case-insensitive name.
- `worktree create --open` creates the branch/worktree and opens its Terux Space.
- `worktree archive` refuses dirty, locked, or unmerged worktrees (`dirty_worktree`);
  never pass `--force` unless explicitly instructed or uncommitted work has been saved.

## 3. Terminal Automation

```bash
terux terminal list [--space <space_id>] [--json]
terux terminal create [--space <space_id>] [--cwd <path>] [--title <title>] [--command <cmd>] [--no-focus] [--wait-ready-ms <ms>] [--json]
terux terminal split [<pane_id>] [--direction <right|down|horizontal|vertical|row|col>] [--wait-ready-ms <ms>] [--json]
terux terminal read <pane_id> [--lines <n>] [--json]
terux terminal send <pane_id> [<text>] [--text <text>] [--keys <key>] [--enter] [--json]
terux terminal wait <pane_id> --for <pattern|idle|tui-idle|exit> [--pattern <regex>] [--idle-ms <ms>] [--timeout-ms <ms>] [--lines <n>] [--json]
terux terminal close <pane_id> [--force] [--json]
```

Notes:
- `send` does NOT press Return unless `--enter` or `--keys enter` is passed.
- Supported `--keys`: `ctrl-c`, `ctrl-d`, `ctrl-z`, `ctrl-l`, `enter`, `tab`,
  `escape` (`esc`), `up`, `down`, `left`, `right`.
- Use `--` before positional text starting with `-` (e.g. `terux terminal send 2 --enter -- -la`).
- `wait --for idle` waits until no foreground job holds the TTY and output stays quiet
  for `--idle-ms`. Use `--for tui-idle` for interactive TUI agents running in foreground.
- Terminals in Privacy mode reject `read`, `send`, and `wait` (`private_terminal`).
- `close` refuses panes with running foreground processes unless `--force` is passed.

## 4. Browser & Web Artifact Automation

```bash
terux browser list [--space <space_id>] [--json]
terux browser open <url|path> [--space <space_id>] [--no-focus] [--wait-ready-ms <ms>] [--json]
terux browser goto <url|path> [--tab <id>] [--subtab <id>] [--json]
terux browser <back|forward|reload|stop> [--tab <id>] [--subtab <id>] [--json]
terux browser snapshot [--tab <id>] [--subtab <id>] [--max-elements <n>] [--max-text-bytes <n>] [--json]
terux browser click <ref|selector> [--tab <id>] [--subtab <id>] [--json]
terux browser fill <ref|selector> <value> [--tab <id>] [--subtab <id>] [--json]
terux browser type <ref|selector> <text> [--enter] [--tab <id>] [--subtab <id>] [--json]
terux browser select <ref|selector> <value> [--tab <id>] [--subtab <id>] [--json]
terux browser scroll [--to <ref|selector|top|bottom>] [--x <n>] [--y <n>] [--delta-x <n>] [--delta-y <n>] [--tab <id>] [--subtab <id>] [--json]
terux browser eval <js> [--tab <id>] [--subtab <id>] [--timeout-ms <ms>] [--json]
terux browser wait --for <load|selector|text|url> [--selector <css>] [--text <substr>] [--url <substr>] [--timeout-ms <ms>] [--tab <id>] [--subtab <id>] [--json]
terux browser screenshot [--out <path>] [--format <png|jpeg>] [--max-width <px>] [--base64] [--tab <id>] [--subtab <id>] [--json]
terux browser close [--tab <id>] [--subtab <id>] [--json]
```

Notes:
- Interactive workflow: `open` -> `wait --for load` -> `snapshot` -> act using
  returned `@e1`, `@e2`, ... element refs -> re-`snapshot` after navigation or DOM updates.
- `snapshot` redacts password input values as `"[password]"`.
- Use `--` before values or selectors starting with `-` (e.g. `terux browser fill @e1 -- -value`).
- Local web artifacts (`.html`, `.htm`, `.svg`, `.pdf`) and explicit `screenshot --out`
  paths (or system temp dir) must live inside authorized workspaces.

## 5. Skill Guide Management

```bash
terux skill show
terux skill status [--agent <name>]... [--json]
terux skill install [--agent <name>]... [--all] [--dir <path>] [--dry-run] [--force] [--json]
terux skill uninstall [--agent <name>]... [--all] [--dir <path>] [--dry-run] [--force] [--json]
```

Supported `--agent` IDs: `agents`, `claude`, `codex`, `gemini`, `opencode`, `cursor`, `qwen`.
