use std::ffi::OsString;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use terax_control_protocol::{
    CallerContext, ControlDescriptor, ControlRequest, MAX_TIMEOUT_MS, METHOD_ORCH_GATE_CREATE,
    METHOD_ORCH_GATE_LIST, METHOD_ORCH_GATE_RESOLVE, METHOD_ORCH_GATE_WAIT,
    METHOD_ORCH_MESSAGE_ASK, METHOD_ORCH_MESSAGE_CHECK, METHOD_ORCH_MESSAGE_REPLY,
    METHOD_ORCH_MESSAGE_SEND, METHOD_ORCH_RUN_CLOSE, METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST,
    METHOD_ORCH_RUN_SHOW, METHOD_ORCH_TASK_CREATE, METHOD_ORCH_TASK_LIST, METHOD_ORCH_TASK_UPDATE,
    METHOD_ORCH_WORKER_ABANDON, METHOD_ORCH_WORKER_DONE, METHOD_ORCH_WORKER_HEARTBEAT,
    METHOD_ORCH_WORKER_LIST, METHOD_ORCH_WORKER_READ, METHOD_ORCH_WORKER_RELEASE,
    METHOD_ORCH_WORKER_RETAIN, METHOD_ORCH_WORKER_SHOW, METHOD_ORCH_WORKER_START,
    METHOD_ORCH_WORKER_STOP, PROTOCOL_VERSION,
};

use crate::{
    Action, CliError, DEFAULT_TIMEOUTS, EXIT_PROTOCOL, EXIT_REQUEST, EXIT_USAGE, GIT_TIMEOUT_MS,
    Timeouts, request_id, send_request, str_field, take_flag_value, take_subcommand, usage_error,
};

pub(crate) const MAX_SERVER_SLICE_MS: u64 = 240_000;
pub(crate) const MAX_CLI_WAIT_MS: u64 = 3_600_000;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_WAIT_READY_MS: u64 = 8_000;
const MAX_WAIT_READY_MS: u64 = 30_000;
const MAX_READ_LINES: u32 = 2_000;
const MAX_WORKTREE_SLUG_LEN: usize = 120;
const MIN_LEASE_TTL_MS: u64 = 10_000;
const MAX_LEASE_TTL_MS: u64 = 3_600_000;
const MAX_HEARTBEAT_PHASE_BYTES: usize = 64;
const MAX_RETRY_ID_BYTES: usize = 128;

#[derive(Debug, PartialEq)]
pub(crate) enum OrchWaitAction {
    Check {
        run_id: Option<String>,
        dispatch_id: Option<String>,
        ack: Option<String>,
        types: Vec<String>,
        total_timeout_ms: u64,
    },
    Ask {
        run_id: Option<String>,
        dispatch_id: Option<String>,
        body: Option<String>,
        resume_message_id: Option<String>,
        total_timeout_ms: u64,
    },
    GateWait {
        gate_id: String,
        total_timeout_ms: u64,
    },
}

pub(crate) fn parse_orch(mut args: Vec<OsString>) -> Result<Action, CliError> {
    match take_subcommand(&mut args, "orchestration")?.as_str() {
        "--help" => Ok(Action::Help),
        "run-create" => parse_run_create(args),
        "run-list" => parse_run_list(args),
        "run-show" => parse_run_show(args),
        "run-close" => parse_run_close(args),
        "task-create" => parse_task_create(args),
        "task-list" => parse_task_list(args),
        "task-update" => parse_task_update(args),
        "worker-start" => parse_worker_start(args),
        "worker-list" => parse_worker_list(args),
        "worker-show" => parse_dispatch_only(args, METHOD_ORCH_WORKER_SHOW, "worker-show", None),
        "worker-read" => parse_worker_read(args),
        "worker-stop" => parse_worker_stop(args),
        "worker-release" => {
            parse_dispatch_only(args, METHOD_ORCH_WORKER_RELEASE, "worker-release", Some(15_000))
        }
        "heartbeat" | "worker-heartbeat" => parse_worker_heartbeat(args),
        "worker-retain" => parse_dispatch_only(args, METHOD_ORCH_WORKER_RETAIN, "worker-retain", None),
        "worker-abandon" => parse_worker_abandon(args),
        "send" => parse_send(args),
        "check" => parse_check(args),
        "ask" => parse_ask(args),
        "reply" => parse_reply(args),
        "worker-done" => parse_worker_done(args),
        "gate-create" => parse_gate_create(args),
        "gate-list" => parse_gate_list(args),
        "gate-resolve" => parse_gate_resolve(args),
        "gate-wait" => parse_gate_wait(args),
        other => Err(CliError::new(
            "unsupported_command",
            format!(
                "unsupported orchestration subcommand '{other}'; expected: run-create, run-list, run-show, run-close, task-create, task-list, task-update, worker-start, worker-list, worker-show, worker-read, worker-stop, worker-release, heartbeat, worker-retain, worker-abandon, send, check, ask, reply, worker-done, gate-create, gate-list, gate-resolve, gate-wait"
            ),
            EXIT_USAGE,
        )),
    }
}

fn parse_csv_values(raw: &str, out: &mut Vec<String>) {
    for part in raw.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
}

fn parse_u64_range_flag(
    args: &[OsString],
    index: &mut usize,
    flag: &str,
    min: u64,
    max: u64,
) -> Result<u64, CliError> {
    let raw = take_flag_value(args, index, flag)?;
    let parsed = raw
        .parse::<u64>()
        .ok()
        .filter(|value| *value >= min && *value <= max)
        .ok_or_else(|| usage_error(format!("{flag} requires an integer between {min} and {max}")))?;
    Ok(parsed)
}

fn parse_u32_range_flag(
    args: &[OsString],
    index: &mut usize,
    flag: &str,
    min: u32,
    max: u32,
) -> Result<u32, CliError> {
    let raw = take_flag_value(args, index, flag)?;
    let parsed = raw
        .parse::<u32>()
        .ok()
        .filter(|value| *value >= min && *value <= max)
        .ok_or_else(|| usage_error(format!("{flag} requires an integer between {min} and {max}")))?;
    Ok(parsed)
}

fn validate_run_status(raw: &str) -> Result<(), CliError> {
    match raw.trim() {
        "open" | "closed" => Ok(()),
        other => Err(usage_error(format!(
            "invalid run status '{other}'; expected 'open' or 'closed'"
        ))),
    }
}

