# Embedding Orca inside Terux: Stages 1-3 Architecture Assessment

**Verdict:** Feasible and sensible, but only as **"Terux hosts, Orca orchestrates"** over a process boundary. Linking Orca into Terux as a Rust library is not feasible today: Orca (`/Applications/Orca.app` v1.4.222) is an Electron/Node application (`node-pty`, `@xterm/headless`, `ws`, `@anthropic-ai/claude-agent-sdk`, native modules), not a Rust crate. Running two web runtimes in one window (Tauri WKWebView + Electron Chromium) would waste memory and provide zero shared terminal rendering.

---

## Stage 1: Idea Assessment

- **Main risk is dual ownership, not IPC plumbing:** Both Terux and Orca currently own PTYs, Git worktrees, agent sessions, and hook ingestion. Without an explicit single owner per subsystem, integration creates two PTY managers, two worktree states, and split session journals.
- **Orca exposes the right seam:** Orca already includes a headless runtime (`orca serve`), a JSON CLI/daemon envelope (`orca status --json` -> `{ id, ok, result }`), versioned capability strings, and a machine-readable command schema (`orca agent-context --json` with 242 commands across worktrees, terminals, orchestration, browser automation, computer use, iOS simulator, Linear, automations, accounts, and skills).
- **Terux exposes seams without a formal plugin API:** Terux has a Rust core (`terax-state` hub/topics, `portable-pty`, `terax-vt` Ghostty VT, `terax-ai` with stdio/HTTP MCP client, `agent_events` hook broker, `terax-control-protocol` socket + `terax-cli`) and a SolidJS UI enforcing a strict **156 KB** eager startup JS budget (currently **155.85 KB**), requiring any Orca UI to be lazy-loaded.

### Known vs Unknown Matrix

| Area | Known (observed) | Unknown / must confirm |
|---|---|---|
| Orca language/runtime | TypeScript on Electron + Node; native modules (`node-pty`, `sherpa-onnx`, `ssh2`, `@parcel/watcher`) | Whether you own the source repository |
| Orca API | Headless server (`orca serve` ws/wss), CLI JSON envelope, capability strings, `agent-context` (242 cmds) | Wire protocol docs, local client auth/token model, API stability |
| Orca form factor | Desktop app + bash CLI wrapper (`/usr/local/bin/orca`) + `orca serve` | Whether `orca serve` can run on plain Node without the Electron GUI binary |
| Orca licensing | `package.json` has no `license` field; only `ripgrep` license in resources | Redistribution and embedding rights |
| Orca state | SQLite `agent-session-journal.db`, `daemon/`, `agent-hooks/`, accounts in App Support | Concurrent mutation rules if CLI, Orca UI, and Terux access it together |
| Orca terminals | `node-pty` + `@xterm/headless`; CLI `terminal read` returns bounded text | Whether a raw PTY byte stream is exposed over ws/IPC |
| Terux extension model | No formal plugin ABI; exposes MCP client, hook broker, control socket, state topics | Whether you want a general extension API or an Orca-specific integration |
| Terux rendering | Ghostty VT (`terax-vt`) in Rust + WebGPU/WebGL canvas in webview; 156 KB eager JS budget | Whether Orca surfaces as native Terux panels or an embedded web view |
| Terux concurrency | Per-PTY reader std threads + tokio + reducer hub publishing topics via `state_stream` | None blocking |

### Assumptions That May Be Wrong

1. **Identity of Orca:** Assumes "Orca" is the installed Orca desktop app v1.4.222 inspected at `/Applications/Orca.app`, not a different internal tool.
2. **Source access:** Assumes you do **not** own/modify Orca's TypeScript source tree (direct source control opens an external-PTY provider option).
3. **Terux stack:** Terux is Rust core + SolidJS/TypeScript WKWebView UI, not a pure-Rust GPUI/wgpu-only binary.
4. **"One app" UX:** Assumes one unified window, dock icon, and lifecycle counts as one app, rather than requiring a single OS PID.
5. **Runtime contract stability:** Assumes `orca serve` / JSON envelopes keep backward compatibility gated by capability strings.

