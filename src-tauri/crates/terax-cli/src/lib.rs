use std::env;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use terax_control_protocol::{
    CallerContext, ControlDescriptor, ControlRequest, ControlResponse, MAX_RESPONSE_BYTES,
    MAX_TIMEOUT_MS, METHOD_BROWSER_CLICK, METHOD_BROWSER_CLOSE, METHOD_BROWSER_EVAL,
    METHOD_BROWSER_FILL, METHOD_BROWSER_GOTO, METHOD_BROWSER_LIST, METHOD_BROWSER_NAV,
    METHOD_BROWSER_OPEN, METHOD_BROWSER_SCREENSHOT, METHOD_BROWSER_SCROLL, METHOD_BROWSER_SELECT,
    METHOD_BROWSER_SNAPSHOT, METHOD_BROWSER_TYPE, METHOD_BROWSER_WAIT, METHOD_CAPABILITIES,
    METHOD_IDENTIFY, METHOD_OPEN, METHOD_PING, METHOD_PROJECT_LIST, METHOD_SPACE_FOCUS,
    METHOD_SPACE_LIST, METHOD_TERMINAL_CLOSE, METHOD_TERMINAL_CREATE, METHOD_TERMINAL_LIST,
    METHOD_TERMINAL_READ, METHOD_TERMINAL_SEND, METHOD_TERMINAL_SPLIT, METHOD_TERMINAL_WAIT,
    METHOD_WORKTREE_ARCHIVE, METHOD_WORKTREE_CREATE, METHOD_WORKTREE_LIST, METHOD_WORKTREE_OPEN,
    OpenParams, PROTOCOL_VERSION, SERVER_RESPONSE_ID,
};

pub mod hook;
mod orch;
mod skill;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(7);
pub(crate) const GIT_TIMEOUT_MS: u64 = 60_000;
pub(crate) const EXIT_USAGE: u8 = 2;
const EXIT_UNAVAILABLE: u8 = 3;
pub(crate) const EXIT_PROTOCOL: u8 = 4;
pub(crate) const EXIT_REQUEST: u8 = 5;
static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    Help,
    Version,
    Skill(skill::SkillCommand),
    Request {
        method: &'static str,
        params: Value,
        timeout_ms: Option<u64>,
    },
    OrchWait(orch::OrchWaitAction),
}

#[derive(Debug, PartialEq)]
struct Config {
    json: bool,
    action: Action,
}

#[derive(Debug)]
pub(crate) struct CliError {
    id: Option<String>,
    code: String,
    message: String,
    exit: u8,
}

impl CliError {
    fn new(code: impl Into<String>, message: impl Into<String>, exit: u8) -> Self {
        Self {
            id: None,
            code: code.into(),
            message: message.into(),
            exit,
        }
    }

    fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Timeouts {
    pub(crate) connect: Duration,
    pub(crate) io: Duration,
}

pub(crate) const DEFAULT_TIMEOUTS: Timeouts = Timeouts {
    connect: CONNECT_TIMEOUT,
    io: IO_TIMEOUT,
};

fn invoked_name() -> String {
    let raw = env::args_os()
        .next()
        .and_then(|s| {
            Path::new(&s)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "terux".to_string());
    let stem = raw.strip_suffix(".exe").unwrap_or(&raw);
    if stem.starts_with("terax") {
        "terax".to_string()
    } else {
        "terux".to_string()
    }
}

pub fn main_entry() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "hook") {
        return hook::main(&args[1..]);
    }
    let bin = invoked_name();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let mut display_args: Vec<OsString> = env::args_os().skip(1).collect();
            let json = extract_json_flag(&mut display_args);
            if json {
                eprintln!(
                    "{}",
                    json!({
                        "id": error.id,
                        "ok": false,
                        "error": { "code": error.code, "message": error.message }
                    })
                );
            } else {
                eprintln!("{bin}: {}", error.message);
            }
            ExitCode::from(error.exit)
        }
    }
}

fn run(args: Vec<OsString>) -> Result<(), CliError> {
    let config = parse_args(args)?;
    match config.action {
        Action::Help => {
            print_help(&invoked_name());
            Ok(())
        }
        Action::Version => {
            println!("{} {}", invoked_name(), env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Action::Skill(cmd) => {
            let result = skill::run_skill_command(&cmd).map_err(|(code, message)| {
                let exit = if code == "usage" {
                    EXIT_USAGE
                } else {
                    EXIT_UNAVAILABLE
                };
                CliError::new(code, message, exit)
            })?;
            skill::print_skill_result(&cmd, result, config.json);
            Ok(())
        }
        Action::Request {
            method,
            params,
            timeout_ms,
        } => {
            let (endpoint, caller) = load_endpoint()?;
            let req_id = request_id();
            let request = ControlRequest {
                protocol: PROTOCOL_VERSION,
                id: req_id.clone(),
                token: endpoint.token,
                method: method.to_string(),
                params,
                caller: CallerContext { pane_id: caller },
                timeout_ms,
            };
            let timeouts = Timeouts {
                connect: DEFAULT_TIMEOUTS.connect,
                io: timeout_ms
                    .map_or(DEFAULT_TIMEOUTS.io, |ms| Duration::from_millis(ms.saturating_add(5_000))),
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
            print_result(&response.id, method, result, config.json);
            Ok(())
        }
        Action::OrchWait(wait_action) => {
            let (endpoint, caller) = load_endpoint()?;
            let (id, method, result) = orch::run_orch_wait(
                &wait_action,
                &endpoint,
                caller,
                orch::MAX_SERVER_SLICE_MS,
            )?;
            print_result(&id, method, result, config.json);
            Ok(())
        }
    }
}

fn parse_args(mut args: Vec<OsString>) -> Result<Config, CliError> {
    let json = extract_json_flag(&mut args);
    if args.is_empty() {
        return Ok(Config {
            json,
            action: Action::Help,
        });
    }

    let command = args.remove(0);
    let command_text = command.to_str();
    let action = match command_text {
        Some("help" | "--help" | "-h") => no_extra_args(args, Action::Help)?,
        Some("--version" | "-V" | "version") => no_extra_args(args, Action::Version)?,
        Some("ping") => request_without_params(args, METHOD_PING)?,
        Some("capabilities") => request_without_params(args, METHOD_CAPABILITIES)?,
        Some("identify") => request_without_params(args, METHOD_IDENTIFY)?,
        Some("open") => parse_open(args)?,
        Some("project") => parse_project(args)?,
        Some("worktree") => parse_worktree(args)?,
        Some("space") => parse_space(args)?,
        Some("terminal") => parse_terminal(args)?,
        Some("browser") => parse_browser(args)?,
        Some("skill") => parse_skill(args)?,
        Some("orchestration" | "orch") => orch::parse_orch(args)?,
        Some("--") => {
            args.insert(0, command);
            parse_open(args)?
        }
        Some(value) if value.starts_with('-') => {
            return Err(usage_error(format!("unknown option '{value}'")));
        }
        _ => {
            args.insert(0, command);
            parse_open(args)?
        }
    };
    Ok(Config { json, action })
}

fn extract_json_flag(args: &mut Vec<OsString>) -> bool {
    let mut json = false;
    let mut after_separator = false;
    args.retain(|arg| {
        if after_separator {
            return true;
        }
        if arg == "--" {
            after_separator = true;
            return true;
        }
        if arg == "--json" {
            json = true;
            return false;
        }
        true
    });
    json
}

fn no_extra_args(args: Vec<OsString>, action: Action) -> Result<Action, CliError> {
    if args.is_empty() {
        Ok(action)
    } else {
        Err(usage_error("unexpected arguments"))
    }
}

fn request_without_params(args: Vec<OsString>, method: &'static str) -> Result<Action, CliError> {
    no_extra_args(
        args,
        Action::Request {
            method,
            params: json!({}),
            timeout_ms: None,
        },
    )
}

pub(crate) fn take_flag_value(args: &[OsString], index: &mut usize, flag: &str) -> Result<String, CliError> {
    *index += 1;
    let raw = args
        .get(*index)
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| usage_error(format!("{flag} requires a value")))?;
    Ok(raw.to_owned())
}

pub(crate) fn take_subcommand(args: &mut Vec<OsString>, group: &str) -> Result<String, CliError> {
    if args.is_empty() || matches!(args[0].to_str(), Some("help" | "--help" | "-h")) {
        return Ok("--help".to_owned());
    }
    let sub = args.remove(0);
    let text = sub
        .to_str()
        .ok_or_else(|| usage_error(format!("{group} subcommand must be UTF-8")))?;
    Ok(text.to_owned())
}

fn parse_project(mut args: Vec<OsString>) -> Result<Action, CliError> {
    match take_subcommand(&mut args, "project")?.as_str() {
        "--help" => Ok(Action::Help),
        "list" => request_without_params(args, METHOD_PROJECT_LIST),
        other => Err(CliError::new(
            "unsupported_command",
            format!("unsupported project subcommand '{other}'; expected: list"),
            EXIT_USAGE,
        )),
    }
}

fn parse_worktree(mut args: Vec<OsString>) -> Result<Action, CliError> {
    match take_subcommand(&mut args, "worktree")?.as_str() {
        "--help" => Ok(Action::Help),
        "list" => parse_worktree_list(args),
        "create" => parse_worktree_create(args),
        "open" => parse_worktree_open(args),
        "archive" => parse_worktree_archive(args),
        other => Err(CliError::new(
            "unsupported_command",
            format!("unsupported worktree subcommand '{other}'; expected: list, create, open, archive"),
            EXIT_USAGE,
        )),
    }
}

fn parse_worktree_list(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut project: Option<String> = None;
    let mut include_archived = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--project" | "-p") => project = Some(take_flag_value(&args, &mut i, "--project")?),
            Some("--all") => include_archived = true,
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => return Err(usage_error(format!("unknown worktree list option '{other}'"))),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_WORKTREE_LIST,
        params: json!({
            "project": project,
            "includeArchived": include_archived,
        }),
        timeout_ms: None,
    })
}