fn validate_task_status(raw: &str) -> Result<(), CliError> {
    match raw.trim() {
        "pending" | "in_progress" | "completed" | "failed" | "cancelled" => Ok(()),
        other => Err(usage_error(format!(
            "invalid task status '{other}'; expected pending, in_progress, completed, failed, or cancelled"
        ))),
    }
}

fn validate_message_type(raw: &str) -> Result<(), CliError> {
    match raw.trim() {
        "note" | "question" | "reply" | "escalation" | "worker_done" => Ok(()),
        other => Err(usage_error(format!(
            "invalid message type '{other}'; expected note, question, reply, escalation, or worker_done"
        ))),
    }
}

fn validate_outcome(raw: &str) -> Result<(), CliError> {
    match raw.trim() {
        "succeeded" | "failed" => Ok(()),
        other => Err(usage_error(format!(
            "invalid outcome '{other}'; expected 'succeeded' or 'failed'"
        ))),
    }
}

fn validate_gate_stage(raw: &str) -> Result<(), CliError> {
    match raw.trim() {
        "pre_dispatch" | "post_completion" => Ok(()),
        other => Err(usage_error(format!(
            "invalid gate stage '{other}'; expected 'pre_dispatch' or 'post_completion'"
        ))),
    }
}

fn validate_gate_status(raw: &str) -> Result<(), CliError> {
    match raw.trim() {
        "pending" | "approved" | "rejected" | "cancelled" => Ok(()),
        other => Err(usage_error(format!(
            "invalid gate status '{other}'; expected pending, approved, rejected, or cancelled"
        ))),
    }
}

fn validate_gate_outcome(raw: &str) -> Result<(), CliError> {
    match raw.trim() {
        "approved" | "rejected" | "cancelled" => Ok(()),
        other => Err(usage_error(format!(
            "invalid gate outcome '{other}'; expected approved, rejected, or cancelled"
        ))),
    }
}

fn parse_gate_options(raw: &str, out: &mut Vec<String>) -> Result<(), CliError> {
    let trimmed = raw.trim();
    if trimmed.starts_with('[') {
        let items: Vec<String> = serde_json::from_str(trimmed).map_err(|_| {
            usage_error(
                "invalid JSON array for --options; expected JSON string array or comma-separated values",
            )
        })?;
        for item in items {
            let opt = item.trim();
            if opt.is_empty() {
                return Err(usage_error("--options items must not be empty"));
            }
            out.push(opt.to_owned());
        }
        return Ok(());
    }
    let parsed: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if parsed.is_empty() {
        return Err(usage_error("--options requires at least one non-empty option"));
    }
    out.extend(parsed);
    Ok(())
}

fn parse_worktree_mode(raw: &str) -> Result<bool, CliError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("current") {
        return Ok(false);
    }
    if let Some(slug) = trimmed.strip_prefix("new:") {
        let cleaned = slug.trim();
        if cleaned.is_empty() || cleaned.contains('\0') || cleaned.len() > MAX_WORKTREE_SLUG_LEN {
            return Err(usage_error(format!(
                "worktree name in 'new:<name>' must be 1-{MAX_WORKTREE_SLUG_LEN} valid characters"
            )));
        }
        return Ok(true);
    }
    Err(usage_error(format!(
        "invalid --worktree value '{trimmed}'; expected 'current' or 'new:<name>'"
    )))
}

fn reject_extra_arg(cmd: &str, raw: &OsString) -> CliError {
    match raw.to_str() {
        Some(other) if other.starts_with('-') => {
            usage_error(format!("unknown orch {cmd} option '{other}'"))
        }
        Some(other) => usage_error(format!(
            "unexpected positional argument '{other}' for orch {cmd}"
        )),
        None => usage_error("argument must be valid UTF-8"),
    }
}

fn parse_run_create(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut objective: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--objective") => objective = Some(take_flag_value(&args, &mut i, "--objective")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("run-create", &args[i])),
        }
        i += 1;
    }
    let objective =
        objective.ok_or_else(|| usage_error("orch run-create requires --objective <text>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_RUN_CREATE,
        params: json!({ "objective": objective }),
        timeout_ms: None,
    })
}

fn parse_run_list(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut status: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--status") => {
                let raw = take_flag_value(&args, &mut i, "--status")?;
                validate_run_status(&raw)?;
                status = Some(raw.trim().to_owned());
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("run-list", &args[i])),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_ORCH_RUN_LIST,
        params: json!({ "status": status }),
        timeout_ms: None,
    })
}

fn parse_run_show(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("run-show", &args[i])),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_ORCH_RUN_SHOW,
        params: json!({ "runId": run_id }),
        timeout_ms: None,
    })
}

fn parse_run_close(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("run-close", &args[i])),
        }
        i += 1;
    }
    let run_id = run_id.ok_or_else(|| usage_error("orch run-close requires --run <run_id>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_RUN_CLOSE,
        params: json!({ "runId": run_id }),
        timeout_ms: None,
    })
}

fn parse_task_create(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut title: Option<String> = None;
    let mut spec: Option<String> = None;
    let mut deps: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--title") => title = Some(take_flag_value(&args, &mut i, "--title")?),
            Some("--spec") => spec = Some(take_flag_value(&args, &mut i, "--spec")?),
            Some("--deps") => {
                let raw = take_flag_value(&args, &mut i, "--deps")?;
                parse_csv_values(&raw, &mut deps);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("task-create", &args[i])),
        }
        i += 1;
    }
    let title = title.ok_or_else(|| usage_error("orch task-create requires --title <title>"))?;
    let spec = spec.ok_or_else(|| usage_error("orch task-create requires --spec <text>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_TASK_CREATE,
        params: json!({
            "runId": run_id,
            "title": title,
            "spec": spec,
            "deps": deps,
        }),
        timeout_ms: None,
    })
}

fn parse_task_list(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut status: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--status") => {
                let raw = take_flag_value(&args, &mut i, "--status")?;
                validate_task_status(&raw)?;
                status = Some(raw.trim().to_owned());
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("task-list", &args[i])),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_ORCH_TASK_LIST,
        params: json!({
            "runId": run_id,
            "status": status,
        }),
        timeout_ms: None,
    })
}

fn parse_task_update(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut task_id: Option<String> = None;
    let mut status: Option<String> = None;
    let mut note: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--task") => task_id = Some(take_flag_value(&args, &mut i, "--task")?),
            Some("--status") => {
                let raw = take_flag_value(&args, &mut i, "--status")?;
                validate_task_status(&raw)?;
                status = Some(raw.trim().to_owned());
            }
            Some("--note") => note = Some(take_flag_value(&args, &mut i, "--note")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("task-update", &args[i])),
        }
        i += 1;
    }
    let task_id =
        task_id.ok_or_else(|| usage_error("orch task-update requires --task <task_id>"))?;
    let status = status.ok_or_else(|| usage_error("orch task-update requires --status <status>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_TASK_UPDATE,
        params: json!({
            "taskId": task_id,
            "status": status,
            "note": note,
        }),
        timeout_ms: None,
    })
}