---

## Stage 2: Integration Options Comparison

| Option | Perf / footprint | Complexity | Failure isolation | Maintainability | Verdict |
|---|---|---|---|---|---|
| **(a) Orca CLI/TUI inside Terux PTYs** | Minimal overhead; text output only | Trivial (works today) | Excellent (child PTY crash stays isolated) | Excellent | Baseline, too shallow alone |
| **(a2) Supervised `orca serve` sidecar + Rust client** | Extra Node/Electron process (est. 150-300 MB RAM, start lazily & idle-stop); sub-ms local IPC | Medium (`terax-orca` crate, lifecycle supervisor, topic projection) | Strong: sidecar crash/restart never drops Terux terminals | Medium: tracks Orca runtime API; versioned capabilities gate UI | **Recommended** |
| **(b) Orca as linked Rust library** | Best possible (single process, zero serialization copy) | Very high: requires full Rust rewrite (embedding `libnode`/`deno_core` with native Electron addons is fragile) | Weak: panic or OOM in agent/SDK kills entire terminal app | Hard: maintains a separate fork/port | Only if you own Orca and commit to a Rust port |
| **(c) Async service + message bus** | Same as (a2) plus local bus hop (negligible) | Medium-high (extra daemon/broker lifecycle) | Strong | Good when serving multiple clients (CLI, mobile, federated hosts) | Natural Phase 2 evolution from (a2) |
| **(d) WASM plugin boundary** | Good for small pure adapters | High: native deps (`node-pty`, `sherpa-onnx`, `ssh2`, `claude-agent-sdk`) cannot compile to WASI/WASM | Strongest sandbox | Good for third-party plugins | Not viable for Orca core; only for future third-party adapters |
| **(e) Bidirectional MCP bridge** | Negligible overhead | Low: Terux already ships a Rust MCP client (`terax-ai`) | Strong | Good | **Quick win, Phase 0** |

### Recommendation

1. **Phase 0 (Immediate win) - (e) Bidirectional MCP bridge:** Expose Orca's orchestration/worktree/browser tools to `terax-ai` over stdio MCP, and expose Terux's `terax-cli` / control socket tools to Orca agents. Low effort, zero runtime risk, validates ownership workflows immediately.
2. **Primary architecture - (a2) Supervised `orca serve` sidecar + Rust client:** Write a focused `terax-orca` Rust client that spawns/attaches to `orca serve` lazily when an Orca workspace or feature is activated, projects Orca runs/tasks/workers into `terax-state` topics, and lazy-loads Orca UI panels to protect Terux's 156 KB startup JS budget. Keep strict authority boundaries:
   - **Terux owns:** PTYs, Ghostty VT, WebGPU/WebGL rendering, keyboard/mouse input, and windows/tab groups.
   - **Orca owns:** Orchestration runs, worker supervision, mailbox/tasks, agent session journal, browser/computer-use helpers, and paired remote runtimes.
   - Revisit **(b) native Rust** selectively via a strangler pattern only if you own Orca's source and want to migrate hot orchestration loops into Rust crates over time.

---

## Stage 3: Questions to Converge

1. **Source & license:** Do you own Orca's source code and redistribution rights, or only consume the installed Orca app?
2. **Terminal ownership:** Should Orca agents spawn inside Terux's `portable-pty` / Ghostty VT panes (requires Orca to accept an external terminal provider), or should Terux render Orca's PTYs (requires Orca to stream raw PTY bytes)?
3. **Priority surface:** Which Orca capability must render natively inside Terux first: worktrees + supervised workers, orchestration mailbox/tasks, agent sessions, embedded browser, or computer use?
4. **Resource budgets:** What are your hard caps for idle RAM, cold-start latency, and should `orca serve` stay unloaded until first use?
5. **Topology scope:** Local workspaces only, or must embedded Orca also integrate with remote/federated Orca hosts alongside Terux SSH workspaces?