fn parse_worktree_create(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut project: Option<String> = None;
    let mut name: Option<String> = None;
    let mut base: Option<String> = None;
    let mut open = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--project" | "-p") => project = Some(take_flag_value(&args, &mut i, "--project")?),
            Some("--name" | "-n") => name = Some(take_flag_value(&args, &mut i, "--name")?),
            Some("--base" | "-b") => base = Some(take_flag_value(&args, &mut i, "--base")?),
            Some("--open") => open = true,
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!("unknown worktree create option '{other}'")));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let project = project.ok_or_else(|| usage_error("worktree create requires --project <id|name|path>"))?;
    let name = name.ok_or_else(|| usage_error("worktree create requires --name <slug>"))?;
    Ok(Action::Request {
        method: METHOD_WORKTREE_CREATE,
        params: json!({
            "project": project,
            "name": name,
            "base": base,
            "open": open,
        }),
        timeout_ms: Some(GIT_TIMEOUT_MS),
    })
}

fn parse_worktree_open(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut target: Option<String> = None;
    let mut project: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--project" | "-p") => project = Some(take_flag_value(&args, &mut i, "--project")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(value) if value.starts_with('-') => {
                return Err(usage_error(format!("unknown worktree open option '{value}'")));
            }
            Some(value) if target.is_none() => target = Some(value.to_owned()),
            Some(_) => return Err(usage_error("worktree open accepts one target argument")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let target = target.ok_or_else(|| usage_error("worktree open requires <path|name|id>"))?;
    Ok(Action::Request {
        method: METHOD_WORKTREE_OPEN,
        params: json!({
            "target": target,
            "project": project,
        }),
        timeout_ms: None,
    })
}

fn parse_worktree_archive(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut target: Option<String> = None;
    let mut project: Option<String> = None;
    let mut force = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--project" | "-p") => project = Some(take_flag_value(&args, &mut i, "--project")?),
            Some("--force" | "-f") => force = true,
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(value) if value.starts_with('-') => {
                return Err(usage_error(format!("unknown worktree archive option '{value}'")));
            }
            Some(value) if target.is_none() => target = Some(value.to_owned()),
            Some(_) => return Err(usage_error("worktree archive accepts one target argument")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let target = target.ok_or_else(|| usage_error("worktree archive requires <path|name|id>"))?;
    Ok(Action::Request {
        method: METHOD_WORKTREE_ARCHIVE,
        params: json!({
            "target": target,
            "project": project,
            "force": force,
        }),
        timeout_ms: Some(GIT_TIMEOUT_MS),
    })
}

fn parse_space(mut args: Vec<OsString>) -> Result<Action, CliError> {
    match take_subcommand(&mut args, "space")?.as_str() {
        "--help" => Ok(Action::Help),
        "list" => request_without_params(args, METHOD_SPACE_LIST),
        "focus" => {
            if args.is_empty() {
                return Err(usage_error("space focus requires <space_id>"));
            }
            if args.len() > 1 {
                return Err(usage_error("space focus accepts exactly one <space_id>"));
            }
            let space_id = args[0]
                .to_str()
                .ok_or_else(|| usage_error("space_id must be valid UTF-8"))?;
            if space_id == "--help" || space_id == "-h" {
                return Ok(Action::Help);
            }
            if space_id.starts_with('-') {
                return Err(usage_error(format!("unknown space focus option '{space_id}'")));
            }
            Ok(Action::Request {
                method: METHOD_SPACE_FOCUS,
                params: json!({ "spaceId": space_id }),
                timeout_ms: None,
            })
        }
        other => Err(CliError::new(
            "unsupported_command",
            format!("unsupported space subcommand '{other}'; expected: list, focus"),
            EXIT_USAGE,
        )),
    }
}

fn parse_pane_id(raw: &str) -> Result<u32, CliError> {
    raw.parse::<u32>()
        .ok()
        .ok_or_else(|| usage_error(format!("invalid pane id '{raw}'; expected an unsigned integer")))
}

fn parse_u64_flag(args: &[OsString], index: &mut usize, flag: &str) -> Result<u64, CliError> {
    let raw = take_flag_value(args, index, flag)?;
    raw.parse::<u64>()
        .ok()
        .ok_or_else(|| usage_error(format!("{flag} requires a non-negative integer")))
}

fn parse_terminal(mut args: Vec<OsString>) -> Result<Action, CliError> {
    match take_subcommand(&mut args, "terminal")?.as_str() {
        "--help" => Ok(Action::Help),
        "list" => parse_terminal_list(args),
        "create" => parse_terminal_create(args),
        "split" => parse_terminal_split(args),
        "read" => parse_terminal_read(args),
        "send" => parse_terminal_send(args),
        "wait" => parse_terminal_wait(args),
        "close" => parse_terminal_close(args),
        other => Err(CliError::new(
            "unsupported_command",
            format!(
                "unsupported terminal subcommand '{other}'; expected: list, create, split, read, send, wait, close"
            ),
            EXIT_USAGE,
        )),
    }
}

fn parse_terminal_list(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut space_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--space") => space_id = Some(take_flag_value(&args, &mut i, "--space")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!(
                    "unknown terminal list option '{other}'"
                )));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_TERMINAL_LIST,
        params: json!({ "spaceId": space_id }),
        timeout_ms: None,
    })
}

fn parse_terminal_create(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut space_id: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut title: Option<String> = None;
    let mut command: Option<String> = None;
    let mut focus = true;
    let mut wait_ready_ms: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--space") => space_id = Some(take_flag_value(&args, &mut i, "--space")?),
            Some("--cwd") => cwd = Some(take_flag_value(&args, &mut i, "--cwd")?),
            Some("--title") => title = Some(take_flag_value(&args, &mut i, "--title")?),
            Some("--command" | "-c") => command = Some(take_flag_value(&args, &mut i, "--command")?),
            Some("--no-focus") => focus = false,
            Some("--wait-ready-ms") => {
                wait_ready_ms = Some(parse_u64_flag(&args, &mut i, "--wait-ready-ms")?)
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!(
                    "unknown terminal create option '{other}'"
                )));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let timeout_ms = if command.is_some() || wait_ready_ms.is_some() {
        let base_wait = wait_ready_ms.unwrap_or(5_000).min(30_000);
        Some((base_wait.saturating_add(10_000)).min(MAX_TIMEOUT_MS))
    } else {
        None
    };
    Ok(Action::Request {
        method: METHOD_TERMINAL_CREATE,
        params: json!({
            "spaceId": space_id,
            "cwd": cwd,
            "title": title,
            "command": command,
            "focus": focus,
            "waitReadyMs": wait_ready_ms,
        }),
        timeout_ms,
    })
}

fn parse_terminal_split(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut pane_id: Option<u32> = None;
    let mut direction: Option<String> = None;
    let mut wait_ready_ms: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--direction" | "-d") => {
                direction = Some(take_flag_value(&args, &mut i, "--direction")?);
            }
            Some("--wait-ready-ms") => {
                wait_ready_ms = Some(parse_u64_flag(&args, &mut i, "--wait-ready-ms")?)
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) if other.starts_with('-') => {
                return Err(usage_error(format!(
                    "unknown terminal split option '{other}'"
                )));
            }
            Some(other) if pane_id.is_none() => pane_id = Some(parse_pane_id(other)?),
            Some(_) => return Err(usage_error("terminal split accepts at most one <pane_id>")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let timeout_ms = wait_ready_ms.map(|ms| (ms.min(30_000).saturating_add(5_000)).min(MAX_TIMEOUT_MS));
    Ok(Action::Request {
        method: METHOD_TERMINAL_SPLIT,
        params: json!({
            "paneId": pane_id,
            "direction": direction,
            "waitReadyMs": wait_ready_ms,
        }),
        timeout_ms,
    })
}

fn parse_terminal_read(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut pane_id: Option<u32> = None;
    let mut lines: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--lines" | "-n") => {
                let raw = take_flag_value(&args, &mut i, "--lines")?;
                let parsed = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| usage_error("--lines requires a positive integer"))?;
                lines = Some(parsed);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) if other.starts_with('-') => {
                return Err(usage_error(format!(
                    "unknown terminal read option '{other}'"
                )));
            }
            Some(other) if pane_id.is_none() => pane_id = Some(parse_pane_id(other)?),
            Some(_) => return Err(usage_error("terminal read accepts exactly one <pane_id>")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let pane_id = pane_id.ok_or_else(|| usage_error("terminal read requires <pane_id>"))?;
    Ok(Action::Request {
        method: METHOD_TERMINAL_READ,
        params: json!({
            "paneId": pane_id,
            "lines": lines,
        }),
        timeout_ms: None,
    })
}