fn parse_worker_start(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut spec: Option<String> = None;
    let mut task_id: Option<String> = None;
    let mut title: Option<String> = None;
    let mut worktree: Option<String> = None;
    let mut worktree_is_new = false;
    let mut project: Option<String> = None;
    let mut base: Option<String> = None;
    let mut space_id: Option<String> = None;
    let mut agent: Option<String> = None;
    let mut command: Option<String> = None;
    let mut focus = true;
    let mut wait_ready_ms: Option<u64> = None;
    let mut pane_id: Option<u32> = None;
    let mut retry_of: Option<String> = None;
    let mut lease_ms: Option<u64> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--spec") => spec = Some(take_flag_value(&args, &mut i, "--spec")?),
            Some("--task") => task_id = Some(take_flag_value(&args, &mut i, "--task")?),
            Some("--title") => title = Some(take_flag_value(&args, &mut i, "--title")?),
            Some("--worktree") => {
                let raw = take_flag_value(&args, &mut i, "--worktree")?;
                worktree_is_new = parse_worktree_mode(&raw)?;
                worktree = Some(raw);
            }
            Some("--project" | "-p") => {
                project = Some(take_flag_value(&args, &mut i, "--project")?);
            }
            Some("--base") => base = Some(take_flag_value(&args, &mut i, "--base")?),
            Some("--space") => space_id = Some(take_flag_value(&args, &mut i, "--space")?),
            Some("--agent") => agent = Some(take_flag_value(&args, &mut i, "--agent")?),
            Some("--command" | "-c") => {
                command = Some(take_flag_value(&args, &mut i, "--command")?);
            }
            Some("--no-focus") => focus = false,
            Some("--wait-ready-ms") => {
                wait_ready_ms = Some(parse_u64_range_flag(
                    &args,
                    &mut i,
                    "--wait-ready-ms",
                    1,
                    MAX_WAIT_READY_MS,
                )?);
            }
            Some("--pane") => {
                pane_id = Some(parse_u32_range_flag(&args, &mut i, "--pane", 1, u32::MAX)?);
            }
            Some("--retry-of") => {
                let raw = take_flag_value(&args, &mut i, "--retry-of")?;
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.contains('\0') || trimmed.len() > MAX_RETRY_ID_BYTES {
                    return Err(usage_error("--retry-of requires a valid dispatch id"));
                }
                retry_of = Some(trimmed.to_owned());
            }
            Some("--lease-ms") => {
                let raw = take_flag_value(&args, &mut i, "--lease-ms")?;
                let parsed = raw
                    .parse::<u64>()
                    .ok()
                    .filter(|value| *value == 0 || (MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(value))
                    .ok_or_else(|| {
                        usage_error(format!(
                            "--lease-ms requires 0 or an integer between {MIN_LEASE_TTL_MS} and {MAX_LEASE_TTL_MS}"
                        ))
                    })?;
                lease_ms = Some(parsed);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("worker-start", &args[i])),
        }
        i += 1;
    }

    match (&spec, &task_id) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(usage_error(
                "orch worker-start requires exactly one of --spec or --task",
            ));
        }
        _ => {}
    }
    if title.is_some() && task_id.is_some() {
        return Err(usage_error("--title can only be used with --spec"));
    }
    match (&agent, &command) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(usage_error(
                "orch worker-start requires exactly one of --agent or --command",
            ));
        }
        _ => {}
    }
    if worktree_is_new && space_id.is_some() {
        return Err(usage_error(
            "--space cannot be combined with --worktree new:<name>",
        ));
    }
    if pane_id.is_some() && worktree_is_new {
        return Err(usage_error(
            "--pane cannot be combined with --worktree new:<name>",
        ));
    }
    if pane_id.is_some() && (project.is_some() || base.is_some()) {
        return Err(usage_error(
            "--pane cannot be combined with --project or --base",
        ));
    }
    if retry_of.is_some() && spec.is_some() {
        return Err(usage_error(
            "--retry-of requires --task <task_id> and cannot be combined with --spec",
        ));
    }

    let ready = wait_ready_ms.unwrap_or(DEFAULT_WAIT_READY_MS);
    let base_buffer = if worktree_is_new {
        GIT_TIMEOUT_MS
    } else {
        15_000
    };
    let req_timeout = ready.saturating_add(base_buffer).min(MAX_TIMEOUT_MS);

    let mut params = json!({
        "runId": run_id,
        "spec": spec,
        "taskId": task_id,
        "title": title,
        "worktree": worktree,
        "project": project,
        "base": base,
        "spaceId": space_id,
        "agent": agent,
        "command": command,
        "focus": focus,
        "waitReadyMs": wait_ready_ms,
    });
    if let Some(obj) = params.as_object_mut() {
        if let Some(pid) = pane_id {
            obj.insert("paneId".to_owned(), json!(pid));
        }
        if let Some(ref retry) = retry_of {
            obj.insert("retryOf".to_owned(), json!(retry));
        }
        if let Some(lease) = lease_ms {
            obj.insert("leaseMs".to_owned(), json!(lease));
        }
    }

    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_START,
        params,
        timeout_ms: Some(req_timeout),
    })
}

fn parse_worker_list(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("worker-list", &args[i])),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_LIST,
        params: json!({ "runId": run_id }),
        timeout_ms: None,
    })
}

fn parse_dispatch_only(
    args: Vec<OsString>,
    method: &'static str,
    cmd: &str,
    timeout_ms: Option<u64>,
) -> Result<Action, CliError> {
    let mut dispatch_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--dispatch") => {
                let raw = take_flag_value(&args, &mut i, "--dispatch")?;
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.contains('\0') {
                    return Err(usage_error("--dispatch must not be empty"));
                }
                dispatch_id = Some(trimmed.to_owned());
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg(cmd, &args[i])),
        }
        i += 1;
    }
    let dispatch_id = dispatch_id
        .ok_or_else(|| usage_error(format!("orch {cmd} requires --dispatch <dispatch_id>")))?;
    Ok(Action::Request {
        method,
        params: json!({ "dispatchId": dispatch_id }),
        timeout_ms,
    })
}

