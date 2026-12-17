# Overnight Brief: Terux P1 (Projects, Worktree Spaces, Git Colors)

## Executive Summary

- Completed all 7 implementation steps of Phase P1 on isolated branch `feat/orca-embed` inside `/Users/hoangson/Documents/Terux-orca` (9 commits ahead of `20c0187b`). `/Users/hoangson/Documents/Terrust` (`main` at `90b34083`) and `/Applications/Terux.app` (mtime `Dec 18 00:31:28 2026`) remain untouched.
- Built and verified the side-by-side release bundle at `/Applications/Terux Dev.app` (`21.69 MiB`, bundle identifier `app.terux.dev`, launched live as PID `52992`).
- Rust verification passed with zero errors/warnings (`PATH="$HOME/.cargo/bin:$PATH"` `rustc 1.100.1`, `TERAX_VT_TOOLS="/Users/hoangson/Documents/Terrust/.tools"`): `cargo clippy --all-targets --locked -- -D warnings` exited 0; `cargo test --locked` passed (`terax_lib`: 1184 passed, 0 failed, 1 ignored; `terax-state`: 326 passed, 0 failed, 1 ignored; all remaining workspace crates passed).
- Frontend verification passed: `pnpm check-types` (0 errors), `pnpm lint` (0 errors, 11 pre-existing warnings), `pnpm knip` (0 issues), `pnpm check:dist` with `--sourcemap hidden` (`startup graph clean`), `pnpm size` (`main` startup JS `156.98 kB / 157.5 kB` gzipped; `settings` `89.91 kB / 92 kB`; total client JS `1.11 MB / 1.12 MB`).
- Vitest regression (`NODE_OPTIONS='--no-experimental-webstorage'`): `284 passed | 2 skipped (286)` test files, `4160 passed | 30 skipped (4190)` tests, with 3 unmodified baseline test files excluded due to shell environment hangs documented below.

## Decisions Needed (Action Required)

1. **Approve starting Phase P2 (Native Browser tab + Preview migration)**
   - **Context / File path:** `src-tauri/Cargo.toml` (Tauri features), `src-tauri/crates/terax-state/src/workspace/mod.rs` (`TabKind::Preview`), `web/src/features/preview/PreviewPane.tsx`
   - **Option A vs. Option B:**
     - **Option A (Planned P2 path):** Enable Tauri `unstable` multiwebview to host a native child WKWebView inside Browser tabs, replace `TabKind::Preview` with a first-class Browser tab (migrating saved `Preview` tabs on load), and add right-click "Open in Browser" artifact support for `.html`/`.htm`/`.svg`/`.pdf`. Pros: supports any URL/auth/DevTools without iframe X-Frame-Options restrictions. Cons: adopts Tauri's `unstable` feature flag and changes persisted `TabKind` schema.
     - **Option B (Defer Browser / keep Preview iframe):** Keep `TabKind::Preview` as a loopback iframe and move to P3 (`terux` CLI) first. Pros: avoids Tauri `unstable` flag and workspace schema changes. Cons: blocks agent browser automation (`terux browser ...`) and arbitrary web previews.
   - **Recommended choice:** **Option A** (after quick manual QA of P1 in `/Applications/Terux Dev.app`).

2. **Branch integration timing for P1 before P2**
   - **Context / File path:** `/Users/hoangson/Documents/Terux-orca` (`feat/orca-embed` at `5bc40af9`) vs. `/Users/hoangson/Documents/Terrust` (`main` at `90b34083`)
   - **Option A vs. Option B:**
     - **Option A (Keep accumulating P1..P5 on `feat/orca-embed`):** Matches original Decision 16 (keep `main` stable until all Orca phases are ready, testing via `/Applications/Terux Dev.app`). Pros: zero churn on `main` and `/Applications/Terux.app`. Cons: larger final merge diff later.
     - **Option B (Merge P1 into `main` after manual QA):** Fast-forward/merge P1 independently once QA passes. Pros: smaller reviewable increments. Cons: ships P1 UI before P2-P5 arrive.
   - **Recommended choice:** **Option A** for now (keep building on `feat/orca-embed` unless you specifically want P1 promoted early).

