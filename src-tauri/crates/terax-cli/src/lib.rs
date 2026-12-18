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
    MAX_TIMEOUT_MS, METHOD_CAPABILITIES, METHOD_IDENTIFY, METHOD_OPEN, METHOD_PING,
    METHOD_PROJECT_LIST, METHOD_SPACE_FOCUS, METHOD_SPACE_LIST, METHOD_TERMINAL_CLOSE,
    METHOD_TERMINAL_CREATE, METHOD_TERMINAL_LIST, METHOD_TERMINAL_READ, METHOD_TERMINAL_SEND,
    METHOD_TERMINAL_SPLIT, METHOD_TERMINAL_WAIT, METHOD_WORKTREE_ARCHIVE, METHOD_WORKTREE_CREATE,
    METHOD_WORKTREE_LIST, METHOD_WORKTREE_OPEN, OpenParams, PROTOCOL_VERSION, SERVER_RESPONSE_ID,
};

pub mod hook;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(7);
const GIT_TIMEOUT_MS: u64 = 60_000;
const EXIT_USAGE: u8 = 2;
const EXIT_UNAVAILABLE: u8 = 3;
const EXIT_PROTOCOL: u8 = 4;
const EXIT_REQUEST: u8 = 5;
static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, PartialEq)]
enum Action {
    Help,
    Version,
    Request {
        method: &'static str,
        params: Value,
        timeout_ms: Option<u64>,
    },
}

#[derive(Debug, PartialEq)]
struct Config {
    json: bool,
    action: Action,
}

#[derive(Debug)]
struct CliError {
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
struct Timeouts {
    connect: Duration,
    io: Duration,
}

const DEFAULT_TIMEOUTS: Timeouts = Timeouts {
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
        Action::Request {
            method,
            params,
            timeout_ms,
        } => {
            let endpoint = load_endpoint()?;
            let caller = env::var("TERAX_PANE_ID")
                .ok()
                .and_then(|value| value.parse::<u32>().ok());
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
        Some(group @ ("browser" | "skill")) => {
            return Err(CliError::new(
                "unsupported_command",
                format!(
                    "'{group}' commands are not enabled yet in this build; supported commands: ping, capabilities, identify, open, project, worktree, space, terminal, hook"
                ),
                EXIT_USAGE,
            ));
        }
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

fn take_flag_value(args: &[OsString], index: &mut usize, flag: &str) -> Result<String, CliError> {
    *index += 1;
    let raw = args
        .get(*index)
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| usage_error(format!("{flag} requires a value")))?;
    Ok(raw.to_owned())
}

fn take_subcommand(args: &mut Vec<OsString>, group: &str) -> Result<String, CliError> {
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

fn usage_error(message: impl Into<String>) -> CliError {
    CliError::new("usage", message, EXIT_USAGE)
}

fn load_endpoint() -> Result<ControlDescriptor, CliError> {
    let env_address = env::var("TERAX_CONTROL_ADDR").ok();
    let env_token = env::var("TERAX_CONTROL_TOKEN").ok();
    let (descriptor, require_live_process) = match (env_address, env_token) {
        (Some(address), Some(token)) => (
            ControlDescriptor {
                protocol: PROTOCOL_VERSION,
                address,
                token,
                pid: 0,
                app_version: String::new(),
            },
            false,
        ),
        (None, None) => {
            let path = dirs::cache_dir()
                .map(|dir| dir.join("terax").join("control.json"))
                .ok_or_else(|| {
                    CliError::new(
                        "app_unavailable",
                        "could not locate the user cache directory",
                        EXIT_UNAVAILABLE,
                    )
                })?;
            let bytes = std::fs::read(&path).map_err(|_| {
                CliError::new(
                    "app_unavailable",
                    "Terax is not running; start the app and try again",
                    EXIT_UNAVAILABLE,
                )
            })?;
            let descriptor = serde_json::from_slice(&bytes).map_err(|error| {
                CliError::new(
                    "invalid_descriptor",
                    format!("invalid Terax control descriptor: {error}"),
                    EXIT_PROTOCOL,
                )
            })?;
            (descriptor, true)
        }
        _ => {
            return Err(CliError::new(
                "invalid_environment",
                "TERAX_CONTROL_ADDR and TERAX_CONTROL_TOKEN must be set together",
                EXIT_PROTOCOL,
            ));
        }
    };
    validate_endpoint(descriptor, require_live_process)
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

fn send_request(
    address: &str,
    request: &ControlRequest,
    timeouts: Timeouts,
) -> Result<ControlResponse, CliError> {
    let address = parse_loopback_address(address)?;
    let mut stream = TcpStream::connect_timeout(&address, timeouts.connect).map_err(|error| {
        CliError::new(
            "app_unavailable",
            format!("could not connect to Terax: {error}"),
            EXIT_UNAVAILABLE,
        )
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

fn io_error(error: std::io::Error) -> CliError {
    CliError::new(
        "io_error",
        format!("control connection failed: {error}"),
        EXIT_UNAVAILABLE,
    )
}

fn request_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let sequence = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{sequence}", std::process::id())
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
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
        _ => println!("{result}"),
    }
}

fn print_help(bin: &str) {
    println!(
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
  {bin} ping [--json]\n\
  {bin} capabilities [--json]\n\
  {bin} identify [--json]\n\
  {bin} hook <agent> <event>   (agent hook entry point; reads JSON on stdin)\n\
  {bin} --version\n\n\
The app must be running. Commands launched in a Terux pane target that pane's space."
    );
}

#[cfg(test)]
#[path = "tests/lib.rs"]
mod tests;