fn parse_worker_heartbeat(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut dispatch_id: Option<String> = None;
    let mut phase: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--dispatch") => {
                let raw = take_flag_value(&args, &mut i, "--dispatch")?;
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.contains('\0') {
                    return Err(usage_error("--dispatch must not be empty"));
                }
                dispatch_id = Some(trimmed.to_owned());
            }
            Some("--phase") => {
                let raw = take_flag_value(&args, &mut i, "--phase")?;
                let trimmed = raw.trim();
                if trimmed.is_empty()
                    || trimmed.contains('\0')
                    || trimmed.len() > MAX_HEARTBEAT_PHASE_BYTES
                {
                    return Err(usage_error(format!(
                        "--phase must be 1-{MAX_HEARTBEAT_PHASE_BYTES} bytes without NUL"
                    )));
                }
                phase = Some(trimmed.to_owned());
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("heartbeat", &args[i])),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_HEARTBEAT,
        params: json!({
            "dispatchId": dispatch_id,
            "phase": phase,
        }),
        timeout_ms: None,
    })
}

fn parse_worker_abandon(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut dispatch_id: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--dispatch") => {
                let raw = take_flag_value(&args, &mut i, "--dispatch")?;
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.contains('\0') {
                    return Err(usage_error("--dispatch must not be empty"));
                }
                dispatch_id = Some(trimmed.to_owned());
            }
            Some("--reason") => {
                let raw = take_flag_value(&args, &mut i, "--reason")?;
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.contains('\0') {
                    return Err(usage_error("--reason must not be empty"));
                }
                reason = Some(trimmed.to_owned());
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("worker-abandon", &args[i])),
        }
        i += 1;
    }
    let dispatch_id = dispatch_id
        .ok_or_else(|| usage_error("orch worker-abandon requires --dispatch <dispatch_id>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_ABANDON,
        params: json!({
            "dispatchId": dispatch_id,
            "reason": reason,
        }),
        timeout_ms: None,
    })
}

fn parse_worker_read(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut dispatch_id: Option<String> = None;
    let mut lines: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--dispatch") => {
                dispatch_id = Some(take_flag_value(&args, &mut i, "--dispatch")?);
            }
            Some("--lines" | "-n") => {
                lines = Some(parse_u32_range_flag(
                    &args,
                    &mut i,
                    "--lines",
                    1,
                    MAX_READ_LINES,
                )?);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("worker-read", &args[i])),
        }
        i += 1;
    }
    let dispatch_id = dispatch_id
        .ok_or_else(|| usage_error("orch worker-read requires --dispatch <dispatch_id>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_READ,
        params: json!({
            "dispatchId": dispatch_id,
            "lines": lines,
        }),
        timeout_ms: None,
    })
}

fn parse_worker_stop(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut dispatch_id: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--dispatch") => {
                dispatch_id = Some(take_flag_value(&args, &mut i, "--dispatch")?);
            }
            Some("--reason") => reason = Some(take_flag_value(&args, &mut i, "--reason")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("worker-stop", &args[i])),
        }
        i += 1;
    }
    let dispatch_id = dispatch_id
        .ok_or_else(|| usage_error("orch worker-stop requires --dispatch <dispatch_id>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_STOP,
        params: json!({
            "dispatchId": dispatch_id,
            "reason": reason,
        }),
        timeout_ms: Some(15_000),
    })
}

fn parse_send(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut to: Option<String> = None;
    let mut msg_type: Option<String> = None;
    let mut body: Option<String> = None;
    let mut reply_to: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--to") => to = Some(take_flag_value(&args, &mut i, "--to")?),
            Some("--type") => {
                let raw = take_flag_value(&args, &mut i, "--type")?;
                validate_message_type(&raw)?;
                msg_type = Some(raw.trim().to_owned());
            }
            Some("--body") => body = Some(take_flag_value(&args, &mut i, "--body")?),
            Some("--reply-to") => reply_to = Some(take_flag_value(&args, &mut i, "--reply-to")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("send", &args[i])),
        }
        i += 1;
    }
    let to = to.ok_or_else(|| usage_error("orch send requires --to <coordinator|dispatch_id>"))?;
    let msg_type = msg_type.ok_or_else(|| usage_error("orch send requires --type <type>"))?;
    let body = body.ok_or_else(|| usage_error("orch send requires --body <text>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_MESSAGE_SEND,
        params: json!({
            "runId": run_id,
            "to": to,
            "type": msg_type,
            "body": body,
            "replyTo": reply_to,
        }),
        timeout_ms: None,
    })
}

fn parse_check(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut wait = false;
    let mut types: Vec<String> = Vec::new();
    let mut timeout_ms: Option<u64> = None;
    let mut ack: Option<String> = None;
    let mut run_id: Option<String> = None;
    let mut dispatch_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--wait") => wait = true,
            Some("--types") => {
                let raw = take_flag_value(&args, &mut i, "--types")?;
                let mut parsed = Vec::new();
                parse_csv_values(&raw, &mut parsed);
                if parsed.is_empty() {
                    return Err(usage_error("--types requires at least one message type"));
                }
                for item in parsed {
                    validate_message_type(&item)?;
                    if !types.contains(&item) {
                        types.push(item);
                    }
                }
            }
            Some("--timeout-ms") => {
                timeout_ms = Some(parse_u64_range_flag(
                    &args,
                    &mut i,
                    "--timeout-ms",
                    1,
                    MAX_CLI_WAIT_MS,
                )?);
            }
            Some("--ack") => ack = Some(take_flag_value(&args, &mut i, "--ack")?),
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--dispatch") => {
                dispatch_id = Some(take_flag_value(&args, &mut i, "--dispatch")?);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("check", &args[i])),
        }
        i += 1;
    }

    if !wait {
        if timeout_ms.is_some() {
            return Err(usage_error("--timeout-ms requires --wait"));
        }
        return Ok(Action::Request {
            method: METHOD_ORCH_MESSAGE_CHECK,
            params: json!({
                "runId": run_id,
                "dispatchId": dispatch_id,
                "ack": ack,
                "types": types,
                "wait": false,
            }),
            timeout_ms: None,
        });
    }

    Ok(Action::OrchWait(OrchWaitAction::Check {
        run_id,
        dispatch_id,
        ack,
        types,
        total_timeout_ms: timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS),
    }))
}

