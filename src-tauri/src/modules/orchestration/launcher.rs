use std::fs;
use std::path::{Path, PathBuf};

use terax_orchestration::{DispatchStatus, OrchError, TerminalState};
use terax_state::agents::reducer::AgentState;

pub const MAX_INLINE_PREAMBLE_BYTES: usize = 24_576;
pub const MAX_COMMAND_BYTES: usize = 32 * 1024;

pub struct PreambleContext<'a> {
    pub run_id: &'a str,
    pub task_id: &'a str,
    pub dispatch_id: &'a str,
    pub parent_pane_id: Option<u32>,
    pub task_title: &'a str,
    pub task_spec: &'a str,
    pub decision_gates: &'a [(String, String)],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPreamble {
    pub inline_prompt: String,
    pub prompt_file: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub shell_command: String,
    pub agent_label: String,
    pub prompt_file: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiReusePlan {
    pub tui_prompt: String,
    pub agent_label: String,
    pub prompt_file: PathBuf,
}

/// Quotes `raw` with POSIX single quotes for zsh/bash.
pub fn posix_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn format_gates_section(gates: &[(String, String)]) -> String {
    if gates.is_empty() {
        return String::new();
    }
    let mut out = String::from("Decision Gates:\n");
    for (question, resolution) in gates {
        let q = question
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', "\n  ");
        let r = resolution
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', "\n  ");
        out.push_str(&format!("- {q} => {r}\n"));
    }
    out.push('\n');
    out
}

fn format_preamble_body(
    ctx: &PreambleContext<'_>,
    spec_section: &str,
    include_gates: bool,
) -> String {
    format_preamble_body_with_notice(ctx, spec_section, include_gates, false)
}

fn format_preamble_body_with_notice(
    ctx: &PreambleContext<'_>,
    spec_section: &str,
    include_gates: bool,
    reused_terminal: bool,
) -> String {
    let parent_label = ctx
        .parent_pane_id
        .map_or_else(|| "none".to_owned(), |id| id.to_string());
    let gates_block = if include_gates {
        format_gates_section(ctx.decision_gates)
    } else {
        String::new()
    };
    let reused_notice = if reused_terminal {
        "\n- Reused Terminal Notice: This assignment was dispatched into an existing terminal session. Ignore any older TETRA_ORCH_RUN_ID, TETRA_ORCH_TASK_ID, or TETRA_ORCH_DISPATCH_ID shell environment variables or prior task instructions in scrollback; use ONLY the Run ID, Task ID, and Dispatch ID above."
    } else {
        ""
    };
    format!(
        "[TETRA ORCHESTRATION WORKER PREAMBLE]\n\
You are a dispatched worker inside Tetra. Authority belongs solely to this assignment:\n\
- Run ID: {}\n\
- Task ID: {}\n\
- Dispatch ID: {}\n\
- Parent Pane: {parent_label}\n\
- Binary: tetra (already on PATH inside this Tetra terminal; fallback: \"$TERAX_CLI\"){reused_notice}\n\
\n\
Rules:\n\
1. Work strictly within the Task specification below.\n\
2. When you need coordinator input, run:\n\
   tetra orch ask --body \"<question>\" --json\n\
   (If status==\"pending\", resume with: tetra orch ask --resume <message_id> --json)\n\
3. Before finishing, check for coordinator follow-ups:\n\
   tetra orch check --json\n\
4. Report completion exactly once by running:\n\
   tetra orch worker-done --task {} --dispatch {} --outcome succeeded|failed --summary \"<3-sentence summary>\" --json\n\
   (Include --files-modified a,b when files changed.)\n\
5. Workers launch with full permissions enabled by default. Still, if any tetra command fails with runtime_access_denied (Operation not permitted) inside a manually sandboxed shell or --command override, re-run requesting escalated permissions (for example sandbox_permissions=[\"require_escalated\"] in Codex) and do not treat Tetra as down.\n\
6. During long silent phases without terminal output, send a heartbeat via:\n\
   tetra orch heartbeat --dispatch {} --phase \"<phase>\" --json\n\
\n\
{gates_block}Task Title: {}\n\
Task Spec:\n\
{spec_section}",
        ctx.run_id, ctx.task_id, ctx.dispatch_id, ctx.task_id, ctx.dispatch_id, ctx.dispatch_id, ctx.task_title
    )
}