3. **Startup JS budget adjustment (`156 KB` -> `157.5 KB`)**
   - **Context / File path:** `.size-limit.json`
   - **Option A vs. Option B:**
     - **Option A (Keep `157.5 KB` limit, already committed):** Measured main window startup JS rose from `155.85 kB` to `156.98 kB` (+1.13 kB) due to the `FolderLibraryIcon` SVG path in `Sidebar.tsx`, the Projects view route entry in `App.tsx`, and the `tabGitStatus`/`gitColors` helpers (`<= 158 kB` cap). Pros: keeps `ProjectsView` and `CloneProjectDialog` lazy while preserving eager tab coloring. Cons: leaves ~0.5 kB headroom for P2 startup code.
     - **Option B (Reclaim ~1 kB):** Lazy-load `FolderLibraryIcon` or merge icon chunks before P2. Pros: restores `< 156 KB`. Cons: extra async icon flicker in sidebar rail.
   - **Recommended choice:** **Option A** for P1; re-evaluate startup icon bundling only if P2 adds eager bytes.

## Completed Tasks & Commits

All commits on branch `feat/orca-embed` in `/Users/hoangson/Documents/Terux-orca`:

1. **`a7d4044e` (`feat(workspace): tag spaces with an optional project id`)**
   - Added validated `project_id: Option<String>` to `SpaceMeta` and `WorkspaceCommand::CreateSpace` with persistence round-trip and unit tests (`terax-state` 326 passed, `modules::workspace_state` 8 passed).
   - Files: `src-tauri/crates/terax-state/src/workspace/mod.rs`, `src-tauri/crates/terax-state/src/workspace/persistence.rs`, `src-tauri/crates/terax-state/src/workspace/tests/{close,group,model,pane,persistence}.rs`, `src-tauri/src/modules/workspace_state/tests/{assistant,service}.rs`
2. **`89114a4d` (`feat(git): add hardened git clone and uncommitted change totals`)**
   - Added `git/clone.rs` (URL/folder validation, progress parser, non-interactive clone with cancel + destination cleanup), `review::change_totals`, and integration tests (`clone_tests` 5 passed).
   - Files: `src-tauri/src/modules/git/clone.rs`, `src-tauri/src/modules/git/clone_tests.rs`, `src-tauri/src/modules/git/mod.rs`, `src-tauri/src/modules/git/review.rs`
3. **`f32f5a68` (`feat(projects): add projects registry, git clone and worktree stats commands`)**
   - Added `modules/projects/{model,store,mod,tests}.rs`, managed `ProjectsState` and registered all 7 `project_*` commands in `lib.rs`, and regenerated `bindings.ts` (`typescript_bindings_match` ok, `modules::projects::tests` 2 passed).
   - Files: `src-tauri/src/modules/projects/{model,store,mod,tests}.rs`, `src-tauri/src/modules/mod.rs`, `src-tauri/src/lib.rs`, `web/src/core/bindings.ts`
4. **`ae4fd61e` (`feat(projects): add Projects sidebar view with worktree spaces and clone`)** & **`13837257` (`chore(projects): associate CloneProjectDialog labels with controls`)**
   - Added lazy-loaded `ProjectsView.tsx` (add folder, clone, inline worktree create, Space switching/creation per worktree, dirty dot and `+added/-removed` stats, archive/remove with blocker force confirmation, restore), `CloneProjectDialog.tsx`, pure `projectModel.ts`, extracted `worktreeBlockers.ts`, and added Projects first in 3-tab `Sidebar.tsx`.
   - Files: `web/src/features/projects/{ProjectsView,CloneProjectDialog,projectModel}.ts[x]`, `web/src/features/projects/tests/{ProjectsView,projectModel}.test.ts[x]`, `web/src/features/source-control/{worktreeBlockers.ts,WorktreesDialog.tsx}`, `web/src/features/sidebar/{Sidebar.tsx,tests/Sidebar.test.tsx}`, `web/src/features/panes/PaneContent.tsx`, `web/src/app/{repositoryViews.tsx,App.tsx}`
5. **`c14c7942` (`feat(spaces): group spaces by project in the space switcher`)**
   - Added `spaceGroups.ts` and updated `SpaceList.tsx` to group Spaces by project (loose Spaces first, then labelled project groups, preserving drag-reorder on `state.spaces`) with tests in `spaceGroups.test.ts` and `SpaceSwitcher.test.tsx`.
   - Files: `web/src/features/spaces/{spaceGroups.ts,SpaceList.tsx,tests/spaceGroups.test.ts,tests/SpaceSwitcher.test.tsx}`