fn parse_ask(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut body: Option<String> = None;
    let mut resume_message_id: Option<String> = None;
    let mut timeout_ms: Option<u64> = None;
    let mut run_id: Option<String> = None;
    let mut dispatch_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--body") => body = Some(take_flag_value(&args, &mut i, "--body")?),
            Some("--resume") => {
                resume_message_id = Some(take_flag_value(&args, &mut i, "--resume")?);
            }
            Some("--timeout-ms") => {
                timeout_ms = Some(parse_u64_range_flag(
                    &args,
                    &mut i,
                    "--timeout-ms",
                    1,
                    MAX_CLI_WAIT_MS,
                )?);
            }
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--dispatch") => {
                dispatch_id = Some(take_flag_value(&args, &mut i, "--dispatch")?);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("ask", &args[i])),
        }
        i += 1;
    }

    match (&body, &resume_message_id) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(usage_error(
                "orch ask requires exactly one of --body or --resume",
            ));
        }
        _ => {}
    }

    Ok(Action::OrchWait(OrchWaitAction::Ask {
        run_id,
        dispatch_id,
        body,
        resume_message_id,
        total_timeout_ms: timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS),
    }))
}

fn parse_reply(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut message_id: Option<String> = None;
    let mut body: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--id") => message_id = Some(take_flag_value(&args, &mut i, "--id")?),
            Some("--body") => body = Some(take_flag_value(&args, &mut i, "--body")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("reply", &args[i])),
        }
        i += 1;
    }
    let message_id =
        message_id.ok_or_else(|| usage_error("orch reply requires --id <message_id>"))?;
    let body = body.ok_or_else(|| usage_error("orch reply requires --body <text>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_MESSAGE_REPLY,
        params: json!({
            "messageId": message_id,
            "body": body,
        }),
        timeout_ms: None,
    })
}

fn parse_worker_done(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut task_id: Option<String> = None;
    let mut dispatch_id: Option<String> = None;
    let mut outcome: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut files_modified: Vec<String> = Vec::new();
    let mut report_path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--task") => task_id = Some(take_flag_value(&args, &mut i, "--task")?),
            Some("--dispatch") => {
                dispatch_id = Some(take_flag_value(&args, &mut i, "--dispatch")?);
            }
            Some("--outcome") => {
                let raw = take_flag_value(&args, &mut i, "--outcome")?;
                validate_outcome(&raw)?;
                outcome = Some(raw.trim().to_owned());
            }
            Some("--summary") => summary = Some(take_flag_value(&args, &mut i, "--summary")?),
            Some("--files-modified") => {
                let raw = take_flag_value(&args, &mut i, "--files-modified")?;
                parse_csv_values(&raw, &mut files_modified);
            }
            Some("--report-path") => {
                report_path = Some(take_flag_value(&args, &mut i, "--report-path")?);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("worker-done", &args[i])),
        }
        i += 1;
    }

    let task_id = task_id.ok_or_else(|| usage_error("orch worker-done requires --task <task_id>"))?;
    let dispatch_id = dispatch_id
        .ok_or_else(|| usage_error("orch worker-done requires --dispatch <dispatch_id>"))?;
    let outcome = outcome
        .ok_or_else(|| usage_error("orch worker-done requires --outcome <succeeded|failed>"))?;
    let summary =
        summary.ok_or_else(|| usage_error("orch worker-done requires --summary <text>"))?;

    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_DONE,
        params: json!({
            "taskId": task_id,
            "dispatchId": dispatch_id,
            "outcome": outcome,
            "summary": summary,
            "filesModified": files_modified,
            "reportPath": report_path,
        }),
        timeout_ms: None,
    })
}

fn parse_gate_create(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut task_id: Option<String> = None;
    let mut stage: Option<String> = None;
    let mut question: Option<String> = None;
    let mut options: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--task") => task_id = Some(take_flag_value(&args, &mut i, "--task")?),
            Some("--stage") => {
                let raw = take_flag_value(&args, &mut i, "--stage")?;
                validate_gate_stage(&raw)?;
                stage = Some(raw.trim().to_owned());
            }
            Some("--question") => question = Some(take_flag_value(&args, &mut i, "--question")?),
            Some("--options") => {
                let raw = take_flag_value(&args, &mut i, "--options")?;
                parse_gate_options(&raw, &mut options)?;
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("gate-create", &args[i])),
        }
        i += 1;
    }
    let task_id =
        task_id.ok_or_else(|| usage_error("orch gate-create requires --task <task_id>"))?;
    let question =
        question.ok_or_else(|| usage_error("orch gate-create requires --question <text>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_GATE_CREATE,
        params: json!({
            "runId": run_id,
            "taskId": task_id,
            "stage": stage.unwrap_or_else(|| "pre_dispatch".to_owned()),
            "question": question,
            "options": options,
        }),
        timeout_ms: None,
    })
}

fn parse_gate_list(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut run_id: Option<String> = None;
    let mut task_id: Option<String> = None;
    let mut status: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--run") => run_id = Some(take_flag_value(&args, &mut i, "--run")?),
            Some("--task") => task_id = Some(take_flag_value(&args, &mut i, "--task")?),
            Some("--status") => {
                let raw = take_flag_value(&args, &mut i, "--status")?;
                validate_gate_status(&raw)?;
                status = Some(raw.trim().to_owned());
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("gate-list", &args[i])),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_ORCH_GATE_LIST,
        params: json!({
            "runId": run_id,
            "taskId": task_id,
            "status": status,
        }),
        timeout_ms: None,
    })
}

fn parse_gate_resolve(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut gate_id: Option<String> = None;
    let mut outcome: Option<String> = None;
    let mut resolution: Option<String> = None;
    let mut saw_outcome = false;
    let mut saw_status = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--gate") => gate_id = Some(take_flag_value(&args, &mut i, "--gate")?),
            Some("--outcome") => {
                if saw_status {
                    return Err(usage_error("pass either --outcome or --status, not both"));
                }
                let raw = take_flag_value(&args, &mut i, "--outcome")?;
                validate_gate_outcome(&raw)?;
                outcome = Some(raw.trim().to_owned());
                saw_outcome = true;
            }
            Some("--status") => {
                if saw_outcome {
                    return Err(usage_error("pass either --outcome or --status, not both"));
                }
                let raw = take_flag_value(&args, &mut i, "--status")?;
                validate_gate_outcome(&raw)?;
                outcome = Some(raw.trim().to_owned());
                saw_status = true;
            }
            Some("--resolution") => {
                resolution = Some(take_flag_value(&args, &mut i, "--resolution")?);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("gate-resolve", &args[i])),
        }
        i += 1;
    }
    let gate_id =
        gate_id.ok_or_else(|| usage_error("orch gate-resolve requires --gate <gate_id>"))?;
    let resolution =
        resolution.ok_or_else(|| usage_error("orch gate-resolve requires --resolution <text>"))?;
    Ok(Action::Request {
        method: METHOD_ORCH_GATE_RESOLVE,
        params: json!({
            "gateId": gate_id,
            "outcome": outcome.unwrap_or_else(|| "approved".to_owned()),
            "resolution": resolution,
        }),
        timeout_ms: None,
    })
}

