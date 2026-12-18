use std::ffi::OsString;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use terax_control_protocol::{
    CallerContext, ControlDescriptor, ControlRequest, MAX_TIMEOUT_MS, METHOD_ORCH_MESSAGE_ASK,
    METHOD_ORCH_MESSAGE_CHECK, METHOD_ORCH_MESSAGE_REPLY, METHOD_ORCH_MESSAGE_SEND,
    METHOD_ORCH_RUN_CLOSE, METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST, METHOD_ORCH_RUN_SHOW,
    METHOD_ORCH_TASK_CREATE, METHOD_ORCH_TASK_LIST, METHOD_ORCH_TASK_UPDATE,
    METHOD_ORCH_WORKER_DONE, METHOD_ORCH_WORKER_LIST, METHOD_ORCH_WORKER_READ,
    METHOD_ORCH_WORKER_RELEASE, METHOD_ORCH_WORKER_SHOW, METHOD_ORCH_WORKER_START,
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
        "send" => parse_send(args),
        "check" => parse_check(args),
        "ask" => parse_ask(args),
        "reply" => parse_reply(args),
        "worker-done" => parse_worker_done(args),
        other => Err(CliError::new(
            "unsupported_command",
            format!(
                "unsupported orchestration subcommand '{other}'; expected: run-create, run-list, run-show, run-close, task-create, task-list, task-update, worker-start, worker-list, worker-show, worker-read, worker-stop, worker-release, send, check, ask, reply, worker-done"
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

    let ready = wait_ready_ms.unwrap_or(DEFAULT_WAIT_READY_MS);
    let base_buffer = if worktree_is_new {
        GIT_TIMEOUT_MS
    } else {
        15_000
    };
    let req_timeout = ready.saturating_add(base_buffer).min(MAX_TIMEOUT_MS);

    Ok(Action::Request {
        method: METHOD_ORCH_WORKER_START,
        params: json!({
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
        }),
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
                dispatch_id = Some(take_flag_value(&args, &mut i, "--dispatch")?);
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
        } => (*total_timeout_ms).clamp(1, MAX_CLI_WAIT_MS),
    };

    let start = Instant::now();
    let mut remaining_budget_ms = total_timeout_ms;
    let mut slice_index: u64 = 0;

    let mut current_resume = match action {
        OrchWaitAction::Ask {
            resume_message_id, ..
        } => resume_message_id.clone(),
        OrchWaitAction::Check { .. } => None,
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

pub(crate) fn print_orch_result(method: &str, result: &Value) -> bool {
    match method {
        METHOD_ORCH_RUN_CREATE => {
            let run = &result["run"];
            println!(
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
                println!("No orchestration runs");
                return true;
            }
            for run in runs {
                let pane = run
                    .get("coordinatorPaneId")
                    .and_then(Value::as_u64)
                    .map_or_else(|| "-".to_owned(), |id| id.to_string());
                println!(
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
            println!(
                "Run {} [{}]  tasks={} dispatches={} workers={}",
                str_field(run, "id"),
                str_field(run, "status"),
                tasks.len(),
                dispatches.len(),
                workers.len(),
            );
            println!("Objective: {}", str_field(run, "objective"));
            for task in tasks {
                println!(
                    "  task {}  [{}]  {:?}",
                    str_field(task, "id"),
                    str_field(task, "status"),
                    str_field(task, "title"),
                );
            }
            for worker in workers {
                let pane = worker.get("paneId").and_then(Value::as_u64).unwrap_or(0);
                println!(
                    "  worker {}  dispatch={}  pane={pane}  agent={}  state={}",
                    str_field(worker, "id"),
                    str_field(worker, "dispatchId"),
                    str_field(worker, "agent"),
                    str_field(worker, "terminalState"),
                );
            }
        }
        METHOD_ORCH_RUN_CLOSE => {
            let run = &result["run"];
            println!(
                "Closed run {} [{}]",
                str_field(run, "id"),
                str_field(run, "status"),
            );
        }
        METHOD_ORCH_TASK_CREATE => {
            let task = &result["task"];
            println!(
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
                println!("No tasks");
                return true;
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
                println!(
                    "{}  [{}]  deps={deps}  {:?}",
                    str_field(task, "id"),
                    str_field(task, "status"),
                    str_field(task, "title"),
                );
            }
        }
        METHOD_ORCH_TASK_UPDATE => {
            let task = &result["task"];
            println!(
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
            println!(
                "Started worker {}  dispatch={}  task={}  agent={}  space={}  pane={pane}  pty={pty}",
                str_field(worker, "id"),
                str_field(dispatch, "id"),
                str_field(task, "id"),
                str_field(worker, "agent"),
                str_field(result, "spaceId"),
            );
            if let Some(prompt_file) = result.get("promptFile").and_then(Value::as_str) {
                println!("Prompt file: {prompt_file}");
            }
        }
        METHOD_ORCH_WORKER_LIST => {
            let workers = result
                .get("workers")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if workers.is_empty() {
                println!("No workers");
                return true;
            }
            for entry in workers {
                let worker = &entry["worker"];
                let dispatch = &entry["dispatch"];
                let liveness = &entry["liveness"];
                let pane = worker.get("paneId").and_then(Value::as_u64).unwrap_or(0);
                println!(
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
            println!(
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
                    print!("{text}");
                } else {
                    println!("{text}");
                }
            }
        }
        METHOD_ORCH_WORKER_STOP => {
            let worker = &result["worker"];
            let dispatch = &result["dispatch"];
            println!(
                "Stopped worker {} (dispatch={} [{}])",
                str_field(worker, "id"),
                str_field(dispatch, "id"),
                str_field(dispatch, "status"),
            );
        }
        METHOD_ORCH_WORKER_RELEASE => {
            let worker = &result["worker"];
            let pane = result
                .get("closedPaneId")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            println!(
                "Released worker {} (closed pane {pane}, worktree retained)",
                str_field(worker, "id"),
            );
        }
        METHOD_ORCH_MESSAGE_SEND | METHOD_ORCH_MESSAGE_REPLY => {
            let msg = &result["message"];
            println!(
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
                    println!("No messages (timed out)");
                } else {
                    println!("No unread messages");
                }
                return true;
            }
            let delivery_id = result
                .get("deliveryId")
                .and_then(Value::as_str)
                .unwrap_or("-");
            println!("Delivery {delivery_id} ({} message(s)):", messages.len());
            for msg in messages {
                let from_dsp = msg
                    .get("senderDispatchId")
                    .and_then(Value::as_str)
                    .map_or_else(|| str_field(msg, "senderRole").to_owned(), |d| format!("worker:{d}"));
                println!(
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
                println!(
                    "Answered ({msg_id}) by {}: {}",
                    str_field(reply, "senderRole"),
                    str_field(reply, "body"),
                );
            } else {
                println!(
                    "Pending reply for {msg_id}; resume with: terux orch ask --resume {msg_id} --json"
                );
            }
        }
        METHOD_ORCH_WORKER_DONE => {
            let dispatch = &result["dispatch"];
            let task = &result["task"];
            println!(
                "Settled dispatch {} -> [{}]  task={} [{}]",
                str_field(dispatch, "id"),
                str_field(dispatch, "status"),
                str_field(task, "id"),
                str_field(task, "status"),
            );
        }
        _ => return false,
    }
    true
}