6. **`adc7bc9b` (`feat(tabs): color editor tab titles by git status`)**
   - Shared `GIT_TEXT` classes in `web/src/ui/gitColors.ts`, added `tabGitStatus.ts` + `tabGitStatus.test.ts`, subscribed to `filesTopic` inside `App.tsx` only when an `editor` or `markdown` tab is open in the active Space, and colored `editor`/`markdown` titles in `TabBar.tsx` (tested in `TabBar.test.tsx`).
   - Files: `web/src/ui/gitColors.ts`, `web/src/features/explorer/FileExplorer.tsx`, `web/src/features/tabs/{tabGitStatus.ts,TabBar.tsx,tests/tabGitStatus.test.ts,tests/TabBar.test.tsx}`, `web/src/app/App.tsx`
7. **`fdf75cda` (`chore(projects): docs, size budget and Terux Dev bundle config`)** & **`5bc40af9` (`chore(projects): format P1 frontend files with biome`)**
   - Updated `TERAX.md`, raised `.size-limit.json` main startup limit to `157.5 KB`, removed unused exports caught by `knip`, formatted all P1 frontend files with Biome, and added `src-tauri/tauri.terux-dev.conf.json`.
   - Files: `TERAX.md`, `.size-limit.json`, `src-tauri/tauri.terux-dev.conf.json`, plus formatting/export cleanup in `web/src/`

## Unfinished / Blocked Items

- **Phase P2 through P5 intentionally not started:** Stopped after P1 delivery as scoped (`P2` requires user approval to enable Tauri `unstable` multiwebview and replace `TabKind::Preview`).
- **3 unmodified baseline Vitest files hang in this shell environment (excluded during full Vitest run, unmodified):**
  - `web/src/features/terminal/tests/block/lib/pathComplete.shell.test.ts`: top-level `spawnSync("pwsh", ["-NoProfile", "-Command", "exit 0"])` hangs indefinitely in this shell (`timeout 5 pwsh -NoProfile -Command 'exit 0'` returned exit code `124`).
  - `web/src/features/preview/tests/devFramePolicy.test.ts`: hung > 15s (`exit=124`) inside `vite.createServer({ server: { host: "127.0.0.1", port: 0 } })` under Vitest worker pool.
  - `web/src/app/tests/dist-budget.test.ts`: tests 1-14 passed; hung > 25s (`exit=124`) inside test 15 spawning `size-limit` via `execFileSync` (standalone `pnpm build && pnpm size && ./node_modules/.bin/vite build web --sourcemap hidden && pnpm check:dist` passed completely in 1.14s-25s).
- **Environment flags needed on this Mac:**
  - Node default is `v26.10.0`, which leaves `localStorage` broken under Vitest jsdom (`ExperimentalWarning: localStorage is not available because --localstorage-file was not provided`, `TypeError: Cannot read properties of undefined (reading 'clear')`); pass `NODE_OPTIONS='--no-experimental-webstorage'`.
  - Default `PATH` has Homebrew `rustc 1.90.0` ahead of `~/.cargo/bin/rustc 1.100.1`, and `.tools` lives in `/Users/hoangson/Documents/Terrust/.tools`; prefix Rust/Tauri commands with `PATH="$HOME/.cargo/bin:$PATH" TERAX_VT_TOOLS="/Users/hoangson/Documents/Terrust/.tools"`.

## Suggested Next Steps

1. Run the 5-item manual QA check in the launched `/Applications/Terux Dev.app`:
   1. Open **Projects** (first sidebar tab) and add a local repository folder.
   2. Clone `https://github.com/octocat/Hello-World.git` into the default `~/Terux/Projects` location (check live progress % and Cancel button behavior if desired).
   3. Create a worktree from the project row and verify it opens a grouped Space in `SpaceSwitcher` with a terminal at the worktree root.
   4. Edit a file inside that worktree and confirm the worktree row shows the amber dirty dot plus `+N`/`-M`, and open the file as an Editor tab to confirm its title turns amber (`text-amber-200/85`).
   5. Archive the worktree (verify dirty-blocker prompt if uncommitted edits remain), then restore it from the Archived list.
2. Decide on P2 approval (Option A above) and reply `start P2` (or review commits in `/Users/hoangson/Documents/Terux-orca`).