fn parse_terminal_send(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut pane_id: Option<u32> = None;
    let mut positional_text: Option<String> = None;
    let mut flag_text: Option<String> = None;
    let mut keys: Option<String> = None;
    let mut enter = false;
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--") if options => options = false,
            Some("--help" | "-h") if options => return Ok(Action::Help),
            Some("--text") if options => {
                flag_text = Some(take_flag_value(&args, &mut i, "--text")?);
            }
            Some("--keys") if options => keys = Some(take_flag_value(&args, &mut i, "--keys")?),
            Some("--enter") if options => enter = true,
            Some(other) if options && other.starts_with('-') => {
                return Err(usage_error(format!(
                    "unknown terminal send option '{other}'"
                )));
            }
            Some(other) if pane_id.is_none() => pane_id = Some(parse_pane_id(other)?),
            Some(other) if positional_text.is_none() => positional_text = Some(other.to_owned()),
            Some(_) => return Err(usage_error("terminal send accepts at most one text argument")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let pane_id = pane_id.ok_or_else(|| usage_error("terminal send requires <pane_id>"))?;
    if positional_text.is_some() && flag_text.is_some() {
        return Err(usage_error("pass text either positionally or via --text, not both"));
    }
    let text = flag_text.or(positional_text);
    if text.is_some() && keys.is_some() {
        return Err(usage_error("pass either text or --keys, not both"));
    }
    if text.is_none() && keys.is_none() && !enter {
        return Err(usage_error(
            "terminal send requires <text>, --text <text>, --keys <key>, or --enter",
        ));
    }
    Ok(Action::Request {
        method: METHOD_TERMINAL_SEND,
        params: json!({
            "paneId": pane_id,
            "text": text,
            "keys": keys,
            "enter": enter,
        }),
        timeout_ms: None,
    })
}

fn parse_terminal_wait(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut pane_id: Option<u32> = None;
    let mut condition: Option<String> = None;
    let mut pattern: Option<String> = None;
    let mut idle_ms: Option<u64> = None;
    let mut timeout_ms: Option<u64> = None;
    let mut lines: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--for") => condition = Some(take_flag_value(&args, &mut i, "--for")?),
            Some("--pattern" | "-p") => {
                pattern = Some(take_flag_value(&args, &mut i, "--pattern")?);
            }
            Some("--idle-ms") => idle_ms = Some(parse_u64_flag(&args, &mut i, "--idle-ms")?),
            Some("--timeout-ms") => {
                timeout_ms = Some(parse_u64_flag(&args, &mut i, "--timeout-ms")?)
            }
            Some("--lines" | "-n") => {
                let raw = take_flag_value(&args, &mut i, "--lines")?;
                let parsed = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| usage_error("--lines requires a positive integer"))?;
                lines = Some(parsed);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) if other.starts_with('-') => {
                return Err(usage_error(format!(
                    "unknown terminal wait option '{other}'"
                )));
            }
            Some(other) if pane_id.is_none() => pane_id = Some(parse_pane_id(other)?),
            Some(_) => return Err(usage_error("terminal wait accepts exactly one <pane_id>")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let pane_id = pane_id.ok_or_else(|| usage_error("terminal wait requires <pane_id>"))?;
    let condition = condition
        .ok_or_else(|| usage_error("terminal wait requires --for <pattern|idle|tui-idle|exit>"))?;
    if !matches!(
        condition.as_str(),
        "pattern" | "idle" | "tui-idle" | "exit"
    ) {
        return Err(usage_error(format!(
            "invalid --for condition '{condition}'; expected: pattern, idle, tui-idle, exit"
        )));
    }
    if condition == "pattern" && pattern.is_none() {
        return Err(usage_error(
            "terminal wait --for pattern requires --pattern <regex>",
        ));
    }
    if condition != "pattern" && pattern.is_some() {
        return Err(usage_error("--pattern is only valid with --for pattern"));
    }
    let effective_wait = timeout_ms.unwrap_or(30_000);
    let request_timeout_ms = (effective_wait.saturating_add(5_000)).min(MAX_TIMEOUT_MS);
    Ok(Action::Request {
        method: METHOD_TERMINAL_WAIT,
        params: json!({
            "paneId": pane_id,
            "for": condition,
            "pattern": pattern,
            "idleMs": idle_ms,
            "timeoutMs": timeout_ms,
            "lines": lines,
        }),
        timeout_ms: Some(request_timeout_ms),
    })
}

fn parse_terminal_close(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut pane_id: Option<u32> = None;
    let mut force = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--force") => force = true,
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) if other.starts_with('-') => {
                return Err(usage_error(format!(
                    "unknown terminal close option '{other}'"
                )));
            }
            Some(other) if pane_id.is_none() => pane_id = Some(parse_pane_id(other)?),
            Some(_) => return Err(usage_error("terminal close accepts exactly one <pane_id>")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let pane_id = pane_id.ok_or_else(|| usage_error("terminal close requires <pane_id>"))?;
    Ok(Action::Request {
        method: METHOD_TERMINAL_CLOSE,
        params: json!({
            "paneId": pane_id,
            "force": force,
        }),
        timeout_ms: None,
    })
}

fn parse_u32_flag(args: &[OsString], index: &mut usize, flag: &str) -> Result<u32, CliError> {
    let raw = take_flag_value(args, index, flag)?;
    raw.parse::<u32>()
        .ok()
        .ok_or_else(|| usage_error(format!("{flag} requires an unsigned integer")))
}

fn parse_positive_usize_flag(
    args: &[OsString],
    index: &mut usize,
    flag: &str,
) -> Result<usize, CliError> {
    let raw = take_flag_value(args, index, flag)?;
    raw.parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| usage_error(format!("{flag} requires a positive integer")))
}

fn parse_f64_flag(args: &[OsString], index: &mut usize, flag: &str) -> Result<f64, CliError> {
    let raw = take_flag_value(args, index, flag)?;
    raw.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| usage_error(format!("{flag} requires a finite number")))
}

fn parse_browser(mut args: Vec<OsString>) -> Result<Action, CliError> {
    match take_subcommand(&mut args, "browser")?.as_str() {
        "--help" => Ok(Action::Help),
        "list" => parse_browser_list(args),
        "open" => parse_browser_open(args),
        "goto" => parse_browser_goto(args),
        "back" => parse_browser_tab_subtab_only(
            args,
            METHOD_BROWSER_NAV,
            Some("back"),
            Some(15_000),
            "browser back",
        ),
        "forward" => parse_browser_tab_subtab_only(
            args,
            METHOD_BROWSER_NAV,
            Some("forward"),
            Some(15_000),
            "browser forward",
        ),
        "reload" => parse_browser_tab_subtab_only(
            args,
            METHOD_BROWSER_NAV,
            Some("reload"),
            Some(15_000),
            "browser reload",
        ),
        "stop" => parse_browser_tab_subtab_only(
            args,
            METHOD_BROWSER_NAV,
            Some("stop"),
            Some(15_000),
            "browser stop",
        ),
        "snapshot" => parse_browser_snapshot(args),
        "click" => parse_browser_target_only(args, METHOD_BROWSER_CLICK, "browser click"),
        "fill" => parse_browser_target_value(args, METHOD_BROWSER_FILL, "browser fill", "value", false),
        "type" => parse_browser_target_value(args, METHOD_BROWSER_TYPE, "browser type", "text", true),
        "select" => {
            parse_browser_target_value(args, METHOD_BROWSER_SELECT, "browser select", "value", false)
        }
        "scroll" => parse_browser_scroll(args),
        "eval" => parse_browser_eval(args),
        "wait" => parse_browser_wait(args),
        "screenshot" => parse_browser_screenshot(args),
        "close" => parse_browser_tab_subtab_only(args, METHOD_BROWSER_CLOSE, None, None, "browser close"),
        other => Err(CliError::new(
            "unsupported_command",
            format!(
                "unsupported browser subcommand '{other}'; expected: list, open, goto, back, forward, reload, stop, snapshot, click, fill, type, select, scroll, eval, wait, screenshot, close"
            ),
            EXIT_USAGE,
        )),
    }
}

fn parse_browser_tab_subtab_only(
    args: Vec<OsString>,
    method: &'static str,
    nav_action: Option<&'static str>,
    timeout_ms: Option<u64>,
    cmd: &str,
) -> Result<Action, CliError> {
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--tab") => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") => sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => return Err(usage_error(format!("unknown {cmd} option '{other}'"))),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let mut params = json!({
        "tabId": tab_id,
        "subTabId": sub_tab_id,
    });
    if let Some(action) = nav_action {
        params["action"] = Value::String(action.to_owned());
    }
    Ok(Action::Request {
        method,
        params,
        timeout_ms,
    })
}