pub fn render_preamble(
    ctx: &PreambleContext<'_>,
    prompts_dir: Option<&Path>,
) -> Result<RenderedPreamble, OrchError> {
    let full = format_preamble_body(ctx, ctx.task_spec, true);
    if posix_single_quote(&full).len() <= MAX_INLINE_PREAMBLE_BYTES {
        return Ok(RenderedPreamble {
            inline_prompt: full,
            prompt_file: None,
        });
    }

    let dir = prompts_dir.ok_or_else(|| {
        OrchError::WorkerStartFailed("prompts directory unavailable for large task spec".into())
    })?;
    fs::create_dir_all(dir).map_err(|err| {
        OrchError::WorkerStartFailed(format!(
            "create orchestration prompts dir {}: {err}",
            dir.display()
        ))
    })?;
    let path = dir.join(format!("{}.md", ctx.dispatch_id));
    fs::write(&path, full.as_bytes()).map_err(|err| {
        OrchError::WorkerStartFailed(format!("write prompt file {}: {err}", path.display()))
    })?;

    let pointer = format!(
        "Task spec exceeds inline limit; read the complete instructions and spec from {} before acting.",
        path.display()
    );
    let compact = format_preamble_body(ctx, &pointer, true);
    let inline_prompt = if posix_single_quote(&compact).len() <= MAX_INLINE_PREAMBLE_BYTES {
        compact
    } else {
        let pointer_with_gates = format!(
            "Task spec and decision gates exceed inline limit; read the complete instructions, approved decision gates, and spec from {} before acting.",
            path.display()
        );
        format_preamble_body(ctx, &pointer_with_gates, false)
    };
    Ok(RenderedPreamble {
        inline_prompt,
        prompt_file: Some(path),
    })
}

/// Maps requested CLI name to `(canonical_label, primary_executable_name)`.
/// Verified full-permission / YOLO flags from `--help` (v1 POSIX shells):
/// - `claude`: `claude --dangerously-skip-permissions -- <prompt>`
/// - `codex`: `codex --no-daemon --dangerously-bypass-approvals-and-sandbox -- <prompt>` (`--no-daemon` avoids inheriting a stale daemon's PATH/TERAX_* env)
/// - `gemini`: `gemini --yolo --skip-trust -i <prompt>`
/// - `opencode`: `opencode --auto --prompt <prompt>`
/// - `qwen`: `qwen --yolo -i <prompt>` (`-i` keeps interactive mode instead of one-shot positional)
/// - `agy` (`antigravity` alias): `agy --dangerously-skip-permissions -i <prompt>`
/// - `copilot`: `copilot --allow-all -i <prompt>`
/// - `cursor-agent` (`cursor` / `agent` aliases): `cursor-agent --yolo --trust -- <prompt>` or `agent --yolo --trust -- <prompt>`
pub fn resolve_agent_binary(
    raw: &str,
    binary_exists: impl Fn(&str) -> bool,
) -> Result<(&'static str, &'static str), OrchError> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "claude" => Ok(("claude", "claude")),
        "codex" => Ok(("codex", "codex")),
        "gemini" => Ok(("gemini", "gemini")),
        "opencode" => Ok(("opencode", "opencode")),
        "qwen" => Ok(("qwen", "qwen")),
        "agy" | "antigravity" => Ok(("agy", "agy")),
        "copilot" | "github-copilot" | "github-copilot-cli" => Ok(("copilot", "copilot")),
        "cursor" | "cursor-agent" => {
            if !binary_exists("cursor-agent") && binary_exists("agent") {
                Ok(("cursor-agent", "agent"))
            } else {
                Ok(("cursor-agent", "cursor-agent"))
            }
        }
        "agent" => {
            if !binary_exists("agent") && binary_exists("cursor-agent") {
                Ok(("cursor-agent", "cursor-agent"))
            } else {
                Ok(("cursor-agent", "agent"))
            }
        }
        "" => Err(OrchError::InvalidParams("agent must not be empty".into())),
        _ => Err(OrchError::UnsupportedAgent(format!(
            "unsupported agent '{}'; supported agents: claude, codex, gemini, opencode, qwen, agy, cursor-agent, copilot (or pass --command)",
            raw.trim()
        ))),
    }
}

pub fn normalize_agent_binary(raw: &str) -> Result<(&'static str, &'static str), OrchError> {
    resolve_agent_binary(raw, |_| true)
}

