# Orca-inspired features in Terux: agreed decisions (grill-me, 2026-12-18)

1. **Architecture:** Native Rust port inspired by Orca (`https://github.com/stablyai/orca`, MIT license). No Electron, Node, or `orca serve` sidecar. Keep Orca's MIT notice for any ported logic.
2. **Data model:** Each worktree is its own Terux Space (`Space` gains `projectId`); existing non-project Spaces remain loose Spaces.
3. **Disk layout:** Clones go to a configurable Projects folder (default `~/Terux/Projects/<repo>`, editable per clone); worktrees stay under existing hardened `~/.terax/worktrees/<repo>/<name>`. Add project via git clone or local folder.
4. **UI placement:** New lazy-loaded "Projects" view as the first sidebar tab; clicking a worktree switches to its Space, creating it with one terminal at the worktree root if missing; header Space switcher groups Spaces by project.
5. **Git colors:** Keep explorer decorations; add git status colors to tab titles; show `+added -removed` and a dirty dot per worktree row, fed by existing SCM summary topics.
6. **Agent contract:** Universal, agent-agnostic `terux` CLI (Orca-inspired commands, stable `{id, ok, result}` JSON envelope) plus one skill guide Terux installs for any agent CLI (Claude Code, Codex, Gemini, OpenCode, Cursor, Qwen). No Orca names or `ORCA_CLI_COMMAND` hijack. The existing Terux agent system has not been used by the user, so nothing there must be preserved.
7. **Quota tracking:** Auto-detect installed providers (found on this Mac: `claude`, `codex`, `gemini`, `opencode`, `cursor-agent`, `qwen`); live windows (5-hour, weekly, reset countdown, credits) for Claude Code and Codex first via their local logins read-only; others show "detected, usage n/a".
8. **Quota UI:** Status-bar chip with the tightest window, amber at 80%, popover with all providers; poll every 5 minutes only while Terux is focused, plus on click.
9. **Orchestration v1:** Runs, tasks (`create`/`list`/`update`), worker start (new worktree + Space + agent in a Terux PTY), dispatch, worker `read`/`stop`, mailbox (`send`/`check`/`ask`/`reply`). Gates and advanced worker lifecycle in v2. Any agent can be coordinator or worker.
10. **Orchestration storage:** Bundled `rusqlite` in WAL mode, single writer inside Terux; CLI calls go through the control socket.
11. **Browser:** Lightweight functional browser as a first-class Terux tab kind on a native child webview (Tauri `unstable` multiwebview, system WKWebView): address bar, back/forward/reload/stop, any http(s) URL, title/favicon, find-in-page, persistent isolated profile, open in system browser, Web Inspector; multiple pages = multiple tabs (works with tab groups); agents drive it via `terux browser ...`.
12. **Preview migration:** The Browser tab replaces the `Preview` tab kind; saved `Preview` tabs migrate on load; "open preview" actions open a Browser tab.
13. **Web artifacts:** Right-click "Open in Browser" (explorer, editor tab, and `terux browser open <path>`) for `.html`/`.htm`/`.svg`/`.pdf`, loaded via `file://` with read access scoped to the file's folder, auto-reload on file change; on-demand loopback server later if needed.
14. **Phase order:** P1 Projects + worktrees + git colors -> P2 Browser tab + web artifacts -> P3 `terux` CLI + skill guide -> P4 orchestration v1 -> P5 quota tracking.
15. **Platform:** macOS-first per phase; keep code cross-platform where free; track Windows/Linux gaps as follow-ups.
16. **Delivery:** All phases on `feat/orca-embed` in `/Users/hoangson/Documents/Terux-orca`; after each phase, build a side-by-side "Terux Dev" app (different bundle id and name, separate settings) so `/Applications/Terux.app` stays stable; merge to `main` only on the user's approval.
17. **Sidebar agent tree:** Under each worktree row in the lazy-loaded Projects sidebar, show live AI terminal sessions with status badges (Running, Asking, Finished, Exited, Failed), nested in-session hook subagents (`session.subagents`), and nested P4 orchestrated child workers (`parentPaneId`, up to depth 3). Clicking a row activates that Space, tab, and pane. Implemented inside the lazy Projects chunk so startup JS stays within budget.

## Roadmap

| Phase | Scope | Exit check |
|---|---|---|
| P1 | Projects + worktrees + git colors (tab titles & worktree rows) | Add/clone/open/archive flows tested and size budget passes |
| P2 | Native Browser tab + web artifacts + Preview migration | Browse any URL, back/forward, artifact open + live reload, Preview migration tested |
| P3 | Universal `terux` CLI + agent skill guide | An agent in a Terux PTY lists worktrees/terminals and drives the browser via `terux` |
| P4 | Orchestration v1 (`rusqlite` WAL, runs, tasks, mailbox, workers) + left-sidebar agent & subagent tree | Coordinator + 2 workers round-trip in tests; sidebar renders live agent states, hook subagents, and nested workers without startup JS growth |
| P5 | Quota tracking (Claude Code + Codex live limits, status-bar chip) | Claude/Codex windows render, 80% amber chip, focused-only polling verified |

## Supersedes

Decisions 6, 11, 12, 13, and 14 replace the corresponding parts of `STAGE-4.md` (no Orca-compatible CLI or `ORCA_CLI_COMMAND`; browser is a full tab kind rather than only a preview host; updated P1 -> P5 phase order; quota tracking added). `P4-ORCHESTRATION.md` specifies the v1 schema, control protocol, CLI commands, worker launch contract, and sidebar agent tree details for Decisions 9, 10, and 17.