fn parse_browser_list(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut space_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--space") => space_id = Some(take_flag_value(&args, &mut i, "--space")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => return Err(usage_error(format!("unknown browser list option '{other}'"))),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_BROWSER_LIST,
        params: json!({ "spaceId": space_id }),
        timeout_ms: None,
    })
}

fn parse_browser_open(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut url: Option<String> = None;
    let mut space_id: Option<String> = None;
    let mut focus = true;
    let mut wait_ready_ms: Option<u64> = None;
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--") if options => options = false,
            Some("--help" | "-h") if options => return Ok(Action::Help),
            Some("--space") if options => {
                space_id = Some(take_flag_value(&args, &mut i, "--space")?);
            }
            Some("--no-focus") if options => focus = false,
            Some("--wait-ready-ms") if options => {
                wait_ready_ms = Some(parse_u64_flag(&args, &mut i, "--wait-ready-ms")?);
            }
            Some(other) if options && other.starts_with('-') => {
                return Err(usage_error(format!("unknown browser open option '{other}'")));
            }
            Some(other) if url.is_none() => url = Some(other.to_owned()),
            Some(_) => return Err(usage_error("browser open accepts exactly one <url|path>")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let url = url.ok_or_else(|| usage_error("browser open requires <url|path>"))?;
    let timeout_ms = match (wait_ready_ms, focus) {
        (Some(ms), _) => Some((ms.min(30_000).saturating_add(5_000)).min(MAX_TIMEOUT_MS)),
        (None, true) => Some(10_000),
        (None, false) => None,
    };
    Ok(Action::Request {
        method: METHOD_BROWSER_OPEN,
        params: json!({
            "url": url,
            "spaceId": space_id,
            "focus": focus,
            "waitReadyMs": wait_ready_ms,
        }),
        timeout_ms,
    })
}

fn parse_browser_goto(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut url: Option<String> = None;
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--") if options => options = false,
            Some("--help" | "-h") if options => return Ok(Action::Help),
            Some("--tab") if options => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") if options => {
                sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?);
            }
            Some(other) if options && other.starts_with('-') => {
                return Err(usage_error(format!("unknown browser goto option '{other}'")));
            }
            Some(other) if url.is_none() => url = Some(other.to_owned()),
            Some(_) => return Err(usage_error("browser goto accepts exactly one <url|path>")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let url = url.ok_or_else(|| usage_error("browser goto requires <url|path>"))?;
    Ok(Action::Request {
        method: METHOD_BROWSER_GOTO,
        params: json!({
            "url": url,
            "tabId": tab_id,
            "subTabId": sub_tab_id,
        }),
        timeout_ms: Some(15_000),
    })
}

fn parse_browser_snapshot(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut max_elements: Option<usize> = None;
    let mut max_text_bytes: Option<usize> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--tab") => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") => sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?),
            Some("--max-elements") => {
                max_elements = Some(parse_positive_usize_flag(&args, &mut i, "--max-elements")?);
            }
            Some("--max-text-bytes") => {
                max_text_bytes =
                    Some(parse_positive_usize_flag(&args, &mut i, "--max-text-bytes")?);
            }
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!(
                    "unknown browser snapshot option '{other}'"
                )));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_BROWSER_SNAPSHOT,
        params: json!({
            "tabId": tab_id,
            "subTabId": sub_tab_id,
            "maxElements": max_elements,
            "maxTextBytes": max_text_bytes,
        }),
        timeout_ms: Some(15_000),
    })
}

fn parse_browser_target_only(
    args: Vec<OsString>,
    method: &'static str,
    cmd: &str,
) -> Result<Action, CliError> {
    let mut target: Option<String> = None;
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--") if options => options = false,
            Some("--help" | "-h") if options => return Ok(Action::Help),
            Some("--tab") if options => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") if options => {
                sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?);
            }
            Some(other) if options && other.starts_with('-') => {
                return Err(usage_error(format!("unknown {cmd} option '{other}'")));
            }
            Some(other) if target.is_none() => target = Some(other.to_owned()),
            Some(_) => return Err(usage_error(format!("{cmd} accepts exactly one <ref|selector>"))),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let target = target.ok_or_else(|| usage_error(format!("{cmd} requires <ref|selector>")))?;
    Ok(Action::Request {
        method,
        params: json!({
            "target": target,
            "tabId": tab_id,
            "subTabId": sub_tab_id,
        }),
        timeout_ms: Some(15_000),
    })
}

fn parse_browser_target_value(
    args: Vec<OsString>,
    method: &'static str,
    cmd: &str,
    value_key: &'static str,
    allow_enter: bool,
) -> Result<Action, CliError> {
    let mut target: Option<String> = None;
    let mut value: Option<String> = None;
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut enter = false;
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--") if options => options = false,
            Some("--help" | "-h") if options => return Ok(Action::Help),
            Some("--tab") if options => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") if options => {
                sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?);
            }
            Some("--enter") if options && allow_enter => enter = true,
            Some(other) if options && other.starts_with('-') => {
                return Err(usage_error(format!("unknown {cmd} option '{other}'")));
            }
            Some(other) if target.is_none() => target = Some(other.to_owned()),
            Some(other) if value.is_none() => value = Some(other.to_owned()),
            Some(_) => {
                return Err(usage_error(format!(
                    "{cmd} accepts <ref|selector> and <{value_key}>"
                )));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let target = target.ok_or_else(|| usage_error(format!("{cmd} requires <ref|selector>")))?;
    let value = value.ok_or_else(|| usage_error(format!("{cmd} requires <{value_key}>")))?;
    let mut params = json!({
        "target": target,
        value_key: value,
        "tabId": tab_id,
        "subTabId": sub_tab_id,
    });
    if allow_enter {
        params["enter"] = Value::Bool(enter);
    }
    Ok(Action::Request {
        method,
        params,
        timeout_ms: Some(15_000),
    })
}

fn parse_browser_scroll(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut to: Option<String> = None;
    let mut x: Option<f64> = None;
    let mut y: Option<f64> = None;
    let mut delta_x: Option<f64> = None;
    let mut delta_y: Option<f64> = None;
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--to") => to = Some(take_flag_value(&args, &mut i, "--to")?),
            Some("--x") => x = Some(parse_f64_flag(&args, &mut i, "--x")?),
            Some("--y") => y = Some(parse_f64_flag(&args, &mut i, "--y")?),
            Some("--delta-x") => delta_x = Some(parse_f64_flag(&args, &mut i, "--delta-x")?),
            Some("--delta-y") => delta_y = Some(parse_f64_flag(&args, &mut i, "--delta-y")?),
            Some("--tab") => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") => sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!(
                    "unknown browser scroll option '{other}'"
                )));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let has_abs = x.is_some() || y.is_some();
    let has_delta = delta_x.is_some() || delta_y.is_some();
    let mode_count = usize::from(to.is_some()) + usize::from(has_abs) + usize::from(has_delta);
    if mode_count == 0 {
        return Err(usage_error(
            "browser scroll requires --to, --x/--y, or --delta-x/--delta-y",
        ));
    }
    if mode_count > 1 {
        return Err(usage_error(
            "browser scroll accepts only one of --to, --x/--y, or --delta-x/--delta-y",
        ));
    }
    Ok(Action::Request {
        method: METHOD_BROWSER_SCROLL,
        params: json!({
            "tabId": tab_id,
            "subTabId": sub_tab_id,
            "to": to,
            "x": x,
            "y": y,
            "deltaX": delta_x,
            "deltaY": delta_y,
        }),
        timeout_ms: Some(15_000),
    })
}

fn parse_browser_eval(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut script: Option<String> = None;
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut timeout_ms: Option<u64> = None;
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--") if options => options = false,
            Some("--help" | "-h") if options => return Ok(Action::Help),
            Some("--tab") if options => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") if options => {
                sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?);
            }
            Some("--timeout-ms") if options => {
                timeout_ms = Some(parse_u64_flag(&args, &mut i, "--timeout-ms")?);
            }
            Some(other) if options && other.starts_with('-') => {
                return Err(usage_error(format!("unknown browser eval option '{other}'")));
            }
            Some(other) if script.is_none() => script = Some(other.to_owned()),
            Some(_) => return Err(usage_error("browser eval accepts exactly one <js>")),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let script = script.ok_or_else(|| usage_error("browser eval requires <js>"))?;
    let effective_wait = timeout_ms.unwrap_or(10_000);
    let request_timeout_ms = (effective_wait.saturating_add(5_000)).min(MAX_TIMEOUT_MS);
    Ok(Action::Request {
        method: METHOD_BROWSER_EVAL,
        params: json!({
            "script": script,
            "tabId": tab_id,
            "subTabId": sub_tab_id,
            "timeoutMs": timeout_ms,
        }),
        timeout_ms: Some(request_timeout_ms),
    })
}

