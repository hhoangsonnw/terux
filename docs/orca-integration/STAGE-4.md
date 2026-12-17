# Stage 4: Native Rust Port Architecture & Roadmap (Orca in Terux)

**Decision:** Native Rust port of the selected Orca (`https://github.com/stablyai/orca`, MIT license) features directly into Terux (option b via a feature-by-feature strangler port). No Electron, no Node runtime, and no `orca serve` sidecar process. Preserve Orca's MIT notice in `THIRD_PARTY_NOTICES` and file headers of ported logic. The installed Orca app remains independent.

## Authority Split

- **Terux owns:** PTYs (`portable-pty`), Ghostty VT (`terax-vt`), WebGPU/WebGL rendering, keyboard/mouse input, windows & tab groups, git/worktree plumbing, and the browser host.
- **Ported orchestration engine owns:** Runs, Tasks, Mailbox messages, Dispatches, Supervised Workers, and Decision Gates. One owner per concern inside one OS process.

## Target Architecture (5 Components)

1. **Projects model (`terax-state` + `src-tauri/src/modules/projects/`):**
   Define `Project { id, name, source: Local { path } | Clone { url, path }, baseRef }` with worktrees beneath it. Each worktree maps 1-to-1 to a Terux Space (Space `root` = worktree path), reusing all existing tabs, terminals, and tab groups. Add project via existing `fs_pick_paths` (local folder) or existing git process wrapper (`git clone` with progress events). Worktree lifecycle reuses `src-tauri/src/modules/git/task_worktree.rs`.
2. **Projects sidebar view (lazy-loaded SolidJS chunk):**
   Projects -> worktrees hierarchy showing branch name, dirty indicator, and `+added -removed` line counts with actions to create, open, archive, or remove worktrees. Reuses SCM summary + explorer `explorerGitDecorations`, extending git status colors to tab titles and worktree rows.
3. **`terax-orchestration` crate (pure Rust, no Tauri dep):**
   Orca-compatible domain state machine for orchestration runs, mailbox (`send`/`check`/`ask`/`reply`/`inbox`), tasks (`create`/`list`/`update`), dispatch, supervised workers (`start`/`show`/`read`/`stop`/`release`), and decision gates. Single writer inside the Terux process serialized by the control socket. Storage: `rusqlite` (bundled, WAL mode) recommended for durable mailbox/task history; alternative is a zero-new-dep JSON snapshot + append-only journal.
4. **Orca-compatible CLI surface (`terax-cli` -> `terux` subcommands):**
   Supports Orca command names, flags, and `{ id, ok, result }` JSON envelope for `worktree`, `terminal` (`list`/`read`/`send`/`wait`/`create`/`split`), `orchestration`, `skills get`, and browser commands. Terux PTYs export `ORCA_CLI_COMMAND=<terux cli path>` so existing Orca skills automatically route to Terux (agents already receive `TERAX_CONTROL_ADDR`, `TERAX_CONTROL_TOKEN`, `TERAX_PANE_ID`). Unsupported commands return `unsupported_command` listing supported subcommands. `terminal wait --for tui-idle` reuses Terux agent activity state; `dispatch` writes to the target PTY; `worker-start` creates a worktree + opens a terminal tab + launches the agent command.
5. **Native browser host (`src-tauri/src/modules/browser/`):**
   Replaces the `<iframe>` in `PreviewPane.tsx` (currently restricted to loopback URLs and `X-Frame-Options` limits) with a Tauri 2 native child webview per preview tab (`unstable` feature, `Window::add_child`), positioned over the pane rect. Automation injects an init script building accessibility `@e1` element snapshots, performing `click`/`fill`/`type`/`select`/`scroll`/`hover` via DOM events, returning `eval` results to Rust, and capturing screenshots via `WKWebView takeSnapshot` (`objc2-web-kit`, macOS first). Child webviews run with no Tauri IPC capabilities and an isolated data store.

## Performance Strategy & Proposed Budgets

- **Idle overhead:** Zero extra processes or background timers when no project/orchestration run is active; all new UI lazy-loaded so startup JS stays `<= 156 KB`.
- **Footprint & binary:** Release binary growth `<= 3 MB`; idle RSS increase `<= 20 MB`.
- **Latency & concurrency:** Local CLI round-trip `< 5 ms`; orchestration & git work runs on tokio tasks without blocking PTY reader threads; state diffs flow through the existing `terax-state` topic hub; git operations use the existing git CLI wrappers (no `libgit2`).

## Phased Roadmap

| Phase | Scope | Exit Check |
|---|---|---|
| P1 | Projects model, add project (local/clone), worktree -> Space mapping, Projects sidebar, git diff colors on tabs and worktree rows | Add/clone/open/archive tested; `size-limit` budget passes |
| P2 | Orca-compatible `worktree`, `terminal`, `skills get` CLI commands; `ORCA_CLI_COMMAND` injection in PTYs | Agent in a Terux PTY executes Orca skill commands against Terux |
| P3 | `terax-orchestration` crate: runs, mailbox, tasks, dispatch, workers, gates + orchestration skill guide | Coordinator + 2 workers round-trip verified in automated tests |
| P4 | Native child-webview preview + browser CLI (`tab`, `snapshot`, `click`, `fill`, `type`, `goto`, `wait`, `eval`, `screenshot`) | Agent automates a local dev server page via `terux` browser commands |

All phases execute on branch `feat/orca-embed` inside `/Users/hoangson/Documents/Terux-orca`, verified with full test suites + `Terux.app` packaging per phase.

## Key Risks

1. Tauri 2 `unstable` child webview (`Window::add_child`) API churn across point releases.
2. Orca CLI flag/schema drift (mitigated by pinning against Orca v1.4.222 `agent-context --json` schema and capability strings).
3. Bundled `rusqlite` compile/binary size and future schema migrations.
4. `ORCA_CLI_COMMAND` override means agents inside Terux PTYs drive Terux rather than an external running Orca app.
5. macOS-first `WKWebView takeSnapshot` screenshot path requires platform follow-ups for Windows/Linux.

## Confirmation Questions Before Implementation

1. Approve the native Rust port (no Node/Electron sidecar) and phase order P1 -> P4?
2. Orchestration persistence: `rusqlite` WAL (recommended) or zero-new-dep JSON append-only journal?
3. OK to set `ORCA_CLI_COMMAND` to the Terux CLI inside Terux PTYs so agents there control Terux rather than the standalone Orca app?
4. OK to replace the loopback-only iframe preview with a native child webview (enables Tauri `unstable` feature, macOS-first screenshots)?
5. Clarify **"git diff color on files"**: Terux explorer already colors files via `explorerGitDecorations`. Do you mean extending status colors + `+added/-removed` counts to tab titles and worktree rows, or is something broken in explorer coloring today?
