<div align="center">
  <img src="public/logo.png" width="144" height="144" alt="Tetra" />
  <h1>Tetra</h1>

  <p><strong>Rust-accelerated, open-source AI-native terminal IDE.</strong></p>
  <p>Built on Tauri 2, Rust, <code>#![no_std]</code> WebAssembly, and Solid 2. Forked from <a href="https://github.com/crynta/terax-ai">Terax</a> (Apache-2.0).</p>

  <p>
    <img src="https://img.shields.io/badge/version-0.9.0-f97316" alt="version" />
    <img src="https://img.shields.io/badge/stack-Tauri%202%20%2B%20Rust%20%2B%20WASM-18181b" alt="stack" />
    <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey" alt="platform" />
    <img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="license" />
  </p>
</div>

---

Tetra is a lightweight, terminal-first AI development environment with no telemetry and no account required. It combines a native `libghostty-vt` terminal (WebGPU default with WebGL fallback), `portable-pty` shells, a CodeMirror 6 editor with LSP support, Git source control with commit graph, a file explorer, an embedded web preview, and BYOK/local AI agents.

Building on [Terax](https://github.com/crynta/terax-ai), Tetra moves six performance-critical subsystems out of JavaScript and JSON IPC into native Rust crates and `#![no_std]` WebAssembly, adds header-bar native file/folder pickers and drag-and-drop opening, and packages cleanly as a standalone desktop app (`app.tetra.desktop`).

## Screenshots

<table>
  <tr>
    <td align="center"><img src="docs/web-preview.png" alt="Web preview" /><br/><sub>Web preview of local dev servers</sub></td>
    <td align="center"><img src="docs/ai-workflow.png" alt="AI workflow" /><br/><sub>Agentic AI workflow with inline edit diffs in the code editor</sub></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/themes.png" alt="Themes and background image" style="margin-top: 12px;"/><br/><sub>Custom themes, presets, and background images</sub></td>
    <td align="center"><img src="docs/source-control.png" alt="Source control and git graph" style="margin-top: 12px;"/><br/><sub>Source control panel with commit graph</sub></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="docs/terminal.png" alt="Terminal" style="border-radius: 4px; margin-top: 12px;" /><br/><sub>Block-based WebGPU terminal with editor-style command input</sub></td>
  </tr>
</table>

## Features

- **Native GPU terminal:** `libghostty-vt` emulation with shared-canvas WebGPU rendering and WebGL fallback, `portable-pty` shells (`zsh`, `bash`, `pwsh`, `fish`, `cmd`), horizontal and vertical splits, persistent command blocks, inline search, true-color, WSL environments on Windows, and session restore.
- **Code editor and Markdown preview:** CodeMirror 6 with multi-language highlighting, inline AI autocomplete, hunk-by-hunk AI edit diffs, opt-in LSP diagnostics/completion/navigation, native Rust-parsed Markdown preview, media/PDF viewer, and Vim mode.
- **Source control:** Hunk and line staging/unstaging, commits, upstream push, detached HEAD handling, worktree support, and a searchable commit lane graph.
- **Workspace, file explorer, and web preview:** Catppuccin icon theme, fuzzy file search, ripgrep content search, native OS folder/file picker buttons and drag-and-drop opening in the header bar, filesystem watching, and auto-detected local dev server previews.
- **BYOK and local AI agents:** OpenAI, Anthropic, Gemini, Groq, xAI, Cerebras, OpenRouter, DeepSeek, Mistral, plus local runtimes (Ollama, LM Studio, MLX). Keys stay in the OS keychain (`keyring`), with plan mode, custom agents, `TERAX.md` project memory, voice input, and custom themes.

## What Tetra Accelerates in Rust

Every migrated subsystem keeps behavioral parity with the original TypeScript implementation and includes an instant runtime fallback toggle.

| Subsystem | Crate / Target | Architecture | Runtime Fallback |
| --- | --- | --- | --- |
| Terminal command-block search | `crates/terax-block-search` + `terax-vt` | Case-folded cell-row search in Rust returning compact `BlockMatch[]` ranges instead of raw line text over IPC | `terax.experimental.nativeBlockSearch = false` |
| PTY terminal frame metadata | `crates/terax-frame-meta` (TMD v1) | Binary little-endian wire framing replacing JSON serialization on `terax-pty` binary frames | `TERAX_NATIVE_META_FORMAT=json` or `terax.experimental.nativeBinaryFrameMeta = false` |
| Markdown preview and sanitization | `crates/terax-markdown` | Off-main-thread `pulldown-cmark` GFM parsing, `dom_query` HTML allowlist sanitization, and heading anchor slugging via `fs_read_markdown` | `terax.experimental.nativeMarkdownAst = false` |
| Builtin terminal glyph rasterizer | `crates/terax-glyphs` (`wasm32`) | `#![no_std]` Rust WASM kernel (`34,399 B` raw / `10.54 kB` gzipped) rasterizing box-drawing, block elements, quadrants, octants, and sextants directly into RGBA atlas memory | `terax.experimental.nativeWasmGlyphs = false` |
| LSP JSON-RPC framer and router | `crates/terax-lsp-codec` | Zero-shift cursor + `memchr::memmem` framing, single-pass JSON request routing, native server-capability replies, and idle noise filtering in Rust | `TERAX_LSP_NATIVE_FILTER=0` |
| Explorer Catppuccin icon resolver | `crates/terax-state::explorer::icons` | Compile-time sorted tables pre-resolving `file_icon`, `folder_icon`, and `root_icon` slugs inside Rust directory tree builders | Automatic fallback to JS `iconEngine` when slug is absent |

## Benchmarks

Measured sequentially on **Apple M1 Pro** (`macOS 27.0.1`), **rustc 1.100.1** (`20ddd0171`), and **Node v26.10.0**.

| Migrated Hot Path | Legacy JS Baseline | Tetra Rust / WASM | Measured Gain |
| --- | --- | --- | --- |
| Block search JS main-thread decode (`10,000x160`) | `33.9370 ms` | `0.0006 ms` (`6.42 MB` -> `94 B` JSON) | **60,749x faster decode**, **68,300x smaller IPC** |
| Frame metadata JS decode (`search_2048_spans`) | `0.3758 ms` (`139,448 B` JSON) | `0.0203 ms` (`19,410 B` TMD v1) | **18.53x faster decode**, **7.2x smaller payload** |
| Frame metadata Rust encode (`search_2048_spans`) | `1.033 ms` JSON | `0.032 ms` TMD v1 | **32.1x faster backend encode** |
| Markdown preview main-thread block (`~250 KB`) | `480.47 ms` (`unified`) | `8.5975 ms` (`JSON.parse` of Rust HAST) | **55.88x less main-thread blocking** |
| Builtin glyph rasterization (`32` TUI hot `10x21`) | `0.0288 ms` (`34,775 Hz`) | `0.0146 ms` (`68,396 Hz`) WASM | **1.97x faster**, `0.24 us/glyph` native |
| LSP burst framing (`2,000` frames / `1.16 MiB`) | `1.344 ms` (`1,144.9 KiB` IPC) | `0.194 ms` (`6,005.9 MiB/s`, `172.8 KiB` IPC) | **6.94x faster decode**, **6.6x smaller IPC** |
| File explorer icon URL resolution (`10,000` rows) | `0.7240 ms` (`1,381 Hz`) | `0.1339 ms` (`7,471 Hz`; `1.000 ms` Rust) | **5.41x faster JS row render**, `10.00M entries/s` |

<details>
<summary>Detailed per-subsystem benchmark breakdowns</summary>

### Command-Block Search (`terax-block-search`)

| Scenario | Legacy JS Batch Parse+Scan | Legacy JS Scan Only | Rust `search_block` (Release) | JS Decode of Rust Result | IPC JSON Payload |
| --- | --- | --- | --- | --- | --- |
| `500x160` sparse (`3` hits) | `1.7460 ms` (`572.75 Hz`) | `0.9601 ms` (`1,041.52 Hz`) | `0.416 ms` (`192.3 MCells/s`) | `0.0005 ms` (`1,867,778 Hz`) | `91 B` vs `321,010 B` (**3,528x**) |
| `2000x160` sparse (`3` hits) | `6.7699 ms` (`147.71 Hz`) | `3.8612 ms` (`258.99 Hz`) | `1.679 ms` (`190.6 MCells/s`) | `0.0005 ms` (`1,837,731 Hz`) | `93 B` vs `1,284,040 B` (**13,807x**) |
| `2000x160` dense (`500` hits) | `5.2806 ms` (`189.37 Hz`) | `2.9892 ms` (`334.54 Hz`) | `1.300 ms` (`246.2 MCells/s`) | `0.0617 ms` (`16,203 Hz`) | `15,129 B` vs `1,284,040 B` (**84.9x**) |
| `10000x160` sparse (`3` hits) | `33.9370 ms` (`29.47 Hz`) | `20.1079 ms` (`49.73 Hz`) | `8.707 ms` (`183.8 MCells/s`) | `0.0006 ms` (`1,790,046 Hz`) | `94 B` vs `6,420,197 B` (**68,300x**) |

### Binary Frame Metadata (`terax-frame-meta` TMD v1)

| Workload | Rust Encode (TMD v1 vs JSON) | Payload Size (TMD v1 vs JSON) | JS Decode (TMD v1 vs JSON) | Decode Speedup |
| --- | --- | --- | --- | --- |
| `streaming_plain` (`0` mk, `0` spans) | `0.000 ms` vs `0.002 ms` (**14.7x**) | `74 B` vs `345 B` (**4.7x**) | `0.0003 ms` vs `0.0012 ms` | **4.07x** |
| `blocks_400_markers` (`400` mk, `2` ev) | `0.005 ms` vs `0.130 ms` (**24.0x**) | `4,109 B` vs `13,915 B` (**3.4x**) | `0.0037 ms` vs `0.0526 ms` | **14.13x** |
| `blocks_2048_markers` (`2,048` mk, sel) | `0.027 ms` vs `0.690 ms` (**25.3x**) | `20,566 B` vs `72,418 B` (**3.5x**) | `0.0181 ms` vs `0.2677 ms` | **14.79x** |
| `search_2048_spans` (`2,048` sp, `500` mk) | `0.032 ms` vs `1.033 ms` (**32.1x**) | `19,410 B` vs `139,448 B` (**7.2x**) | `0.0203 ms` vs `0.3758 ms` | **18.53x** |

### Rust Markdown Preview and Sanitizer (`terax-markdown`)

| Document Fixture | Legacy JS Main-Thread (`unified`) | Tetra Rust Backend (`parse + json`) | JS Main-Thread `JSON.parse` (HAST) | Main-Thread Speedup |
| --- | --- | --- | --- | --- |
| `small (~2 KB)` (`1,628 B`) | `3.2740 ms` (`305.44 Hz`) | `0.170 ms` (`0.142 + 0.028 ms`, `10.9 MB/s`) | `0.0710 ms` (`14,093.25 Hz`) | **46.14x** |
| `medium (~50 KB)` (`35,170 B`) | `71.6498 ms` (`13.96 Hz`) | `1.444 ms` (`0.789 + 0.655 ms`, `42.5 MB/s`) | `1.7460 ms` (`572.74 Hz`) | **41.04x** |
| `large (~250 KB)` (`187,490 B`) | `480.47 ms` (`2.08 Hz`) | `20.263 ms` (`16.895 + 3.368 ms`, `10.6 MB/s`) | `8.5975 ms` (`116.31 Hz`) | **55.88x** |

### `#![no_std]` Rust WASM Glyph Rasterizer (`terax-glyphs`)

| Glyph Workload | JS Rasterizer | Rust WASM (`terax-glyphs.wasm`) | WASM Speedup | Native Rust (`bench_glyphs`) |
| --- | --- | --- | --- | --- |
| `434` eager glyphs (`17x37`) | `0.3797 ms` (`2,633.83 Hz`) | `0.1751 ms` (`5,711.15 Hz`) | **2.17x** | `88.58 us` (`4.90M glyphs/s`) |
| `25` polygon/arc glyphs (`20x42`) | `0.1464 ms` (`6,831.75 Hz`) | `0.0915 ms` (`10,926.55 Hz`) | **1.60x** | `52.83 us` (`473k glyphs/s`) |
| `32` TUI hot glyphs (`10x21`) | `0.0288 ms` (`34,775.17 Hz`) | `0.0146 ms` (`68,396.27 Hz`) | **1.97x** | `7.54 us` (`4.24M glyphs/s`) |

### LSP Router (`terax-lsp-codec`) and Explorer Icons (`terax-state`)

| Pipeline | Baseline | Tetra Rust | Result |
| --- | --- | --- | --- |
| LSP burst framing (`2,000` frames, `1.16 MiB`) | `1.344 ms` (`865.0 MiB/s`) legacy framer | `0.194 ms` (`6,005.9 MiB/s`) `memmem` decoder | **6.94x faster framing** |
| LSP burst with `LspRouter` (`2,000` frames) | `2,000` frames / `1,144.9 KiB` forwarded | `110` frames / `172.8 KiB` forwarded (`1,850` dropped, `40` native replies) | **6.6x smaller IPC traffic** |
| Explorer icon lookup (`10,000` tree entries) | `0.7240 ms` (`1,381.28 Hz`) JS `Map` engine | `0.1339 ms` (`7,470.66 Hz`) pre-resolved URL (`1.0004 ms` in Rust) | **5.41x faster UI row render**, `10.00M entries/s` |

</details>

<details>
<summary>Reproduce benchmarks locally</summary>

```bash
# Rust release benchmarks
cargo run --release --locked --manifest-path src-tauri/Cargo.toml -p terax-block-search --example bench_block_search
cargo run --release --locked --manifest-path src-tauri/Cargo.toml -p terax-frame-meta --example bench_frame_meta
cargo run --release --locked --manifest-path src-tauri/Cargo.toml -p terax-markdown --example bench_markdown
cargo run --release --locked --manifest-path src-tauri/Cargo.toml -p terax-glyphs --example bench_glyphs
cargo run --release --locked --manifest-path src-tauri/Cargo.toml -p terax-lsp-codec --example bench_lsp
cargo run --release --locked --manifest-path src-tauri/Cargo.toml -p terax-state --example bench_explorer_icons

# Frontend and WASM Vitest benchmarks
pnpm exec vitest bench --root web src/features/terminal/tests/ghostty/BlockSearch.bench.ts --run
pnpm exec vitest bench --root web src/features/terminal/tests/ghostty/FrameMeta.bench.ts --run
pnpm exec vitest bench --root web src/features/markdown/tests/MarkdownParse.bench.ts --run
pnpm exec vitest bench --root web src/features/terminal/tests/ghostty/gpu/BuiltinGlyphs.bench.ts --run
pnpm exec vitest bench --root web src/core/file-icons/tests/FileIcons.bench.ts --run
```

</details>

## Quick Start

### Prerequisites

- Rust (stable) via [rustup](https://rustup.rs) (add `wasm32-unknown-unknown` to rebuild `terax-glyphs.wasm`)
- Node.js 22+ and [pnpm](https://pnpm.io)
- [Tauri 2 system prerequisites](https://tauri.app/start/prerequisites/)
- Python 3.12+ and `minisign` on `PATH` for provisioning the native `libghostty-vt` artifact

### Build and Run

```bash
git clone https://github.com/hhoangsonnw/tetra.git
cd tetra
python3 scripts/provision-native-vt.py
pnpm install
pnpm tauri dev
```

### Package for Distribution

```bash
pnpm package:tetra      # macOS Tetra.app and Tetra_*.dmg bundles
pnpm tauri build        # production bundle for current OS
```

Verify the committed `terax-glyphs` WASM binary matches Rust source:

```bash
node scripts/build-glyphs-wasm.mjs --check
```

## Development

### Repository Layout

- `web/` - Solid 2 + TypeScript frontend (WebGPU/WebGL terminal renderer, CodeMirror 6 editor, explorer, git UI, AI chat)
- `src-tauri/` - Tauri 2 Rust backend (PTY hub, filesystem, native dialogs, git plumbing, LSP host, AI HTTP proxy, keychain secrets)
- `src-tauri/crates/` - Pure Rust and WASM crates (`terax-vt`, `terax-block-search`, `terax-frame-meta`, `terax-markdown`, `terax-glyphs`, `terax-lsp-codec`, `terax-state`)
- `packages/ghostty-core/` - Adapted Ghostty VT WASM fallback runtime
- `TERAX.md` - Living architecture documentation and subsystem invariants

### Verification Suite

```bash
cargo clippy --workspace --all-targets --locked --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo clippy --target wasm32-unknown-unknown --locked --manifest-path src-tauri/Cargo.toml -p terax-glyphs -- -D warnings
cargo test --workspace --locked --manifest-path src-tauri/Cargo.toml
pnpm lint && pnpm check-types && pnpm knip
pnpm test && pnpm build && pnpm size
```

## License and Attribution

Tetra (`app.tetra.desktop`) is licensed under the [Apache License 2.0](LICENSE) and builds upon [crynta/terax-ai](https://github.com/crynta/terax-ai). Third-party terminal licenses are bundled under `packages/ghostty-core/` and `web/src/features/terminal/ghostty/webgl/`.