fn parse_browser_wait(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut condition: Option<String> = None;
    let mut selector: Option<String> = None;
    let mut text: Option<String> = None;
    let mut url: Option<String> = None;
    let mut timeout_ms: Option<u64> = None;
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--for") => condition = Some(take_flag_value(&args, &mut i, "--for")?),
            Some("--selector") => selector = Some(take_flag_value(&args, &mut i, "--selector")?),
            Some("--text") => text = Some(take_flag_value(&args, &mut i, "--text")?),
            Some("--url") => url = Some(take_flag_value(&args, &mut i, "--url")?),
            Some("--timeout-ms") => {
                timeout_ms = Some(parse_u64_flag(&args, &mut i, "--timeout-ms")?);
            }
            Some("--tab") => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") => sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!("unknown browser wait option '{other}'")));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let condition =
        condition.ok_or_else(|| usage_error("browser wait requires --for <load|selector|text|url>"))?;
    match condition.as_str() {
        "load" => {
            if selector.is_some() || text.is_some() || url.is_some() {
                return Err(usage_error(
                    "--selector, --text, and --url are not valid with --for load",
                ));
            }
        }
        "selector" => {
            if selector.is_none() {
                return Err(usage_error(
                    "browser wait --for selector requires --selector <css>",
                ));
            }
            if text.is_some() || url.is_some() {
                return Err(usage_error("--text and --url are not valid with --for selector"));
            }
        }
        "text" => {
            if text.is_none() {
                return Err(usage_error(
                    "browser wait --for text requires --text <substr>",
                ));
            }
            if selector.is_some() || url.is_some() {
                return Err(usage_error("--selector and --url are not valid with --for text"));
            }
        }
        "url" => {
            if url.is_none() {
                return Err(usage_error(
                    "browser wait --for url requires --url <substr>",
                ));
            }
            if selector.is_some() || text.is_some() {
                return Err(usage_error("--selector and --text are not valid with --for url"));
            }
        }
        other => {
            return Err(usage_error(format!(
                "invalid --for condition '{other}'; expected: load, selector, text, url"
            )));
        }
    }
    let effective_wait = timeout_ms.unwrap_or(30_000);
    let request_timeout_ms = (effective_wait.saturating_add(5_000)).min(MAX_TIMEOUT_MS);
    Ok(Action::Request {
        method: METHOD_BROWSER_WAIT,
        params: json!({
            "tabId": tab_id,
            "subTabId": sub_tab_id,
            "for": condition,
            "selector": selector,
            "text": text,
            "url": url,
            "timeoutMs": timeout_ms,
        }),
        timeout_ms: Some(request_timeout_ms),
    })
}

fn parse_browser_screenshot(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut out: Option<String> = None;
    let mut format: Option<String> = None;
    let mut max_width: Option<f64> = None;
    let mut base64 = false;
    let mut tab_id: Option<u32> = None;
    let mut sub_tab_id: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--out" | "-o") => out = Some(take_flag_value(&args, &mut i, "--out")?),
            Some("--format" | "-f") => {
                let raw = take_flag_value(&args, &mut i, "--format")?;
                let lower = raw.to_ascii_lowercase();
                if !matches!(lower.as_str(), "png" | "jpeg" | "jpg") {
                    return Err(usage_error(format!(
                        "invalid screenshot format '{raw}'; expected png or jpeg"
                    )));
                }
                format = Some(lower);
            }
            Some("--max-width") => {
                let w = parse_f64_flag(&args, &mut i, "--max-width")?;
                if w < 1.0 || w > 8_192.0 {
                    return Err(usage_error("--max-width must be between 1 and 8192"));
                }
                max_width = Some(w);
            }
            Some("--base64") => base64 = true,
            Some("--tab") => tab_id = Some(parse_u32_flag(&args, &mut i, "--tab")?),
            Some("--subtab") => sub_tab_id = Some(parse_u32_flag(&args, &mut i, "--subtab")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!(
                    "unknown browser screenshot option '{other}'"
                )));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    Ok(Action::Request {
        method: METHOD_BROWSER_SCREENSHOT,
        params: json!({
            "tabId": tab_id,
            "subTabId": sub_tab_id,
            "out": out,
            "format": format,
            "maxWidth": max_width,
            "base64": base64,
        }),
        timeout_ms: Some(15_000),
    })
}

fn parse_skill(mut args: Vec<OsString>) -> Result<Action, CliError> {
    match take_subcommand(&mut args, "skill")?.as_str() {
        "--help" => Ok(Action::Help),
        "show" | "get" => no_extra_args(args, Action::Skill(skill::SkillCommand::Show)),
        "status" => parse_skill_status(args),
        "install" => parse_skill_mutation(args, true),
        "uninstall" => parse_skill_mutation(args, false),
        other => Err(CliError::new(
            "unsupported_command",
            format!("unsupported skill subcommand '{other}'; expected: show, get, status, install, uninstall"),
            EXIT_USAGE,
        )),
    }
}

fn parse_skill_status(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut agents = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--agent" | "-a") => agents.push(take_flag_value(&args, &mut i, "--agent")?),
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => {
                return Err(usage_error(format!("unknown skill status option '{other}'")));
            }
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let agents = skill::validate_agent_names(&agents).map_err(usage_error)?;
    Ok(Action::Skill(skill::SkillCommand::Status { agents }))
}

fn parse_skill_mutation(args: Vec<OsString>, is_install: bool) -> Result<Action, CliError> {
    let cmd_name = if is_install {
        "skill install"
    } else {
        "skill uninstall"
    };
    let mut agents = Vec::new();
    let mut all = false;
    let mut dir: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut force = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--agent" | "-a") => agents.push(take_flag_value(&args, &mut i, "--agent")?),
            Some("--all") => all = true,
            Some("--dir") => {
                let raw = take_flag_value(&args, &mut i, "--dir")?;
                dir = Some(PathBuf::from(raw));
            }
            Some("--dry-run") => dry_run = true,
            Some("--force") => force = true,
            Some("--help" | "-h") => return Ok(Action::Help),
            Some(other) => return Err(usage_error(format!("unknown {cmd_name} option '{other}'"))),
            None => return Err(usage_error("argument must be valid UTF-8")),
        }
        i += 1;
    }
    let agents = skill::validate_agent_names(&agents).map_err(usage_error)?;
    if is_install {
        Ok(Action::Skill(skill::SkillCommand::Install {
            agents,
            all,
            dir,
            dry_run,
            force,
        }))
    } else {
        Ok(Action::Skill(skill::SkillCommand::Uninstall {
            agents,
            all,
            dir,
            dry_run,
            force,
        }))
    }
}

fn parse_open(args: Vec<OsString>) -> Result<Action, CliError> {
    let mut path: Option<OsString> = None;
    let mut line = None;
    let mut focus = true;
    let mut options = true;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("--line" | "-l") if options => {
                index += 1;
                let value = args
                    .get(index)
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| usage_error("--line requires a positive integer"))?;
                let parsed = value
                    .parse::<u32>()
                    .ok()
                    .filter(|line| *line > 0)
                    .ok_or_else(|| usage_error("--line requires a positive integer"))?;
                line = Some(parsed);
            }
            Some("--no-focus") if options => focus = false,
            Some(value) if options && value.starts_with('-') => {
                return Err(usage_error(format!("unknown open option '{value}'")));
            }
            _ if path.is_none() => path = Some(arg.clone()),
            _ => return Err(usage_error("open accepts exactly one file path")),
        }
        index += 1;
    }

    let path = path.ok_or_else(|| usage_error("open requires a file path"))?;
    let canonical = std::fs::canonicalize(PathBuf::from(path)).map_err(|error| {
        CliError::new(
            "path_not_found",
            format!("cannot resolve file path: {error}"),
            EXIT_USAGE,
        )
    })?;
    if !canonical.is_file() {
        return Err(CliError::new(
            "not_a_file",
            format!("path is not a regular file: {}", canonical.display()),
            EXIT_USAGE,
        ));
    }
    let path = canonical.into_os_string().into_string().map_err(|_| {
        CliError::new(
            "non_utf8_path",
            "Terax cannot open a path that is not valid UTF-8",
            EXIT_USAGE,
        )
    })?;
    let params = serde_json::to_value(OpenParams {
        path,
        line,
        column: None,
        focus,
    })
    .map_err(|error| {
        CliError::new(
            "serialization_error",
            format!("could not encode open request: {error}"),
            EXIT_PROTOCOL,
        )
    })?;
    Ok(Action::Request {
        method: METHOD_OPEN,
        params,
        timeout_ms: None,
    })
}

pub(crate) fn usage_error(message: impl Into<String>) -> CliError {
    CliError::new("usage", message, EXIT_USAGE)
}

fn load_endpoint() -> Result<(ControlDescriptor, Option<u32>), CliError> {
    let fallback_path = dirs::cache_dir().map(|dir| dir.join("terax").join("control.json"));
    load_endpoint_from(
        env::var("TERAX_CONTROL_ADDR").ok(),
        env::var("TERAX_CONTROL_TOKEN").ok(),
        env::var("TERAX_PANE_ID").ok(),
        fallback_path.as_deref(),
    )
}