fn format_agent_command(canonical: &str, binary: &str, quoted_prompt: &str) -> String {
    match canonical {
        "claude" => format!("{binary} --dangerously-skip-permissions -- {quoted_prompt}"),
        "cursor-agent" => format!("{binary} --yolo --trust -- {quoted_prompt}"),
        "codex" => format!(
            "{binary} --no-daemon --dangerously-bypass-approvals-and-sandbox -- {quoted_prompt}"
        ),
        "gemini" => format!("{binary} --yolo --skip-trust -i {quoted_prompt}"),
        "agy" => format!("{binary} --dangerously-skip-permissions -i {quoted_prompt}"),
        "qwen" => format!("{binary} --yolo -i {quoted_prompt}"),
        "copilot" => format!("{binary} --allow-all -i {quoted_prompt}"),
        "opencode" => format!("{binary} --auto --prompt {quoted_prompt}"),
        _ => unreachable!("normalized agent binary is exhaustive"),
    }
}

pub fn validate_custom_command(raw: &str) -> Result<String, OrchError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || raw.contains('\0') {
        return Err(OrchError::InvalidParams(
            "command must be non-empty and must not contain NUL".into(),
        ));
    }
    if raw.len() + 1 > MAX_COMMAND_BYTES {
        return Err(OrchError::InvalidParams(format!(
            "command exceeds {MAX_COMMAND_BYTES} bytes"
        )));
    }
    Ok(raw.to_owned())
}

pub fn validate_tui_reuse_agent(
    agent: Option<&str>,
    command: Option<&str>,
    live_agent_name: Option<&str>,
    binary_exists: impl Fn(&str) -> bool,
) -> Result<&'static str, OrchError> {
    let raw_agent = match (agent, command) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(OrchError::InvalidParams(
                "worker.start requires exactly one of 'agent' or 'command'".into(),
            ));
        }
        (None, Some(_)) => {
            return Err(OrchError::InvalidTransition(
                "cannot run custom 'command' inside a live interactive agent TUI; exit the agent to a shell prompt or pass 'agent'"
                    .into(),
            ));
        }
        (Some(raw), None) => raw,
    };

    let (canonical, binary) = resolve_agent_binary(raw_agent, &binary_exists)?;
    if !binary_exists(binary) {
        return Err(OrchError::UnsupportedAgent(format!(
            "agent CLI '{binary}' was not found on PATH; install it or pass --command"
        )));
    }
    if let Some(live_raw) = live_agent_name.map(str::trim).filter(|s| !s.is_empty()) {
        // Generic "agent" placeholder from reducer.rs marks unidentified OSC/hook state, not a specific CLI.
        if !live_raw.eq_ignore_ascii_case("agent") {
            match normalize_agent_binary(live_raw) {
                Ok((live_canonical, _)) => {
                    if live_canonical != canonical {
                        return Err(OrchError::InvalidTransition(format!(
                            "pane is running live '{live_canonical}' TUI; cannot reuse as '{canonical}' without exiting to shell"
                        )));
                    }
                }
                Err(_) => {
                    return Err(OrchError::InvalidTransition(format!(
                        "pane is running live '{live_raw}' TUI; cannot reuse as '{canonical}' without exiting to shell"
                    )));
                }
            }
        }
    }
    Ok(canonical)
}

pub fn build_tui_reuse_plan(
    agent: Option<&str>,
    command: Option<&str>,
    live_agent_name: Option<&str>,
    ctx: &PreambleContext<'_>,
    prompts_dir: &Path,
    binary_exists: impl Fn(&str) -> bool,
) -> Result<TuiReusePlan, OrchError> {
    let canonical = validate_tui_reuse_agent(agent, command, live_agent_name, binary_exists)?;
    fs::create_dir_all(prompts_dir).map_err(|err| {
        OrchError::WorkerStartFailed(format!(
            "create orchestration prompts dir {}: {err}",
            prompts_dir.display()
        ))
    })?;
    let path = prompts_dir.join(format!("{}.md", ctx.dispatch_id));
    let full = format_preamble_body_with_notice(ctx, ctx.task_spec, true, true);
    fs::write(&path, full.as_bytes()).map_err(|err| {
        OrchError::WorkerStartFailed(format!("write prompt file {}: {err}", path.display()))
    })?;

    let path_str = path.display().to_string();
    if path_str.contains(['\n', '\r', '\0']) {
        return Err(OrchError::WorkerStartFailed(
            "prompt file path contains invalid control characters".into(),
        ));
    }

    let tui_prompt = format!(
        "[TETRA ORCHESTRATION WORKER PREAMBLE] Reused-terminal assignment: Run ID={}, Task ID={}, Dispatch ID={}. Ignore any older TETRA_ORCH_* env vars or prior tasks in this session. Read the complete assignment and task spec from {} before acting, and when finished report once via: tetra orch worker-done --task {} --dispatch {} --outcome succeeded|failed --summary \"<3-sentence summary>\" --json",
        ctx.run_id,
        ctx.task_id,
        ctx.dispatch_id,
        posix_single_quote(&path_str),
        ctx.task_id,
        ctx.dispatch_id,
    );
    if tui_prompt.contains(['\n', '\r', '\0']) || tui_prompt.len() + 1 > MAX_COMMAND_BYTES {
        return Err(OrchError::WorkerStartFailed(
            "reused-terminal TUI prompt exceeds bounds or contains control characters".into(),
        ));
    }

    Ok(TuiReusePlan {
        tui_prompt,
        agent_label: canonical.to_owned(),
        prompt_file: path,
    })
}