fn parse_gate_wait(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut gate_id: Option<String> = None;
    let mut no_wait = false;
    let mut timeout_ms: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--gate") => gate_id = Some(take_flag_value(&args, &mut i, "--gate")?),
            Some("--no-wait") => no_wait = true,
            Some("--timeout-ms") => {
                timeout_ms = Some(parse_u64_range_flag(
                    &args,
                    &mut i,
                    "--timeout-ms",
                    1,
                    MAX_CLI_WAIT_MS,
                )?);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            _ => return Err(reject_extra_arg("gate-wait", &args[i])),
        }
        i += 1;
    }
    let gate_id =
        gate_id.ok_or_else(|| usage_error("orch gate-wait requires --gate <gate_id>"))?;
    if no_wait && timeout_ms.is_some() {
        return Err(usage_error("--timeout-ms cannot be combined with --no-wait"));
    }
    if no_wait {
        return Ok(Action::Request {
            method: METHOD_ORCH_GATE_WAIT,
            params: json!({
                "gateId": gate_id,
                "wait": false,
            }),
            timeout_ms: None,
        });
    }
    Ok(Action::OrchWait(OrchWaitAction::GateWait {
        gate_id,
        total_timeout_ms: timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS),
    }))
}

pub(crate) fn run_orch_wait(
    action: &OrchWaitAction,
    endpoint: &ControlDescriptor,
    caller_pane_id: Option<u32>,
    slice_cap_ms: u64,
) -> Result<(String, &'static str, Value), CliError> {
    let cap = slice_cap_ms.max(1);
    let total_timeout_ms = match action {
        OrchWaitAction::Check {
            total_timeout_ms, ..
        }
        | OrchWaitAction::Ask {
            total_timeout_ms, ..
        }
        | OrchWaitAction::GateWait {
            total_timeout_ms, ..
        } => (*total_timeout_ms).clamp(1, MAX_CLI_WAIT_MS),
    };

    let start = Instant::now();
    let mut remaining_budget_ms = total_timeout_ms;
    let mut slice_index: u64 = 0;

    let mut current_resume = match action {
        OrchWaitAction::Ask {
            resume_message_id, ..
        } => resume_message_id.clone(),
        OrchWaitAction::Check { .. } | OrchWaitAction::GateWait { .. } => None,
    };

    loop {
        let slice_ms = remaining_budget_ms.min(cap).max(1);
        let request_timeout_ms = slice_ms.saturating_add(10_000).min(MAX_TIMEOUT_MS);
        let timeouts = Timeouts {
            connect: DEFAULT_TIMEOUTS.connect,
            io: Duration::from_millis(slice_ms.saturating_add(15_000)),
        };

        let (method, params) = match action {
            OrchWaitAction::Check {
                run_id,
                dispatch_id,
                ack,
                types,
                ..
            } => {
                // Only ack once on slice 0 so later slices never resend a consumed deliveryId.
                let slice_ack = if slice_index == 0 { ack.as_deref() } else { None };
                (
                    METHOD_ORCH_MESSAGE_CHECK,
                    json!({
                        "runId": run_id,
                        "dispatchId": dispatch_id,
                        "ack": slice_ack,
                        "types": types,
                        "wait": true,
                        "timeoutMs": slice_ms,
                    }),
                )
            }
            OrchWaitAction::Ask {
                run_id,
                dispatch_id,
                body,
                ..
            } => {
                let (slice_body, slice_resume) = if let Some(ref msg_id) = current_resume {
                    (None, Some(msg_id.as_str()))
                } else {
                    (body.as_deref(), None)
                };
                (
                    METHOD_ORCH_MESSAGE_ASK,
                    json!({
                        "runId": run_id,
                        "dispatchId": dispatch_id,
                        "body": slice_body,
                        "resumeMessageId": slice_resume,
                        "timeoutMs": slice_ms,
                    }),
                )
            }
            OrchWaitAction::GateWait { gate_id, .. } => (
                METHOD_ORCH_GATE_WAIT,
                json!({
                    "gateId": gate_id,
                    "wait": true,
                    "timeoutMs": slice_ms,
                }),
            ),
        };

        let request = ControlRequest {
            protocol: PROTOCOL_VERSION,
            id: request_id(),
            token: endpoint.token.clone(),
            method: method.to_string(),
            params,
            caller: CallerContext {
                pane_id: caller_pane_id,
            },
            timeout_ms: Some(request_timeout_ms),
        };

        let response = send_request(&endpoint.address, &request, timeouts)?;
        if !response.ok {
            let error = response.error.unwrap_or_else(|| {
                terax_control_protocol::ControlError::new(
                    "request_failed",
                    "Terax rejected the request",
                )
            });
            return Err(CliError::new(error.code, error.message, EXIT_REQUEST).with_id(response.id));
        }

        let result = response.result.unwrap_or(Value::Null);
        match action {
            OrchWaitAction::Check { .. } => {
                let has_messages = result
                    .get("messages")
                    .and_then(Value::as_array)
                    .is_some_and(|items| !items.is_empty());
                let timed_out = result
                    .get("timedOut")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if has_messages || !timed_out {
                    return Ok((response.id, method, result));
                }
            }
            OrchWaitAction::Ask { .. } => {
                let status = result.get("status").and_then(Value::as_str).unwrap_or("");
                if status == "answered" {
                    return Ok((response.id, method, result));
                }
                if status == "pending" {
                    let msg_id = result
                        .get("messageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            CliError::new(
                                "invalid_response",
                                "Terax returned pending ask status without messageId",
                                EXIT_PROTOCOL,
                            )
                        })?;
                    current_resume = Some(msg_id.to_owned());
                } else {
                    return Ok((response.id, method, result));
                }
            }
            OrchWaitAction::GateWait { .. } => {
                let status = result
                    .get("gate")
                    .and_then(|g| g.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let timed_out = result
                    .get("timedOut")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if (!status.is_empty() && status != "pending") || !timed_out {
                    return Ok((response.id, method, result));
                }
            }
        }

        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let wall_remaining = total_timeout_ms.saturating_sub(elapsed_ms);
        remaining_budget_ms = remaining_budget_ms
            .saturating_sub(slice_ms)
            .min(wall_remaining);
        if remaining_budget_ms == 0 {
            return Ok((response.id, method, result));
        }
        slice_index += 1;
    }
}