fn load_endpoint_from(
    env_address: Option<String>,
    env_token: Option<String>,
    env_pane_id: Option<String>,
    fallback_path: Option<&std::path::Path>,
) -> Result<(ControlDescriptor, Option<u32>), CliError> {
    let (descriptor, require_live_process, from_pane_env) = match (env_address, env_token) {
        (Some(address), Some(token)) => (
            ControlDescriptor {
                protocol: PROTOCOL_VERSION,
                address,
                token,
                pid: 0,
                app_version: String::new(),
            },
            false,
            true,
        ),
        (None, None) => {
            let path = fallback_path.ok_or_else(|| {
                CliError::new(
                    "app_unavailable",
                    "could not locate the user cache directory",
                    EXIT_UNAVAILABLE,
                )
            })?;
            let bytes = std::fs::read(path).map_err(|error| {
                if is_sandbox_permission_error(&error) {
                    classify_socket_error("read control descriptor", error)
                } else {
                    CliError::new(
                        "app_unavailable",
                        "Terax is not running; start the app and try again",
                        EXIT_UNAVAILABLE,
                    )
                }
            })?;
            let descriptor = serde_json::from_slice(&bytes).map_err(|error| {
                CliError::new(
                    "invalid_descriptor",
                    format!("invalid Terax control descriptor: {error}"),
                    EXIT_PROTOCOL,
                )
            })?;
            (descriptor, true, false)
        }
        _ => {
            return Err(CliError::new(
                "invalid_environment",
                "TERAX_CONTROL_ADDR and TERAX_CONTROL_TOKEN must be set together",
                EXIT_PROTOCOL,
            ));
        }
    };
    let caller = if from_pane_env {
        env_pane_id.and_then(|value| value.parse::<u32>().ok())
    } else {
        None
    };
    Ok((validate_endpoint(descriptor, require_live_process)?, caller))
}

fn validate_endpoint(
    descriptor: ControlDescriptor,
    require_live_process: bool,
) -> Result<ControlDescriptor, CliError> {
    if descriptor.protocol != PROTOCOL_VERSION {
        return Err(CliError::new(
            "unsupported_protocol",
            format!(
                "Terax uses control protocol {}, but this CLI supports {PROTOCOL_VERSION}",
                descriptor.protocol
            ),
            EXIT_PROTOCOL,
        ));
    }
    if descriptor.token.len() != 64
        || !descriptor
            .token
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(CliError::new(
            "invalid_endpoint",
            "Terax control token is invalid",
            EXIT_PROTOCOL,
        ));
    }
    parse_loopback_address(&descriptor.address)?;
    if require_live_process && !process_is_alive(descriptor.pid) {
        return Err(CliError::new(
            "invalid_endpoint",
            "Terax control process is not running",
            EXIT_PROTOCOL,
        ));
    }
    Ok(descriptor)
}

#[cfg(unix)]
fn process_is_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn process_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !handle.is_null() {
            CloseHandle(handle);
            true
        } else {
            GetLastError() == ERROR_ACCESS_DENIED
        }
    }
}

pub(crate) fn send_request(
    address: &str,
    request: &ControlRequest,
    timeouts: Timeouts,
) -> Result<ControlResponse, CliError> {
    let address = parse_loopback_address(address)?;
    let mut stream = TcpStream::connect_timeout(&address, timeouts.connect).map_err(|error| {
        if is_sandbox_permission_error(&error) {
            classify_socket_error("connect", error)
        } else {
            CliError::new(
                "app_unavailable",
                format!("could not connect to Terax: {error}"),
                EXIT_UNAVAILABLE,
            )
        }
    })?;
    stream.set_read_timeout(Some(timeouts.io)).ok();
    stream.set_write_timeout(Some(timeouts.io)).ok();
    write_request(&mut stream, request)?;

    let mut reader = BufReader::new(stream);
    read_response(&mut reader, request)
}

fn parse_loopback_address(address: &str) -> Result<SocketAddr, CliError> {
    let address: SocketAddr = address.parse().map_err(|error| {
        CliError::new(
            "invalid_endpoint",
            format!("invalid Terax control address: {error}"),
            EXIT_PROTOCOL,
        )
    })?;
    if !address.ip().is_loopback() {
        return Err(CliError::new(
            "invalid_endpoint",
            "Terax control address must be loopback-only",
            EXIT_PROTOCOL,
        ));
    }
    Ok(address)
}

fn write_request(writer: &mut impl Write, request: &ControlRequest) -> Result<(), CliError> {
    serde_json::to_writer(&mut *writer, request).map_err(|error| {
        CliError::new(
            "serialization_error",
            format!("could not encode request: {error}"),
            EXIT_PROTOCOL,
        )
    })?;
    writer.write_all(b"\n").map_err(io_error)?;
    writer.flush().map_err(io_error)
}

fn read_response(
    reader: &mut impl BufRead,
    request: &ControlRequest,
) -> Result<ControlResponse, CliError> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(io_error)?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(CliError::new(
            "message_too_large",
            "Terax response exceeded the protocol limit",
            EXIT_PROTOCOL,
        ));
    }
    if bytes.last() != Some(&b'\n') {
        return Err(CliError::new(
            "invalid_response",
            "Terax returned an incomplete response",
            EXIT_PROTOCOL,
        ));
    }
    let response: ControlResponse = serde_json::from_slice(&bytes).map_err(|error| {
        CliError::new(
            "invalid_response",
            format!("Terax returned invalid JSON: {error}"),
            EXIT_PROTOCOL,
        )
    })?;
    let matched_id =
        response.id == request.id || (!response.ok && response.id == SERVER_RESPONSE_ID);
    if response.protocol != PROTOCOL_VERSION || !matched_id {
        return Err(CliError::new(
            "invalid_response",
            "Terax returned a mismatched protocol version or request id",
            EXIT_PROTOCOL,
        ));
    }
    Ok(response)
}

pub(crate) fn is_sandbox_permission_error(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(unix)]
    if matches!(
        error.raw_os_error(),
        Some(libc::EPERM) | Some(libc::EACCES)
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(5) | Some(10013)) {
        return true;
    }
    false
}

fn classify_socket_error(context: &str, error: std::io::Error) -> CliError {
    if is_sandbox_permission_error(&error) {
        return CliError::new(
            "runtime_access_denied",
            format!(
                "command sandbox blocked localhost access to the Terux control socket ({context}: {error}); re-run this terux command with escalated tool permissions (for example sandbox_permissions=[\"require_escalated\"] in Codex) and do not restart Terux"
            ),
            EXIT_UNAVAILABLE,
        );
    }
    CliError::new(
        "io_error",
        format!("control connection failed: {error}"),
        EXIT_UNAVAILABLE,
    )
}

fn io_error(error: std::io::Error) -> CliError {
    classify_socket_error("socket", error)
}

pub(crate) fn request_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let sequence = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{sequence}", std::process::id())
}