pub fn build_launch_plan(
    agent: Option<&str>,
    command: Option<&str>,
    ctx: &PreambleContext<'_>,
    prompts_dir: Option<&Path>,
    binary_exists: impl Fn(&str) -> bool,
) -> Result<LaunchPlan, OrchError> {
    let env_prefix = format!(
        "export TETRA_ORCH_RUN_ID={} TETRA_ORCH_TASK_ID={} TETRA_ORCH_DISPATCH_ID={}; ",
        posix_single_quote(ctx.run_id),
        posix_single_quote(ctx.task_id),
        posix_single_quote(ctx.dispatch_id),
    );

    match (agent, command) {
        (Some(_), Some(_)) | (None, None) => Err(OrchError::InvalidParams(
            "worker.start requires exactly one of 'agent' or 'command'".into(),
        )),
        (None, Some(raw_cmd)) => {
            let cmd = validate_custom_command(raw_cmd)?;
            Ok(LaunchPlan {
                shell_command: format!("{env_prefix}{cmd}"),
                agent_label: "custom".to_owned(),
                prompt_file: None,
            })
        }
        (Some(raw_agent), None) => {
            let (canonical, binary) = resolve_agent_binary(raw_agent, &binary_exists)?;
            if !binary_exists(binary) {
                return Err(OrchError::UnsupportedAgent(format!(
                    "agent CLI '{binary}' was not found on PATH; install it or pass --command"
                )));
            }
            let rendered = render_preamble(ctx, prompts_dir)?;
            let quoted = posix_single_quote(&rendered.inline_prompt);
            let invoke = format_agent_command(canonical, binary, &quoted);
            Ok(LaunchPlan {
                shell_command: format!("{env_prefix}{invoke}"),
                agent_label: canonical.to_owned(),
                prompt_file: rendered.prompt_file,
            })
        }
    }
}

pub fn agent_state_label(state: AgentState) -> &'static str {
    match state {
        AgentState::Starting => "starting",
        AgentState::Working => "working",
        AgentState::NeedsInput => "needs_input",
        AgentState::NeedsApproval => "needs_approval",
        AgentState::Done => "done",
        AgentState::Error => "error",
        AgentState::Idle => "idle",
        AgentState::Exited => "exited",
    }
}

pub fn classify_liveness(
    pty_alive: bool,
    agent_state: Option<AgentState>,
    dispatch_status: DispatchStatus,
    terminal_state: TerminalState,
) -> (&'static str, &'static str) {
    if terminal_state == TerminalState::Released {
        return ("exited", "worker_released");
    }
    if !pty_alive {
        return ("exited", "pty_exited");
    }
    match agent_state {
        Some(AgentState::Exited) => ("exited", "agent_exited"),
        Some(AgentState::Starting) => ("live", "agent_starting"),
        Some(AgentState::Working) => ("live", "agent_working"),
        Some(AgentState::NeedsInput) => ("live", "agent_needs_input"),
        Some(AgentState::NeedsApproval) => ("live", "agent_needs_approval"),
        Some(AgentState::Done) => ("live", "agent_done"),
        Some(AgentState::Error) => ("live", "agent_error"),
        Some(AgentState::Idle) => ("live", "agent_idle"),
        None if dispatch_status == DispatchStatus::Active => {
            ("unverifiable", "pty_alive_no_agent_signal")
        }
        None => ("live", "pty_alive_settled"),
    }
}