pub(crate) fn format_orch_result(method: &str, result: &Value) -> Option<String> {
    use std::fmt::Write as _;

    let mut out = String::new();
    match method {
        METHOD_ORCH_RUN_CREATE => {
            let run = &result["run"];
            let _ = writeln!(
                out,
                "Created run {} [{}]  objective={:?}",
                str_field(run, "id"),
                str_field(run, "status"),
                str_field(run, "objective"),
            );
        }
        METHOD_ORCH_RUN_LIST => {
            let runs = result
                .get("runs")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if runs.is_empty() {
                let _ = writeln!(out, "No orchestration runs");
                return Some(out);
            }
            for run in runs {
                let pane = run
                    .get("coordinatorPaneId")
                    .and_then(Value::as_u64)
                    .map_or_else(|| "-".to_owned(), |id| id.to_string());
                let _ = writeln!(
                    out,
                    "{}  [{}]  pane={pane}  {:?}",
                    str_field(run, "id"),
                    str_field(run, "status"),
                    str_field(run, "objective"),
                );
            }
        }
        METHOD_ORCH_RUN_SHOW => {
            let run = &result["run"];
            let tasks = result
                .get("tasks")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let dispatches = result
                .get("dispatches")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let workers = result
                .get("workers")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let gates = result
                .get("gates")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let _ = writeln!(
                out,
                "Run {} [{}]  tasks={} dispatches={} workers={} gates={}",
                str_field(run, "id"),
                str_field(run, "status"),
                tasks.len(),
                dispatches.len(),
                workers.len(),
                gates.len(),
            );
            let _ = writeln!(out, "Objective: {}", str_field(run, "objective"));
            for task in tasks {
                let _ = writeln!(
                    out,
                    "  task {}  [{}]  {:?}",
                    str_field(task, "id"),
                    str_field(task, "status"),
                    str_field(task, "title"),
                );
            }
            for worker in workers {
                let pane = worker.get("paneId").and_then(Value::as_u64).unwrap_or(0);
                let _ = writeln!(
                    out,
                    "  worker {}  dispatch={}  pane={pane}  agent={}  state={}",
                    str_field(worker, "id"),
                    str_field(worker, "dispatchId"),
                    str_field(worker, "agent"),
                    str_field(worker, "terminalState"),
                );
            }
            for gate in gates {
                let _ = writeln!(
                    out,
                    "  gate {}  [{}]  stage={}  task={}  {:?}",
                    str_field(gate, "id"),
                    str_field(gate, "status"),
                    str_field(gate, "stage"),
                    str_field(gate, "taskId"),
                    str_field(gate, "question"),
                );
            }
        }
        METHOD_ORCH_RUN_CLOSE => {
            let run = &result["run"];
            let _ = writeln!(
                out,
                "Closed run {} [{}]",
                str_field(run, "id"),
                str_field(run, "status"),
            );
        }
        METHOD_ORCH_TASK_CREATE => {
            let task = &result["task"];
            let _ = writeln!(
                out,
                "Created task {} in run {} [{}]  {:?}",
                str_field(task, "id"),
                str_field(task, "runId"),
                str_field(task, "status"),
                str_field(task, "title"),
            );
        }
        METHOD_ORCH_TASK_LIST => {
            let tasks = result
                .get("tasks")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if tasks.is_empty() {
                let _ = writeln!(out, "No tasks");
                return Some(out);
            }
            for task in tasks {
                let deps = task
                    .get("deps")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "-".to_owned());
                let _ = writeln!(
                    out,
                    "{}  [{}]  deps={deps}  {:?}",
                    str_field(task, "id"),
                    str_field(task, "status"),
                    str_field(task, "title"),
                );
            }
        }
        METHOD_ORCH_TASK_UPDATE => {
            let task = &result["task"];
            let _ = writeln!(
                out,
                "Updated task {} -> [{}]",
                str_field(task, "id"),
                str_field(task, "status"),
            );
        }
        METHOD_ORCH_WORKER_START => {
            let worker = &result["worker"];
            let dispatch = &result["dispatch"];
            let task = &result["task"];
            let pane = result.get("paneId").and_then(Value::as_u64).unwrap_or(0);
            let pty = result.get("ptyId").and_then(Value::as_u64).unwrap_or(0);
            let _ = writeln!(
                out,
                "Started worker {}  dispatch={}  task={}  agent={}  space={}  pane={pane}  pty={pty}",
                str_field(worker, "id"),
                str_field(dispatch, "id"),
                str_field(task, "id"),
                str_field(worker, "agent"),
                str_field(result, "spaceId"),
            );
            if let Some(prompt_file) = result.get("promptFile").and_then(Value::as_str) {
                let _ = writeln!(out, "Prompt file: {prompt_file}");
            }
        }
        METHOD_ORCH_WORKER_LIST => {
            let workers = result
                .get("workers")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if workers.is_empty() {
                let _ = writeln!(out, "No workers");
                return Some(out);
            }
            for entry in workers {
                let worker = &entry["worker"];
                let dispatch = &entry["dispatch"];
                let liveness = &entry["liveness"];
                let pane = worker.get("paneId").and_then(Value::as_u64).unwrap_or(0);
                let _ = writeln!(
                    out,
                    "{}  dispatch={}  pane={pane}  agent={}  dsp={}  live={} ({})  task={:?}",
                    str_field(worker, "id"),
                    str_field(worker, "dispatchId"),
                    str_field(worker, "agent"),
                    str_field(dispatch, "status"),
                    str_field(liveness, "status"),
                    str_field(liveness, "reason"),
                    str_field(entry, "taskTitle"),
                );
            }
        }
        METHOD_ORCH_WORKER_SHOW => {
            let worker = &result["worker"];
            let dispatch = &result["dispatch"];
            let task = &result["task"];
            let liveness = &result["liveness"];
            let pane = worker.get("paneId").and_then(Value::as_u64).unwrap_or(0);
            let _ = writeln!(
                out,
                "Worker {}  dispatch={} [{}]  task={} [{}]  pane={pane}  live={} ({})",
                str_field(worker, "id"),
                str_field(dispatch, "id"),
                str_field(dispatch, "status"),
                str_field(task, "id"),
                str_field(task, "status"),
                str_field(liveness, "status"),
                str_field(liveness, "reason"),
            );
        }
        METHOD_ORCH_WORKER_READ => {
            let text = str_field(result, "text");
            if !text.is_empty() {
                if text.ends_with('\n') {
                    out.push_str(text);
                } else {
                    let _ = writeln!(out, "{text}");
                }
            }
        }
        METHOD_ORCH_WORKER_STOP => {
            let worker = &result["worker"];
            let dispatch = &result["dispatch"];
            let _ = writeln!(
                out,
                "Stopped worker {} (dispatch={} [{}])",
                str_field(worker, "id"),
                str_field(dispatch, "id"),
                str_field(dispatch, "status"),
            );
        }
        METHOD_ORCH_WORKER_RELEASE => {
            let worker = &result["worker"];
            if let Some(pane) = result.get("closedPaneId").and_then(Value::as_u64) {
                let _ = writeln!(
                    out,
                    "Released worker {} (closed pane {pane}, worktree retained)",
                    str_field(worker, "id"),
                );
            } else {
                let _ = writeln!(
                    out,
                    "Released worker {} (pane preserved, worktree retained)",
                    str_field(worker, "id"),
                );
            }
        }
        METHOD_ORCH_WORKER_HEARTBEAT => {
            let dispatch = &result["dispatch"];
            let phase = dispatch
                .get("heartbeatPhase")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("-");
            let _ = writeln!(
                out,
                "Heartbeat {} [{}]  phase={phase}",
                str_field(dispatch, "id"),
                str_field(dispatch, "status"),
            );
        }
        METHOD_ORCH_WORKER_RETAIN => {
            let worker = &result["worker"];
            let _ = writeln!(
                out,
                "Retained worker {} (dispatch={})",
                str_field(worker, "id"),
                str_field(worker, "dispatchId"),
            );
        }
        METHOD_ORCH_WORKER_ABANDON => {
            let worker = &result["worker"];
            let dispatch = &result["dispatch"];
            let task = &result["task"];
            let _ = writeln!(
                out,
                "Abandoned worker {} (dispatch={} [{}], task={} [{}], terminal retained)",
                str_field(worker, "id"),
                str_field(dispatch, "id"),
                str_field(dispatch, "status"),
                str_field(task, "id"),
                str_field(task, "status"),
            );
        }
        METHOD_ORCH_MESSAGE_SEND | METHOD_ORCH_MESSAGE_REPLY => {
            let msg = &result["message"];
            let _ = writeln!(
                out,
                "Sent {} {} ({} -> {})",
                str_field(msg, "msgType"),
                str_field(msg, "id"),
                str_field(msg, "senderRole"),
                str_field(msg, "recipientRole"),
            );
        }
        METHOD_ORCH_MESSAGE_CHECK => {
            let messages = result
                .get("messages")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let timed_out = result
                .get("timedOut")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if messages.is_empty() {
                if timed_out {
                    let _ = writeln!(out, "No messages (timed out)");
                } else {
                    let _ = writeln!(out, "No unread messages");
                }
                return Some(out);
            }
            let delivery_id = result
                .get("deliveryId")
                .and_then(Value::as_str)
                .unwrap_or("-");
            let _ = writeln!(out, "Delivery {delivery_id} ({} message(s)):", messages.len());
            for msg in messages {
                let from_dsp = msg
                    .get("senderDispatchId")
                    .and_then(Value::as_str)
                    .map_or_else(|| str_field(msg, "senderRole").to_owned(), |d| format!("worker:{d}"));
                let _ = writeln!(
                    out,
                    "  [{}] {} from {from_dsp}: {}",
                    str_field(msg, "msgType"),
                    str_field(msg, "id"),
                    str_field(msg, "body"),
                );
            }
        }
        METHOD_ORCH_MESSAGE_ASK => {
            let status = str_field(result, "status");
            let msg_id = str_field(result, "messageId");
            if status == "answered" {
                let reply = &result["reply"];
                let _ = writeln!(
                    out,
                    "Answered ({msg_id}) by {}: {}",
                    str_field(reply, "senderRole"),
                    str_field(reply, "body"),
                );
            } else {
                let _ = writeln!(
                    out,
                    "Pending reply for {msg_id}; resume with: tetra orch ask --resume {msg_id} --json"
                );
            }
        }
        METHOD_ORCH_WORKER_DONE => {
            let dispatch = &result["dispatch"];
            let task = &result["task"];
            let _ = writeln!(
                out,
                "Settled dispatch {} -> [{}]  task={} [{}]",
                str_field(dispatch, "id"),
                str_field(dispatch, "status"),
                str_field(task, "id"),
                str_field(task, "status"),
            );
        }
        METHOD_ORCH_GATE_CREATE => {
            let gate = &result["gate"];
            let _ = writeln!(
                out,
                "Created gate {} [{}]  stage={}  task={}  {:?}",
                str_field(gate, "id"),
                str_field(gate, "status"),
                str_field(gate, "stage"),
                str_field(gate, "taskId"),
                str_field(gate, "question"),
            );
        }
        METHOD_ORCH_GATE_LIST => {
            let gates = result
                .get("gates")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if gates.is_empty() {
                let _ = writeln!(out, "No gates");
                return Some(out);
            }
            for gate in gates {
                let _ = writeln!(
                    out,
                    "{}  [{}]  stage={}  task={}  {:?}",
                    str_field(gate, "id"),
                    str_field(gate, "status"),
                    str_field(gate, "stage"),
                    str_field(gate, "taskId"),
                    str_field(gate, "question"),
                );
            }
        }
        METHOD_ORCH_GATE_RESOLVE => {
            let gate = &result["gate"];
            let task = &result["task"];
            let _ = writeln!(
                out,
                "Resolved gate {} -> [{}]  task={} [{}]  resolution={:?}",
                str_field(gate, "id"),
                str_field(gate, "status"),
                str_field(task, "id"),
                str_field(task, "status"),
                str_field(gate, "resolution"),
            );
        }
        METHOD_ORCH_GATE_WAIT => {
            let gate = &result["gate"];
            let timed_out = result
                .get("timedOut")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let suffix = if timed_out { "  (timed out)" } else { "" };
            let _ = writeln!(
                out,
                "Gate {} [{}]  stage={}  resolution={:?}{suffix}",
                str_field(gate, "id"),
                str_field(gate, "status"),
                str_field(gate, "stage"),
                str_field(gate, "resolution"),
            );
        }
        _ => return None,
    }
    Some(out)
}

pub(crate) fn print_orch_result(method: &str, result: &Value) -> bool {
    let Some(rendered) = format_orch_result(method, result) else {
        return false;
    };
    print!("{rendered}");
    true
}