pub(crate) fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn print_result(id: &str, method: &str, result: Value, as_json: bool) {
    if as_json {
        println!("{}", json!({ "id": id, "ok": true, "result": result }));
        return;
    }
    match method {
        METHOD_PING => {
            let version = str_field(&result, "app_version");
            let version = if version.is_empty() { "unknown" } else { version };
            println!("Terux {version} is running");
        }
        METHOD_CAPABILITIES => {
            if let Some(methods) = result.get("methods").and_then(Value::as_array) {
                for method in methods.iter().filter_map(Value::as_str) {
                    println!("{method}");
                }
            }
        }
        METHOD_IDENTIFY => {
            let space = result
                .get("space_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let tab = result
                .get("tab_id")
                .and_then(Value::as_u64)
                .map_or_else(|| "none".to_string(), |v| v.to_string());
            let pane = result
                .get("pane_id")
                .and_then(Value::as_u64)
                .map_or_else(|| "none".to_string(), |v| v.to_string());
            println!("space={space} tab={tab} pane={pane}");
        }
        METHOD_OPEN => {
            let path = str_field(&result, "path");
            if let Some(line) = result.get("line").and_then(Value::as_u64) {
                println!("Opened {path}:{line} in Terux");
            } else {
                println!("Opened {path} in Terux");
            }
        }
        METHOD_PROJECT_LIST => {
            let items = result
                .get("projects")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if items.is_empty() {
                println!("No registered projects");
                return;
            }
            for item in items {
                let missing = if item.get("exists").and_then(Value::as_bool) == Some(false) {
                    " [missing]"
                } else {
                    ""
                };
                println!(
                    "{}  {}  {}{missing}",
                    str_field(item, "id"),
                    str_field(item, "name"),
                    str_field(item, "root"),
                );
            }
        }
        METHOD_WORKTREE_LIST => {
            let items = result
                .get("worktrees")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if items.is_empty() {
                println!("No worktrees");
                return;
            }
            for item in items {
                let space = item
                    .get("spaceId")
                    .and_then(Value::as_str)
                    .unwrap_or("-");
                println!(
                    "{}  {}  [{}]  project={}  branch={}  space={}  {}",
                    str_field(item, "id"),
                    str_field(item, "name"),
                    str_field(item, "status"),
                    str_field(item, "projectName"),
                    str_field(item, "branch"),
                    space,
                    str_field(item, "path"),
                );
            }
        }
        METHOD_WORKTREE_CREATE => {
            let wt = &result["worktree"];
            println!(
                "Created worktree {} ({}) at {} [branch {}]",
                str_field(wt, "name"),
                str_field(wt, "id"),
                str_field(wt, "path"),
                str_field(wt, "branch"),
            );
            if let Some(space) = result.get("space").filter(|s| !s.is_null()) {
                println!("Opened space {}", str_field(space, "id"));
            }
        }
        METHOD_WORKTREE_OPEN => {
            let space = &result["space"];
            let wt = &result["worktree"];
            println!(
                "Opened worktree {} in space {} ({})",
                str_field(wt, "name"),
                str_field(space, "id"),
                str_field(wt, "path"),
            );
        }
        METHOD_WORKTREE_ARCHIVE => {
            let wt = &result["worktree"];
            println!(
                "Archived worktree {} ({})",
                str_field(wt, "name"),
                str_field(wt, "id"),
            );
        }
        METHOD_SPACE_LIST => {
            let items = result
                .get("spaces")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if items.is_empty() {
                println!("No spaces");
                return;
            }
            for item in items {
                let marker = if item.get("active").and_then(Value::as_bool) == Some(true) {
                    "*"
                } else {
                    " "
                };
                let tabs = item.get("tabCount").and_then(Value::as_u64).unwrap_or(0);
                let root = item
                    .get("root")
                    .and_then(Value::as_str)
                    .unwrap_or("-");
                println!(
                    "{marker} {}  {}  tabs={tabs}  {root}",
                    str_field(item, "id"),
                    str_field(item, "name"),
                );
            }
        }
        METHOD_SPACE_FOCUS => {
            let space = &result["space"];
            println!(
                "Focused space {} ({})",
                str_field(space, "id"),
                str_field(space, "name"),
            );
        }
        METHOD_TERMINAL_LIST => {
            let items = result
                .get("terminals")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if items.is_empty() {
                println!("No open terminal panes");
                return;
            }
            for item in items {
                let active = item.get("activeSpace").and_then(Value::as_bool) == Some(true)
                    && item.get("activePane").and_then(Value::as_bool) == Some(true);
                let marker = if active { "*" } else { " " };
                let pane = item.get("paneId").and_then(Value::as_u64).unwrap_or(0);
                let tab = item.get("tabId").and_then(Value::as_u64).unwrap_or(0);
                let pty = item
                    .get("ptyId")
                    .and_then(Value::as_u64)
                    .map_or_else(|| "-".to_owned(), |id| id.to_string());
                let cwd = item.get("cwd").and_then(Value::as_str).unwrap_or("-");
                let agent = item
                    .get("agent")
                    .filter(|v| !v.is_null())
                    .map(|v| format!("  agent={}:{}", str_field(v, "agent"), str_field(v, "state")))
                    .unwrap_or_default();
                println!(
                    "{marker} pane={pane}  tab={tab}  pty={pty}  space={}  title={:?}  cwd={cwd}{agent}",
                    str_field(item, "spaceId"),
                    str_field(item, "title"),
                );
            }
        }
        METHOD_TERMINAL_CREATE => {
            let term = &result["terminal"];
            let pane = term.get("paneId").and_then(Value::as_u64).unwrap_or(0);
            let tab = term.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let pty = result
                .get("ptyId")
                .and_then(Value::as_u64)
                .map_or_else(|| "pending".to_owned(), |id| id.to_string());
            let ready = result.get("ready").and_then(Value::as_bool) == Some(true);
            println!(
                "Created terminal pane {pane} in space {} (tab {tab}, pty={pty}, ready={ready})",
                str_field(term, "spaceId"),
            );
            if result.get("commandSent").and_then(Value::as_bool) == Some(true) {
                println!("Sent startup command");
            }
        }
        METHOD_TERMINAL_SPLIT => {
            let term = &result["terminal"];
            let pane = term.get("paneId").and_then(Value::as_u64).unwrap_or(0);
            let tab = term.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let pty = result
                .get("ptyId")
                .and_then(Value::as_u64)
                .map_or_else(|| "pending".to_owned(), |id| id.to_string());
            let ready = result.get("ready").and_then(Value::as_bool) == Some(true);
            println!(
                "Split terminal into pane {pane} ({}, tab {tab}, pty={pty}, ready={ready})",
                str_field(&result, "direction"),
            );
        }
        METHOD_TERMINAL_READ => {
            let text = str_field(&result, "text");
            if !text.is_empty() {
                if text.ends_with('\n') {
                    print!("{text}");
                } else {
                    println!("{text}");
                }
            }
        }
        METHOD_TERMINAL_SEND => {
            let pane = result.get("paneId").and_then(Value::as_u64).unwrap_or(0);
            let pty = result.get("ptyId").and_then(Value::as_u64).unwrap_or(0);
            let bytes = result
                .get("bytesWritten")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            println!("Sent {bytes} byte(s) to pane {pane} (pty {pty})");
        }
        METHOD_TERMINAL_WAIT => {
            let pane = result.get("paneId").and_then(Value::as_u64).unwrap_or(0);
            let elapsed = result.get("elapsedMs").and_then(Value::as_u64).unwrap_or(0);
            let reason = result
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("matched");
            println!(
                "Matched '{}' on pane {pane} in {elapsed} ms ({reason})",
                str_field(&result, "condition"),
            );
        }
        METHOD_TERMINAL_CLOSE => {
            let pane = result.get("paneId").and_then(Value::as_u64).unwrap_or(0);
            let tab = result.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            println!(
                "Closed terminal pane {pane} (tab {tab}, space {})",
                str_field(&result, "spaceId"),
            );
        }
        METHOD_BROWSER_LIST => {
            let subtabs = result
                .get("subtabs")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let tabs = result
                .get("tabs")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if tabs.is_empty() && subtabs.is_empty() {
                println!("No open browser tabs");
                return;
            }
            for item in tabs {
                let marker = if item.get("activeSpace").and_then(Value::as_bool) == Some(true)
                    && item.get("activeTab").and_then(Value::as_bool) == Some(true)
                {
                    "*"
                } else {
                    " "
                };
                let tab = item.get("tabId").and_then(Value::as_u64).unwrap_or(0);
                println!(
                    "{marker} tab={tab}  space={}  title={:?}  url={}",
                    str_field(item, "spaceId"),
                    str_field(item, "title"),
                    str_field(item, "url"),
                );
            }
            for sub in subtabs {
                let tab = sub.get("tabId").and_then(Value::as_u64).unwrap_or(0);
                let sub_id = sub.get("subTabId").and_then(Value::as_u64).unwrap_or(0);
                let sleeping = if sub.get("sleeping").and_then(Value::as_bool) == Some(true) {
                    " [sleeping]"
                } else {
                    ""
                };
                println!(
                    "  subtab {tab}:{sub_id}  loading={}  title={:?}  {}{sleeping}",
                    sub.get("loading").and_then(Value::as_bool).unwrap_or(false),
                    str_field(sub, "title"),
                    str_field(sub, "url"),
                );
            }
        }
        METHOD_BROWSER_OPEN => {
            let tab = result.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let sub = result.get("subTabId").and_then(Value::as_u64).unwrap_or(1);
            let ready = result.get("ready").and_then(Value::as_bool) == Some(true);
            println!(
                "Opened browser tab {tab}:{sub} -> {} (ready={ready})",
                str_field(&result, "url"),
            );
        }
        METHOD_BROWSER_GOTO => {
            let tab = result.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let sub = result.get("subTabId").and_then(Value::as_u64).unwrap_or(1);
            let url = result
                .get("snapshot")
                .map(|s| str_field(s, "url"))
                .unwrap_or("");
            println!("Navigated browser {tab}:{sub} -> {url}");
        }
        METHOD_BROWSER_NAV => {
            let tab = result.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let sub = result.get("subTabId").and_then(Value::as_u64).unwrap_or(1);
            println!(
                "Browser {tab}:{sub}: {}",
                str_field(&result, "action")
            );
        }
        METHOD_BROWSER_SNAPSHOT => {
            let snap = &result["snapshot"];
            let tab = result.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let sub = result.get("subTabId").and_then(Value::as_u64).unwrap_or(1);
            println!(
                "Snapshot {tab}:{sub}  title={:?}  url={}",
                str_field(snap, "title"),
                str_field(snap, "url"),
            );
            if let Some(elements) = snap.get("elements").and_then(Value::as_array) {
                for el in elements {
                    let text = str_field(el, "text");
                    let label = el
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            el.get("placeholder")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        })
                        .unwrap_or("");
                    let desc = if !text.is_empty() { text } else { label };
                    println!(
                        "  {} <{}> {:?}",
                        str_field(el, "ref"),
                        str_field(el, "tag"),
                        desc
                    );
                }
            }
            let page_text = str_field(snap, "text");
            if !page_text.is_empty() {
                println!("---\n{page_text}");
            }
        }
        METHOD_BROWSER_CLICK => {
            let r = &result["result"];
            println!(
                "Clicked {} <{}>",
                str_field(r, "target"),
                str_field(r, "tag")
            );
        }
        METHOD_BROWSER_FILL => {
            let r = &result["result"];
            println!(
                "Filled {} <{}> ({} chars)",
                str_field(r, "target"),
                str_field(r, "tag"),
                r.get("length").and_then(Value::as_u64).unwrap_or(0)
            );
        }
        METHOD_BROWSER_TYPE => {
            let r = &result["result"];
            println!(
                "Typed {} chars into {} (enter={})",
                r.get("length").and_then(Value::as_u64).unwrap_or(0),
                str_field(r, "target"),
                r.get("enter").and_then(Value::as_bool).unwrap_or(false)
            );
        }
        METHOD_BROWSER_SELECT => {
            let r = &result["result"];
            println!(
                "Selected {:?} ({})",
                str_field(r, "selectedLabel"),
                str_field(r, "selectedValue")
            );
        }
        METHOD_BROWSER_SCROLL => {
            let r = &result["result"];
            println!(
                "Scrolled to ({}, {}) [doc {}x{}]",
                r.get("scrollX").and_then(Value::as_i64).unwrap_or(0),
                r.get("scrollY").and_then(Value::as_i64).unwrap_or(0),
                r.get("scrollWidth").and_then(Value::as_i64).unwrap_or(0),
                r.get("scrollHeight").and_then(Value::as_i64).unwrap_or(0),
            );
        }
        METHOD_BROWSER_EVAL => {
            println!("{}", result.get("value").unwrap_or(&Value::Null));
        }
        METHOD_BROWSER_WAIT => {
            let tab = result.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let sub = result.get("subTabId").and_then(Value::as_u64).unwrap_or(1);
            let elapsed = result.get("elapsedMs").and_then(Value::as_u64).unwrap_or(0);
            println!(
                "Matched '{}' on browser {tab}:{sub} in {elapsed} ms ({})",
                str_field(&result, "condition"),
                str_field(&result, "url"),
            );
        }
        METHOD_BROWSER_SCREENSHOT => {
            let bytes = result.get("bytes").and_then(Value::as_u64).unwrap_or(0);
            println!(
                "Saved {} screenshot ({bytes} bytes) -> {}",
                str_field(&result, "mimeType"),
                str_field(&result, "path"),
            );
        }
        METHOD_BROWSER_CLOSE => {
            let tab = result.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let scope = str_field(&result, "scope");
            if scope == "subtab" {
                let sub = result.get("subTabId").and_then(Value::as_u64).unwrap_or(0);
                println!("Closed browser subtab {tab}:{sub}");
            } else {
                println!(
                    "Closed browser tab {tab} (space {})",
                    str_field(&result, "spaceId"),
                );
            }
        }
        other => {
            if !orch::print_orch_result(other, &result) {
                println!("{result}");
            }
        }
    }
}

fn format_help(bin: &str) -> String {
    format!(
        "Terux command line interface\n\n\
Usage:\n\
  {bin} <file> [--line <n>] [--no-focus] [--json]\n\
  {bin} open <file> [--line <n>] [--no-focus] [--json]\n\
  {bin} project list [--json]\n\
  {bin} worktree list [--project <id|name|path>] [--all] [--json]\n\
  {bin} worktree create --project <id|name|path> --name <slug> [--base <ref>] [--open] [--json]\n\
  {bin} worktree open <target> [--project <id|name|path>] [--json]\n\
  {bin} worktree archive <target> [--project <id|name|path>] [--force] [--json]\n\
  {bin} space list [--json]\n\
  {bin} space focus <space_id> [--json]\n\
  {bin} terminal list [--space <space_id>] [--json]\n\
  {bin} terminal create [--space <space_id>] [--cwd <path>] [--title <title>] [--command <cmd>] [--no-focus] [--wait-ready-ms <ms>] [--json]\n\
  {bin} terminal split [<pane_id>] [--direction <right|down|horizontal|vertical|row|col>] [--wait-ready-ms <ms>] [--json]\n\
  {bin} terminal read <pane_id> [--lines <n>] [--json]\n\
  {bin} terminal send <pane_id> [<text>] [--text <text>] [--keys <key>] [--enter] [--json]\n\
  {bin} terminal wait <pane_id> --for <pattern|idle|tui-idle|exit> [--pattern <regex>] [--idle-ms <ms>] [--timeout-ms <ms>] [--lines <n>] [--json]\n\
  {bin} terminal close <pane_id> [--force] [--json]\n\
  {bin} browser list [--space <space_id>] [--json]\n\
  {bin} browser open <url|path> [--space <space_id>] [--no-focus] [--wait-ready-ms <ms>] [--json]\n\
  {bin} browser goto <url|path> [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser <back|forward|reload|stop> [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser snapshot [--tab <id>] [--subtab <id>] [--max-elements <n>] [--max-text-bytes <n>] [--json]\n\
  {bin} browser click <ref|selector> [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser fill <ref|selector> <value> [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser type <ref|selector> <text> [--enter] [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser select <ref|selector> <value> [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser scroll [--to <ref|selector|top|bottom>] [--x <n>] [--y <n>] [--delta-x <n>] [--delta-y <n>] [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser eval <js> [--tab <id>] [--subtab <id>] [--timeout-ms <ms>] [--json]\n\
  {bin} browser wait --for <load|selector|text|url> [--selector <css>] [--text <substr>] [--url <substr>] [--timeout-ms <ms>] [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser screenshot [--out <path>] [--format <png|jpeg>] [--max-width <px>] [--base64] [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} browser close [--tab <id>] [--subtab <id>] [--json]\n\
  {bin} orch run-create --objective <text> [--json]\n\
  {bin} orch run-list [--status <open|closed>] [--json]\n\
  {bin} orch run-show [--run <run_id>] [--json]\n\
  {bin} orch run-close --run <run_id> [--json]\n\
  {bin} orch task-create --title <title> --spec <text> [--deps <id,id>] [--run <run_id>] [--json]\n\
  {bin} orch task-list [--run <run_id>] [--status <status>] [--json]\n\
  {bin} orch task-update --task <task_id> --status <status> [--note <text>] [--json]\n\
  {bin} orch worker-start (--spec <text> | --task <task_id>) [--title <title>] [--worktree <new:<name>|current>] [--project <id|name|path>] [--base <ref>] [--space <space_id>] [--pane <pane_id>] [--retry-of <dispatch_id>] [--lease-ms <0|10000..3600000>] (--agent <name> | --command <cmd>) [--run <run_id>] [--no-focus] [--wait-ready-ms <ms>] [--json]\n\
  {bin} orch worker-list [--run <run_id>] [--json]\n\
  {bin} orch worker-show --dispatch <dispatch_id> [--json]\n\
  {bin} orch worker-read --dispatch <dispatch_id> [--lines <n>] [--json]\n\
  {bin} orch worker-stop --dispatch <dispatch_id> [--reason <text>] [--json]\n\
  {bin} orch worker-release --dispatch <dispatch_id> [--json]\n\
  {bin} orch heartbeat [--dispatch <dispatch_id>] [--phase <text>] [--json]\n\
  {bin} orch worker-retain --dispatch <dispatch_id> [--json]\n\
  {bin} orch worker-abandon --dispatch <dispatch_id> [--reason <text>] [--json]\n\
  {bin} orch send --to <coordinator|dispatch_id> --type <type> --body <text> [--reply-to <message_id>] [--run <run_id>] [--json]\n\
  {bin} orch check [--wait] [--types <a,b>] [--timeout-ms <n>] [--ack <delivery_id>] [--run <run_id>] [--dispatch <dispatch_id>] [--json]\n\
  {bin} orch ask (--body <text> | --resume <message_id>) [--timeout-ms <n>] [--run <run_id>] [--dispatch <dispatch_id>] [--json]\n\
  {bin} orch reply --id <message_id> --body <text> [--json]\n\
  {bin} orch worker-done --task <task_id> --dispatch <dispatch_id> --outcome <succeeded|failed> --summary <text> [--files-modified <a,b>] [--report-path <path>] [--json]\n\
  {bin} orch gate-create --task <task_id> --question <text> [--stage <pre_dispatch|post_completion>] [--options <csv|json>] [--run <run_id>] [--json]\n\
  {bin} orch gate-list [--run <run_id>] [--task <task_id>] [--status <status>] [--json]\n\
  {bin} orch gate-resolve --gate <gate_id> --resolution <text> [--outcome <approved|rejected|cancelled>] [--json]\n\
  {bin} orch gate-wait --gate <gate_id> [--no-wait] [--timeout-ms <n>] [--json]\n\
  {bin} skill show [--json]\n\
  {bin} skill status [--agent <name>]... [--json]\n\
  {bin} skill install [--agent <name>]... [--all] [--dir <path>] [--dry-run] [--force] [--json]\n\
  {bin} skill uninstall [--agent <name>]... [--all] [--dir <path>] [--dry-run] [--force] [--json]\n\
  {bin} ping [--json]\n\
  {bin} capabilities [--json]\n\
  {bin} identify [--json]\n\
  {bin} hook <agent> <event>   (agent hook entry point; reads JSON on stdin)\n\
  {bin} --version\n\n\
The app must be running. Commands launched in a Terux pane target that pane's space."
    )
}

fn print_help(bin: &str) {
    println!("{}", format_help(bin));
}

#[cfg(test)]
#[path = "tests/lib.rs"]
mod tests;
