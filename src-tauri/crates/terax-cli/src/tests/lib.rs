use super::*;
use std::io::Cursor;
use std::net::TcpListener;
use std::thread;

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

#[test]
fn parses_transport_commands() {
    let config = parse_args(args(&["ping", "--json"])).expect("parse ping");
    assert!(config.json);
    assert_eq!(
        config.action,
        Action::Request {
            method: METHOD_PING,
            params: json!({}),
            timeout_ms: None,
        }
    );
}

#[test]
fn rejects_unknown_options() {
    let error = parse_args(args(&["ping", "--wat"])).expect_err("reject option");
    assert_eq!(error.exit, EXIT_USAGE);
}

#[test]
fn json_flag_parsing_respects_the_option_separator() {
    let mut values = args(&["open", "--json", "--", "--json"]);
    assert!(extract_json_flag(&mut values));
    assert_eq!(values, args(&["open", "--", "--json"]));
}

#[test]
fn rejects_zero_line_before_reading_path() {
    let error =
        parse_args(args(&["open", "--line", "0", "missing.rs"])).expect_err("reject zero line");
    assert_eq!(error.code, "usage");
}

#[test]
fn parses_file_shorthand_with_line_and_focus_policy() {
    let file = tempfile::NamedTempFile::new().expect("temp file");
    let config = parse_args(vec![
        file.path().as_os_str().to_owned(),
        "--line".into(),
        "7".into(),
        "--no-focus".into(),
    ])
    .expect("parse open shorthand");
    let Action::Request {
        method,
        params,
        timeout_ms,
    } = config.action
    else {
        panic!("expected request action");
    };
    assert_eq!(method, METHOD_OPEN);
    assert_eq!(timeout_ms, None);
    assert_eq!(params["line"], 7);
    assert_eq!(params["focus"], false);
    assert_eq!(
        params["path"],
        std::fs::canonicalize(file.path())
            .expect("canonical temp path")
            .to_string_lossy()
            .as_ref()
    );
}

#[test]
fn parses_project_worktree_and_space_subcommands() {
    let proj = parse_args(args(&["project", "list", "--json"])).expect("project list");
    assert!(proj.json);
    assert_eq!(
        proj.action,
        Action::Request {
            method: METHOD_PROJECT_LIST,
            params: json!({}),
            timeout_ms: None,
        }
    );

    let wt_list = parse_args(args(&["worktree", "list", "--project", "app", "--all"]))
        .expect("worktree list");
    assert_eq!(
        wt_list.action,
        Action::Request {
            method: METHOD_WORKTREE_LIST,
            params: json!({ "project": "app", "includeArchived": true }),
            timeout_ms: None,
        }
    );

    let wt_create = parse_args(args(&[
        "worktree",
        "create",
        "--project",
        "tetra",
        "--name",
        "feat-p3",
        "--base",
        "origin/main",
        "--open",
    ]))
    .expect("worktree create");
    assert_eq!(
        wt_create.action,
        Action::Request {
            method: METHOD_WORKTREE_CREATE,
            params: json!({
                "project": "tetra",
                "name": "feat-p3",
                "base": "origin/main",
                "open": true,
            }),
            timeout_ms: Some(GIT_TIMEOUT_MS),
        }
    );

    let wt_open = parse_args(args(&["worktree", "open", "feat-p3", "--project", "tetra"]))
        .expect("worktree open");
    assert_eq!(
        wt_open.action,
        Action::Request {
            method: METHOD_WORKTREE_OPEN,
            params: json!({ "target": "feat-p3", "project": "tetra" }),
            timeout_ms: None,
        }
    );

    let wt_archive = parse_args(args(&["worktree", "archive", "feat-p3", "--force"]))
        .expect("worktree archive");
    assert_eq!(
        wt_archive.action,
        Action::Request {
            method: METHOD_WORKTREE_ARCHIVE,
            params: json!({
                "target": "feat-p3",
                "project": null,
                "force": true,
            }),
            timeout_ms: Some(GIT_TIMEOUT_MS),
        }
    );

    let sp_list = parse_args(args(&["space", "list"])).expect("space list");
    assert_eq!(
        sp_list.action,
        Action::Request {
            method: METHOD_SPACE_LIST,
            params: json!({}),
            timeout_ms: None,
        }
    );

    let sp_focus = parse_args(args(&["space", "focus", "sp-2"])).expect("space focus");
    assert_eq!(
        sp_focus.action,
        Action::Request {
            method: METHOD_SPACE_FOCUS,
            params: json!({ "spaceId": "sp-2" }),
            timeout_ms: None,
        }
    );
}

#[test]
fn rejects_missing_flags_and_reserved_subcommand_groups() {
    let missing_name =
        parse_args(args(&["worktree", "create", "--project", "tetra"])).expect_err("missing name");
    assert_eq!(missing_name.code, "usage");
    assert_eq!(missing_name.exit, EXIT_USAGE);

    let missing_space = parse_args(args(&["space", "focus"])).expect_err("missing space_id");
    assert_eq!(missing_space.code, "usage");

    let bad_sub = parse_args(args(&["project", "delete"])).expect_err("bad subcommand");
    assert_eq!(bad_sub.code, "unsupported_command");

    let err = parse_args(args(&["skill", "unknown"])).expect_err("unknown skill subcommand");
    assert_eq!(err.code, "unsupported_command");
    assert_eq!(err.exit, EXIT_USAGE);
}

#[test]
fn parses_skill_subcommands_and_rejects_invalid_options() {
    let show = parse_args(args(&["skill", "show"])).expect("skill show");
    assert_eq!(show.action, Action::Skill(skill::SkillCommand::Show));

    let get_alias = parse_args(args(&["skill", "get", "--json"])).expect("skill get alias");
    assert!(get_alias.json);
    assert_eq!(get_alias.action, Action::Skill(skill::SkillCommand::Show));

    let status =
        parse_args(args(&["skill", "status", "--agent", "Claude", "--agent", "codex"]))
            .expect("skill status");
    assert_eq!(
        status.action,
        Action::Skill(skill::SkillCommand::Status {
            agents: vec!["claude".into(), "codex".into()],
        })
    );

    let install = parse_args(args(&[
        "skill",
        "install",
        "--agent",
        "gemini",
        "--agent",
        "qwen",
        "--dir",
        "/tmp/skills",
        "--dry-run",
        "--force",
        "--json",
    ]))
    .expect("skill install");
    assert!(install.json);
    assert_eq!(
        install.action,
        Action::Skill(skill::SkillCommand::Install {
            agents: vec!["gemini".into(), "qwen".into()],
            all: false,
            dir: Some(PathBuf::from("/tmp/skills")),
            dry_run: true,
            force: true,
        })
    );

    let install_all = parse_args(args(&["skill", "install", "--all"])).expect("install --all");
    assert_eq!(
        install_all.action,
        Action::Skill(skill::SkillCommand::Install {
            agents: Vec::new(),
            all: true,
            dir: None,
            dry_run: false,
            force: false,
        })
    );

    let uninstall = parse_args(args(&["skill", "uninstall", "--agent", "cursor", "--dry-run"]))
        .expect("skill uninstall");
    assert_eq!(
        uninstall.action,
        Action::Skill(skill::SkillCommand::Uninstall {
            agents: vec!["cursor".into()],
            all: false,
            dir: None,
            dry_run: true,
            force: false,
        })
    );

    for bad in [
        &["skill", "status", "--agent", "unknown"][..],
        &["skill", "install", "--agent", "nope"],
        &["skill", "install", "--wat"],
        &["skill", "show", "extra"],
    ] {
        let err = parse_args(args(bad)).expect_err("expected usage error");
        assert_eq!(err.code, "usage", "unexpected code for {bad:?}");
        assert_eq!(err.exit, EXIT_USAGE);
    }
}

#[test]
fn parses_browser_subcommands_and_timeout_headroom() {
    let list = parse_args(args(&["browser", "list", "--space", "sp-2", "--json"]))
        .expect("browser list");
    assert!(list.json);
    assert_eq!(
        list.action,
        Action::Request {
            method: METHOD_BROWSER_LIST,
            params: json!({ "spaceId": "sp-2" }),
            timeout_ms: None,
        }
    );

    let open = parse_args(args(&[
        "browser",
        "open",
        "https://example.org",
        "--space",
        "sp-1",
        "--no-focus",
        "--wait-ready-ms",
        "6000",
    ]))
    .expect("browser open");
    assert_eq!(
        open.action,
        Action::Request {
            method: METHOD_BROWSER_OPEN,
            params: json!({
                "url": "https://example.org",
                "spaceId": "sp-1",
                "focus": false,
                "waitReadyMs": 6000,
            }),
            timeout_ms: Some(11_000),
        }
    );

    let goto = parse_args(args(&[
        "browser",
        "goto",
        "https://docs.rs",
        "--tab",
        "7",
        "--subtab",
        "2",
    ]))
    .expect("browser goto");
    assert_eq!(
        goto.action,
        Action::Request {
            method: METHOD_BROWSER_GOTO,
            params: json!({ "url": "https://docs.rs", "tabId": 7, "subTabId": 2 }),
            timeout_ms: Some(15_000),
        }
    );

    for (sub, expected) in [
        ("back", "back"),
        ("forward", "forward"),
        ("reload", "reload"),
        ("stop", "stop"),
    ] {
        let nav = parse_args(args(&["browser", sub, "--tab", "3"])).expect("browser nav");
        assert_eq!(
            nav.action,
            Action::Request {
                method: METHOD_BROWSER_NAV,
                params: json!({ "tabId": 3, "subTabId": null, "action": expected }),
                timeout_ms: Some(15_000),
            }
        );
    }

    let snap = parse_args(args(&[
        "browser",
        "snapshot",
        "--max-elements",
        "50",
        "--max-text-bytes",
        "4096",
    ]))
    .expect("browser snapshot");
    assert_eq!(
        snap.action,
        Action::Request {
            method: METHOD_BROWSER_SNAPSHOT,
            params: json!({
                "tabId": null,
                "subTabId": null,
                "maxElements": 50,
                "maxTextBytes": 4096,
            }),
            timeout_ms: Some(15_000),
        }
    );

    let click = parse_args(args(&["browser", "click", "@e4"])).expect("browser click");
    assert_eq!(
        click.action,
        Action::Request {
            method: METHOD_BROWSER_CLICK,
            params: json!({ "target": "@e4", "tabId": null, "subTabId": null }),
            timeout_ms: Some(15_000),
        }
    );

    let fill = parse_args(args(&["browser", "fill", "@e2", "--", "-dash-val"]))
        .expect("browser fill with separator");
    assert_eq!(
        fill.action,
        Action::Request {
            method: METHOD_BROWSER_FILL,
            params: json!({
                "target": "@e2",
                "value": "-dash-val",
                "tabId": null,
                "subTabId": null,
            }),
            timeout_ms: Some(15_000),
        }
    );

    let typed = parse_args(args(&["browser", "type", "#search", "tetra", "--enter"]))
        .expect("browser type");
    assert_eq!(
        typed.action,
        Action::Request {
            method: METHOD_BROWSER_TYPE,
            params: json!({
                "target": "#search",
                "text": "tetra",
                "enter": true,
                "tabId": null,
                "subTabId": null,
            }),
            timeout_ms: Some(15_000),
        }
    );

    let sel = parse_args(args(&["browser", "select", "select#mode", "pro"]))
        .expect("browser select");
    assert_eq!(
        sel.action,
        Action::Request {
            method: METHOD_BROWSER_SELECT,
            params: json!({
                "target": "select#mode",
                "value": "pro",
                "tabId": null,
                "subTabId": null,
            }),
            timeout_ms: Some(15_000),
        }
    );

    let scroll = parse_args(args(&["browser", "scroll", "--delta-y", "-250"]))
        .expect("browser scroll");
    assert_eq!(
        scroll.action,
        Action::Request {
            method: METHOD_BROWSER_SCROLL,
            params: json!({
                "tabId": null,
                "subTabId": null,
                "to": null,
                "x": null,
                "y": null,
                "deltaX": null,
                "deltaY": -250.0,
            }),
            timeout_ms: Some(15_000),
        }
    );

    let eval = parse_args(args(&[
        "browser",
        "eval",
        "document.title",
        "--timeout-ms",
        "8000",
    ]))
    .expect("browser eval");
    assert_eq!(
        eval.action,
        Action::Request {
            method: METHOD_BROWSER_EVAL,
            params: json!({
                "script": "document.title",
                "tabId": null,
                "subTabId": null,
                "timeoutMs": 8000,
            }),
            timeout_ms: Some(13_000),
        }
    );

    let wait = parse_args(args(&[
        "browser",
        "wait",
        "--for",
        "selector",
        "--selector",
        ".ready",
        "--timeout-ms",
        "12000",
    ]))
    .expect("browser wait");
    assert_eq!(
        wait.action,
        Action::Request {
            method: METHOD_BROWSER_WAIT,
            params: json!({
                "tabId": null,
                "subTabId": null,
                "for": "selector",
                "selector": ".ready",
                "text": null,
                "url": null,
                "timeoutMs": 12000,
            }),
            timeout_ms: Some(17_000),
        }
    );

    let shot = parse_args(args(&[
        "browser",
        "screenshot",
        "--out",
        "/tmp/page.jpg",
        "--format",
        "jpeg",
        "--max-width",
        "1280",
        "--base64",
        "--tab",
        "4",
    ]))
    .expect("browser screenshot");
    assert_eq!(
        shot.action,
        Action::Request {
            method: METHOD_BROWSER_SCREENSHOT,
            params: json!({
                "tabId": 4,
                "subTabId": null,
                "out": "/tmp/page.jpg",
                "format": "jpeg",
                "maxWidth": 1280.0,
                "base64": true,
            }),
            timeout_ms: Some(15_000),
        }
    );

    let close =
        parse_args(args(&["browser", "close", "--tab", "4", "--subtab", "2"]))
            .expect("browser close");
    assert_eq!(
        close.action,
        Action::Request {
            method: METHOD_BROWSER_CLOSE,
            params: json!({ "tabId": 4, "subTabId": 2 }),
            timeout_ms: None,
        }
    );
}

#[test]
fn rejects_invalid_browser_arguments() {
    for bad in [
        &["browser", "open"][..],
        &["browser", "goto"],
        &["browser", "click"],
        &["browser", "fill", "@e1"],
        &["browser", "type", "@e1"],
        &["browser", "select", "@e1"],
        &["browser", "scroll"],
        &["browser", "scroll", "--to", "top", "--y", "10"],
        &["browser", "eval"],
        &["browser", "wait"],
        &["browser", "wait", "--for", "selector"],
        &["browser", "wait", "--for", "text"],
        &["browser", "wait", "--for", "url"],
        &["browser", "wait", "--for", "load", "--selector", ".x"],
        &["browser", "wait", "--for", "bogus"],
        &["browser", "screenshot", "--format", "gif"],
        &["browser", "screenshot", "--max-width", "0"],
        &["browser", "snapshot", "--max-elements", "0"],
        &["browser", "list", "--unknown"],
    ] {
        let err = parse_args(args(bad)).expect_err("expected usage error");
        assert_eq!(err.code, "usage", "unexpected error code for {bad:?}");
        assert_eq!(err.exit, EXIT_USAGE);
    }
    let bad_sub = parse_args(args(&["browser", "zoom"])).expect_err("bad browser subcommand");
    assert_eq!(bad_sub.code, "unsupported_command");
}

#[test]
fn parses_terminal_subcommands_and_timeout_headroom() {
    let list = parse_args(args(&["terminal", "list", "--space", "sp-1", "--json"]))
        .expect("terminal list");
    assert!(list.json);
    assert_eq!(
        list.action,
        Action::Request {
            method: METHOD_TERMINAL_LIST,
            params: json!({ "spaceId": "sp-1" }),
            timeout_ms: None,
        }
    );

    let create = parse_args(args(&[
        "terminal",
        "create",
        "--space",
        "sp-1",
        "--cwd",
        "/tmp",
        "--title",
        "worker-1",
        "--command",
        "claude",
        "--no-focus",
        "--wait-ready-ms",
        "4000",
    ]))
    .expect("terminal create");
    assert_eq!(
        create.action,
        Action::Request {
            method: METHOD_TERMINAL_CREATE,
            params: json!({
                "spaceId": "sp-1",
                "cwd": "/tmp",
                "title": "worker-1",
                "command": "claude",
                "focus": false,
                "waitReadyMs": 4000,
            }),
            timeout_ms: Some(14_000),
        }
    );

    let split = parse_args(args(&["terminal", "split", "3", "--direction", "down"]))
        .expect("terminal split");
    assert_eq!(
        split.action,
        Action::Request {
            method: METHOD_TERMINAL_SPLIT,
            params: json!({
                "paneId": 3,
                "direction": "down",
                "waitReadyMs": null,
            }),
            timeout_ms: None,
        }
    );

    let read = parse_args(args(&["terminal", "read", "5", "--lines", "400"])).expect("read");
    assert_eq!(
        read.action,
        Action::Request {
            method: METHOD_TERMINAL_READ,
            params: json!({ "paneId": 5, "lines": 400 }),
            timeout_ms: None,
        }
    );

    let send_pos = parse_args(args(&["terminal", "send", "5", "--enter", "--", "-la"]))
        .expect("send with option separator");
    assert_eq!(
        send_pos.action,
        Action::Request {
            method: METHOD_TERMINAL_SEND,
            params: json!({
                "paneId": 5,
                "text": "-la",
                "keys": null,
                "enter": true,
            }),
            timeout_ms: None,
        }
    );

    let send_keys =
        parse_args(args(&["terminal", "send", "5", "--keys", "ctrl-c"])).expect("send keys");
    assert_eq!(
        send_keys.action,
        Action::Request {
            method: METHOD_TERMINAL_SEND,
            params: json!({
                "paneId": 5,
                "text": null,
                "keys": "ctrl-c",
                "enter": false,
            }),
            timeout_ms: None,
        }
    );

    let wait_pat = parse_args(args(&[
        "terminal",
        "wait",
        "5",
        "--for",
        "pattern",
        "--pattern",
        "READY",
        "--timeout-ms",
        "12000",
        "--lines",
        "80",
    ]))
    .expect("wait pattern");
    assert_eq!(
        wait_pat.action,
        Action::Request {
            method: METHOD_TERMINAL_WAIT,
            params: json!({
                "paneId": 5,
                "for": "pattern",
                "pattern": "READY",
                "idleMs": null,
                "timeoutMs": 12000,
                "lines": 80,
            }),
            timeout_ms: Some(17_000),
        }
    );

    let wait_tui = parse_args(args(&[
        "terminal",
        "wait",
        "5",
        "--for",
        "tui-idle",
        "--idle-ms",
        "2000",
    ]))
    .expect("wait tui-idle");
    assert_eq!(
        wait_tui.action,
        Action::Request {
            method: METHOD_TERMINAL_WAIT,
            params: json!({
                "paneId": 5,
                "for": "tui-idle",
                "pattern": null,
                "idleMs": 2000,
                "timeoutMs": null,
                "lines": null,
            }),
            timeout_ms: Some(35_000),
        }
    );

    let close =
        parse_args(args(&["terminal", "close", "5", "--force"])).expect("terminal close");
    assert_eq!(
        close.action,
        Action::Request {
            method: METHOD_TERMINAL_CLOSE,
            params: json!({ "paneId": 5, "force": true }),
            timeout_ms: None,
        }
    );
}

#[test]
fn rejects_invalid_terminal_arguments() {
    for bad in [
        &["terminal", "read", "abc"][..],
        &["terminal", "read", "1", "--lines", "0"],
        &["terminal", "send", "1"],
        &["terminal", "send", "1", "hi", "--text", "there"],
        &["terminal", "send", "1", "--text", "hi", "--keys", "ctrl-c"],
        &["terminal", "wait", "1"],
        &["terminal", "wait", "1", "--for", "pattern"],
        &["terminal", "wait", "1", "--for", "idle", "--pattern", "x"],
        &["terminal", "wait", "1", "--for", "bogus"],
        &["terminal", "list", "--unknown"],
    ] {
        let err = parse_args(args(bad)).expect_err("expected usage error");
        assert_eq!(err.code, "usage", "unexpected error code for {bad:?}");
        assert_eq!(err.exit, EXIT_USAGE);
    }
    let bad_sub = parse_args(args(&["terminal", "nuke"])).expect_err("bad terminal subcommand");
    assert_eq!(bad_sub.code, "unsupported_command");
}

#[test]
fn help_is_the_default() {
    assert_eq!(
        parse_args(Vec::new()).expect("parse default").action,
        Action::Help
    );
    assert_eq!(
        parse_args(args(&["worktree", "--help"]))
            .expect("subcommand help")
            .action,
        Action::Help
    );
}

#[test]
fn request_ids_are_safe_ascii() {
    let id = request_id();
    assert!(id.bytes().all(|byte| byte.is_ascii_digit() || byte == b'-'));
}

#[test]
fn endpoint_validation_rejects_non_loopback_addresses() {
    assert!(parse_loopback_address("127.0.0.1:4312").is_ok());
    assert!(parse_loopback_address("[::1]:4312").is_ok());
    let error = parse_loopback_address("192.0.2.1:4312").expect_err("reject remote endpoint");
    assert_eq!(error.code, "invalid_endpoint");
}

#[test]
fn endpoint_validation_requires_a_full_random_token() {
    let descriptor = ControlDescriptor {
        protocol: PROTOCOL_VERSION,
        address: "127.0.0.1:4312".into(),
        token: "short".into(),
        pid: 1,
        app_version: "test".into(),
    };
    let Err(error) = validate_endpoint(descriptor, false) else {
        panic!("accepted invalid token");
    };
    assert_eq!(error.code, "invalid_endpoint");
}

#[test]
fn endpoint_validation_rejects_a_stale_descriptor_process() {
    let descriptor = ControlDescriptor {
        protocol: PROTOCOL_VERSION,
        address: "127.0.0.1:4312".into(),
        token: "a".repeat(64),
        pid: u32::MAX,
        app_version: "test".into(),
    };
    let Err(error) = validate_endpoint(descriptor, true) else {
        panic!("accepted stale process");
    };
    assert_eq!(error.code, "invalid_endpoint");
    assert!(process_is_alive(std::process::id()));
}

#[test]
fn endpoint_validation_rejects_a_protocol_mismatch() {
    let descriptor = ControlDescriptor {
        protocol: PROTOCOL_VERSION + 1,
        address: "127.0.0.1:4312".into(),
        token: "a".repeat(64),
        pid: 1,
        app_version: "test".into(),
    };
    let Err(error) = validate_endpoint(descriptor, false) else {
        panic!("accepted foreign protocol");
    };
    assert_eq!(error.code, "unsupported_protocol");
}

#[test]
fn loopback_parsing_rejects_hostnames_and_remote_hosts() {
    let error = parse_loopback_address("localhost:4312").expect_err("reject hostname");
    assert_eq!(error.code, "invalid_endpoint");
    let error = parse_loopback_address("127.0.0.1").expect_err("reject missing port");
    assert_eq!(error.code, "invalid_endpoint");
}

#[test]
fn protocol_framing_accepts_large_responses_under_one_mib() {
    let request = ControlRequest {
        protocol: PROTOCOL_VERSION,
        id: "large-test".into(),
        token: "test-token".into(),
        method: METHOD_WORKTREE_LIST.into(),
        params: json!({}),
        caller: CallerContext::default(),
        timeout_ms: None,
    };
    let payload = "x".repeat(128 * 1024);
    let response = ControlResponse::success(request.id.clone(), json!({ "data": payload }));
    let mut bytes = serde_json::to_vec(&response).expect("encode large response");
    bytes.push(b'\n');
    let parsed = read_response(&mut Cursor::new(bytes), &request).expect("accept 128KiB response");
    assert_eq!(parsed.id, "large-test");
}

#[test]
fn protocol_framing_rejects_oversized_responses() {
    let request = ControlRequest {
        protocol: PROTOCOL_VERSION,
        id: "size-test".into(),
        token: "test-token".into(),
        method: METHOD_PING.into(),
        params: json!({}),
        caller: CallerContext::default(),
        timeout_ms: None,
    };
    let bytes = vec![b'x'; MAX_RESPONSE_BYTES + 1];
    let error = read_response(&mut Cursor::new(bytes), &request).expect_err("reject response");
    assert_eq!(error.code, "message_too_large");
}

#[test]
fn protocol_framing_accepts_server_errors_without_a_parsed_request_id() {
    let request = ControlRequest {
        protocol: PROTOCOL_VERSION,
        id: "busy-test".into(),
        token: "test-token".into(),
        method: METHOD_PING.into(),
        params: json!({}),
        caller: CallerContext::default(),
        timeout_ms: None,
    };
    let response = ControlResponse::failure(SERVER_RESPONSE_ID, "server_busy", "busy");
    let mut bytes = serde_json::to_vec(&response).expect("encode response");
    bytes.push(b'\n');
    let response = read_response(&mut Cursor::new(bytes), &request).expect("read response");
    assert!(!response.ok);
}

#[test]
fn loopback_send_request_round_trips_timeout_and_structured_result() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap().to_string();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut line)
            .expect("read request");
        let req: ControlRequest = serde_json::from_str(&line).expect("decode request");
        assert_eq!(req.method, METHOD_PROJECT_LIST);
        assert_eq!(req.timeout_ms, Some(15_000));
        let resp = ControlResponse::success(
            req.id,
            json!({ "projects": [{ "id": "p1", "name": "tetra" }], "cloneDir": "/tmp" }),
        );
        let mut bytes = serde_json::to_vec(&resp).expect("encode");
        bytes.push(b'\n');
        stream.write_all(&bytes).expect("write response");
    });

    let request = ControlRequest {
        protocol: PROTOCOL_VERSION,
        id: "loopback-1".into(),
        token: "a".repeat(64),
        method: METHOD_PROJECT_LIST.into(),
        params: json!({}),
        caller: CallerContext { pane_id: Some(2) },
        timeout_ms: Some(15_000),
    };
    let response = send_request(
        &addr,
        &request,
        Timeouts {
            connect: CONNECT_TIMEOUT,
            io: Duration::from_secs(20),
        },
    )
    .expect("loopback response");
    server.join().expect("join server");
    assert!(response.ok);
    assert_eq!(response.id, "loopback-1");
    assert_eq!(response.result.unwrap()["projects"][0]["id"], "p1");
}

#[test]
fn orch_parses_run_and_task_subcommands_with_both_aliases() {
    use terax_control_protocol::{
        METHOD_ORCH_RUN_CLOSE, METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST,
        METHOD_ORCH_RUN_SHOW, METHOD_ORCH_TASK_CREATE, METHOD_ORCH_TASK_LIST,
        METHOD_ORCH_TASK_UPDATE,
    };

    let run_create =
        parse_args(args(&["orchestration", "run-create", "--objective", "Ship 4G", "--json"]))
            .expect("run-create");
    assert!(run_create.json);
    assert_eq!(
        run_create.action,
        Action::Request {
            method: METHOD_ORCH_RUN_CREATE,
            params: json!({ "objective": "Ship 4G" }),
            timeout_ms: None,
        }
    );

    let run_list = parse_args(args(&["orch", "run-list", "--status", "open"])).expect("run-list");
    assert_eq!(
        run_list.action,
        Action::Request {
            method: METHOD_ORCH_RUN_LIST,
            params: json!({ "status": "open" }),
            timeout_ms: None,
        }
    );

    let run_show = parse_args(args(&["orch", "run-show", "--run", "run_1"])).expect("run-show");
    assert_eq!(
        run_show.action,
        Action::Request {
            method: METHOD_ORCH_RUN_SHOW,
            params: json!({ "runId": "run_1" }),
            timeout_ms: None,
        }
    );

    let run_close = parse_args(args(&["orch", "run-close", "--run", "run_1"])).expect("run-close");
    assert_eq!(
        run_close.action,
        Action::Request {
            method: METHOD_ORCH_RUN_CLOSE,
            params: json!({ "runId": "run_1" }),
            timeout_ms: None,
        }
    );

    let task_create = parse_args(args(&[
        "orch",
        "task-create",
        "--run",
        "run_1",
        "--title",
        "Build CLI",
        "--spec",
        "Implement orch subcommands",
        "--deps",
        "task_1, task_2",
        "--deps",
        "task_2,task_3",
    ]))
    .expect("task-create");
    assert_eq!(
        task_create.action,
        Action::Request {
            method: METHOD_ORCH_TASK_CREATE,
            params: json!({
                "runId": "run_1",
                "title": "Build CLI",
                "spec": "Implement orch subcommands",
                "deps": ["task_1", "task_2", "task_3"],
            }),
            timeout_ms: None,
        }
    );

    let task_list =
        parse_args(args(&["orch", "task-list", "--run", "run_1", "--status", "pending"]))
            .expect("task-list");
    assert_eq!(
        task_list.action,
        Action::Request {
            method: METHOD_ORCH_TASK_LIST,
            params: json!({ "runId": "run_1", "status": "pending" }),
            timeout_ms: None,
        }
    );

    let task_update = parse_args(args(&[
        "orch",
        "task-update",
        "--task",
        "task_1",
        "--status",
        "completed",
        "--note",
        "done",
    ]))
    .expect("task-update");
    assert_eq!(
        task_update.action,
        Action::Request {
            method: METHOD_ORCH_TASK_UPDATE,
            params: json!({
                "taskId": "task_1",
                "status": "completed",
                "note": "done",
            }),
            timeout_ms: None,
        }
    );
}

#[test]
fn orch_parses_worker_lifecycle_subcommands_and_timeouts() {
    use terax_control_protocol::{
        METHOD_ORCH_WORKER_LIST, METHOD_ORCH_WORKER_READ, METHOD_ORCH_WORKER_RELEASE,
        METHOD_ORCH_WORKER_SHOW, METHOD_ORCH_WORKER_START, METHOD_ORCH_WORKER_STOP,
    };

    let start_wt = parse_args(args(&[
        "orch",
        "worker-start",
        "--run",
        "run_1",
        "--spec",
        "Write parser",
        "--title",
        "Parser",
        "--worktree",
        "new:feat-parser",
        "--project",
        "tetra",
        "--base",
        "main",
        "--agent",
        "claude",
        "--no-focus",
        "--wait-ready-ms",
        "5000",
    ]))
    .expect("worker-start new worktree");
    assert_eq!(
        start_wt.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_START,
            params: json!({
                "runId": "run_1",
                "spec": "Write parser",
                "taskId": Value::Null,
                "title": "Parser",
                "worktree": "new:feat-parser",
                "project": "tetra",
                "base": "main",
                "spaceId": Value::Null,
                "agent": "claude",
                "command": Value::Null,
                "focus": false,
                "waitReadyMs": 5000,
            }),
            timeout_ms: Some(65_000),
        }
    );

    let start_task = parse_args(args(&[
        "orch",
        "worker-start",
        "--task",
        "task_1",
        "--worktree",
        "current",
        "--space",
        "sp-2",
        "--command",
        "zsh -lc true",
    ]))
    .expect("worker-start task");
    assert_eq!(
        start_task.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_START,
            params: json!({
                "runId": Value::Null,
                "spec": Value::Null,
                "taskId": "task_1",
                "title": Value::Null,
                "worktree": "current",
                "project": Value::Null,
                "base": Value::Null,
                "spaceId": "sp-2",
                "agent": Value::Null,
                "command": "zsh -lc true",
                "focus": true,
                "waitReadyMs": Value::Null,
            }),
            timeout_ms: Some(23_000),
        }
    );

    let list = parse_args(args(&["orch", "worker-list", "--run", "run_1"])).expect("worker-list");
    assert_eq!(
        list.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_LIST,
            params: json!({ "runId": "run_1" }),
            timeout_ms: None,
        }
    );

    let show =
        parse_args(args(&["orch", "worker-show", "--dispatch", "dsp_1"])).expect("worker-show");
    assert_eq!(
        show.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_SHOW,
            params: json!({ "dispatchId": "dsp_1" }),
            timeout_ms: None,
        }
    );

    let read = parse_args(args(&[
        "orch",
        "worker-read",
        "--dispatch",
        "dsp_1",
        "--lines",
        "120",
    ]))
    .expect("worker-read");
    assert_eq!(
        read.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_READ,
            params: json!({ "dispatchId": "dsp_1", "lines": 120 }),
            timeout_ms: None,
        }
    );

    let stop = parse_args(args(&[
        "orch",
        "worker-stop",
        "--dispatch",
        "dsp_1",
        "--reason",
        "superseded",
    ]))
    .expect("worker-stop");
    assert_eq!(
        stop.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_STOP,
            params: json!({ "dispatchId": "dsp_1", "reason": "superseded" }),
            timeout_ms: Some(15_000),
        }
    );

    let release = parse_args(args(&["orch", "worker-release", "--dispatch", "dsp_1"]))
        .expect("worker-release");
    assert_eq!(
        release.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_RELEASE,
            params: json!({ "dispatchId": "dsp_1" }),
            timeout_ms: Some(15_000),
        }
    );
}

#[test]
fn orch_parses_messaging_and_completion_subcommands() {
    use terax_control_protocol::{
        METHOD_ORCH_MESSAGE_CHECK, METHOD_ORCH_MESSAGE_REPLY, METHOD_ORCH_MESSAGE_SEND,
        METHOD_ORCH_WORKER_DONE,
    };

    let send = parse_args(args(&[
        "orch",
        "send",
        "--run",
        "run_1",
        "--to",
        "dsp_1",
        "--type",
        "note",
        "--body",
        "Rebase first",
        "--reply-to",
        "msg_0",
    ]))
    .expect("send");
    assert_eq!(
        send.action,
        Action::Request {
            method: METHOD_ORCH_MESSAGE_SEND,
            params: json!({
                "runId": "run_1",
                "to": "dsp_1",
                "type": "note",
                "body": "Rebase first",
                "replyTo": "msg_0",
            }),
            timeout_ms: None,
        }
    );

    let check_now = parse_args(args(&[
        "orch",
        "check",
        "--ack",
        "del_1",
        "--types",
        "question,worker_done",
        "--run",
        "run_1",
    ]))
    .expect("check now");
    assert_eq!(
        check_now.action,
        Action::Request {
            method: METHOD_ORCH_MESSAGE_CHECK,
            params: json!({
                "runId": "run_1",
                "dispatchId": Value::Null,
                "ack": "del_1",
                "types": ["question", "worker_done"],
                "wait": false,
            }),
            timeout_ms: None,
        }
    );

    let check_wait = parse_args(args(&[
        "orch",
        "check",
        "--wait",
        "--types",
        "worker_done",
        "--timeout-ms",
        "600000",
        "--ack",
        "del_1",
        "--dispatch",
        "dsp_1",
    ]))
    .expect("check wait");
    assert_eq!(
        check_wait.action,
        Action::OrchWait(orch::OrchWaitAction::Check {
            run_id: None,
            dispatch_id: Some("dsp_1".into()),
            ack: Some("del_1".into()),
            types: vec!["worker_done".into()],
            total_timeout_ms: 600_000,
        })
    );

    let ask_body = parse_args(args(&[
        "orch",
        "ask",
        "--body",
        "Keep API backwards-compatible?",
        "--timeout-ms",
        "1200000",
    ]))
    .expect("ask body");
    assert_eq!(
        ask_body.action,
        Action::OrchWait(orch::OrchWaitAction::Ask {
            run_id: None,
            dispatch_id: None,
            body: Some("Keep API backwards-compatible?".into()),
            resume_message_id: None,
            total_timeout_ms: 1_200_000,
        })
    );

    let ask_resume = parse_args(args(&[
        "orch",
        "ask",
        "--resume",
        "msg_q1",
        "--dispatch",
        "dsp_1",
    ]))
    .expect("ask resume");
    assert_eq!(
        ask_resume.action,
        Action::OrchWait(orch::OrchWaitAction::Ask {
            run_id: None,
            dispatch_id: Some("dsp_1".into()),
            body: None,
            resume_message_id: Some("msg_q1".into()),
            total_timeout_ms: 30_000,
        })
    );

    let reply = parse_args(args(&[
        "orch",
        "reply",
        "--id",
        "msg_q1",
        "--body",
        "Yes, keep compatibility",
    ]))
    .expect("reply");
    assert_eq!(
        reply.action,
        Action::Request {
            method: METHOD_ORCH_MESSAGE_REPLY,
            params: json!({
                "messageId": "msg_q1",
                "body": "Yes, keep compatibility",
            }),
            timeout_ms: None,
        }
    );

    let done = parse_args(args(&[
        "orch",
        "worker-done",
        "--task",
        "task_1",
        "--dispatch",
        "dsp_1",
        "--outcome",
        "succeeded",
        "--summary",
        "Added CLI and tests.",
        "--files-modified",
        "src/lib.rs, src/orch.rs",
        "--files-modified",
        "src/orch.rs",
        "--report-path",
        "docs/report.md",
    ]))
    .expect("worker-done");
    assert_eq!(
        done.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_DONE,
            params: json!({
                "taskId": "task_1",
                "dispatchId": "dsp_1",
                "outcome": "succeeded",
                "summary": "Added CLI and tests.",
                "filesModified": ["src/lib.rs", "src/orch.rs"],
                "reportPath": "docs/report.md",
            }),
            timeout_ms: None,
        }
    );
}

#[test]
fn orch_parses_gate_subcommands_and_options() {
    use terax_control_protocol::{
        METHOD_ORCH_GATE_CREATE, METHOD_ORCH_GATE_LIST, METHOD_ORCH_GATE_RESOLVE,
        METHOD_ORCH_GATE_WAIT,
    };

    let create_csv = parse_args(args(&[
        "orch",
        "gate-create",
        "--run",
        "run_1",
        "--task",
        "task_1",
        "--question",
        "Select mode",
        "--options",
        " strict , compat ",
        "--options",
        "canary",
    ]))
    .expect("gate-create csv");
    assert_eq!(
        create_csv.action,
        Action::Request {
            method: METHOD_ORCH_GATE_CREATE,
            params: json!({
                "runId": "run_1",
                "taskId": "task_1",
                "stage": "pre_dispatch",
                "question": "Select mode",
                "options": ["strict", "compat", "canary"],
            }),
            timeout_ms: None,
        }
    );

    let create_json = parse_args(args(&[
        "orch",
        "gate-create",
        "--task",
        "task_1",
        "--stage",
        "post_completion",
        "--question",
        "Deploy?",
        "--options",
        r#"["ship", "hold"]"#,
    ]))
    .expect("gate-create json");
    assert_eq!(
        create_json.action,
        Action::Request {
            method: METHOD_ORCH_GATE_CREATE,
            params: json!({
                "runId": Value::Null,
                "taskId": "task_1",
                "stage": "post_completion",
                "question": "Deploy?",
                "options": ["ship", "hold"],
            }),
            timeout_ms: None,
        }
    );

    let create_empty_json = parse_args(args(&[
        "orch",
        "gate-create",
        "--task",
        "task_1",
        "--question",
        "Free-form?",
        "--options",
        "[]",
    ]))
    .expect("gate-create empty json array");
    assert_eq!(
        create_empty_json.action,
        Action::Request {
            method: METHOD_ORCH_GATE_CREATE,
            params: json!({
                "runId": Value::Null,
                "taskId": "task_1",
                "stage": "pre_dispatch",
                "question": "Free-form?",
                "options": [],
            }),
            timeout_ms: None,
        }
    );

    let list = parse_args(args(&[
        "orch",
        "gate-list",
        "--run",
        "run_1",
        "--task",
        "task_1",
        "--status",
        "pending",
    ]))
    .expect("gate-list");
    assert_eq!(
        list.action,
        Action::Request {
            method: METHOD_ORCH_GATE_LIST,
            params: json!({
                "runId": "run_1",
                "taskId": "task_1",
                "status": "pending",
            }),
            timeout_ms: None,
        }
    );

    let resolve_default = parse_args(args(&[
        "orch",
        "gate-resolve",
        "--gate",
        "gate_1",
        "--resolution",
        "strict",
    ]))
    .expect("gate-resolve default");
    assert_eq!(
        resolve_default.action,
        Action::Request {
            method: METHOD_ORCH_GATE_RESOLVE,
            params: json!({
                "gateId": "gate_1",
                "outcome": "approved",
                "resolution": "strict",
            }),
            timeout_ms: None,
        }
    );

    let resolve_status_alias = parse_args(args(&[
        "orch",
        "gate-resolve",
        "--gate",
        "gate_1",
        "--status",
        "cancelled",
        "--resolution",
        "waived",
    ]))
    .expect("gate-resolve status alias");
    assert_eq!(
        resolve_status_alias.action,
        Action::Request {
            method: METHOD_ORCH_GATE_RESOLVE,
            params: json!({
                "gateId": "gate_1",
                "outcome": "cancelled",
                "resolution": "waived",
            }),
            timeout_ms: None,
        }
    );

    let wait_default = parse_args(args(&["orch", "gate-wait", "--gate", "gate_1"]))
        .expect("gate-wait default");
    assert_eq!(
        wait_default.action,
        Action::OrchWait(orch::OrchWaitAction::GateWait {
            gate_id: "gate_1".into(),
            total_timeout_ms: 30_000,
        })
    );

    let wait_custom = parse_args(args(&[
        "orch",
        "gate-wait",
        "--gate",
        "gate_1",
        "--timeout-ms",
        "600000",
    ]))
    .expect("gate-wait custom");
    assert_eq!(
        wait_custom.action,
        Action::OrchWait(orch::OrchWaitAction::GateWait {
            gate_id: "gate_1".into(),
            total_timeout_ms: 600_000,
        })
    );

    let nowait = parse_args(args(&["orch", "gate-wait", "--gate", "gate_1", "--no-wait"]))
        .expect("gate-wait --no-wait");
    assert_eq!(
        nowait.action,
        Action::Request {
            method: METHOD_ORCH_GATE_WAIT,
            params: json!({
                "gateId": "gate_1",
                "wait": false,
            }),
            timeout_ms: None,
        }
    );
}

#[test]
fn orch_rejects_invalid_combinations_and_bounds() {
    let cases: Vec<(&[&str], &str)> = vec![
        (&["orch", "nope"], "unsupported_command"),
        (&["orch", "worker-start", "--agent", "claude"], "usage"),
        (
            &["orch", "worker-start", "--spec", "a", "--task", "t1", "--agent", "claude"],
            "usage",
        ),
        (
            &["orch", "worker-start", "--task", "t1", "--title", "x", "--agent", "claude"],
            "usage",
        ),
        (&["orch", "worker-start", "--spec", "a"], "usage"),
        (
            &[
                "orch",
                "worker-start",
                "--spec",
                "a",
                "--agent",
                "claude",
                "--command",
                "zsh",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "worker-start",
                "--spec",
                "a",
                "--agent",
                "claude",
                "--worktree",
                "new:foo",
                "--space",
                "sp-1",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "worker-start",
                "--spec",
                "a",
                "--agent",
                "claude",
                "--worktree",
                "bogus",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "worker-start",
                "--spec",
                "a",
                "--agent",
                "claude",
                "--wait-ready-ms",
                "30001",
            ],
            "usage",
        ),
        (&["orch", "check", "--timeout-ms", "1000"], "usage"),
        (&["orch", "check", "--wait", "--timeout-ms", "0"], "usage"),
        (&["orch", "check", "--wait", "--timeout-ms", "3600001"], "usage"),
        (&["orch", "check", "--types", "bad_type"], "usage"),
        (&["orch", "ask"], "usage"),
        (&["orch", "ask", "--body", "hi", "--resume", "m1"], "usage"),
        (&["orch", "ask", "--body", "hi", "--timeout-ms", "3600001"], "usage"),
        (
            &[
                "orch",
                "worker-done",
                "--task",
                "t1",
                "--dispatch",
                "d1",
                "--outcome",
                "pending",
                "--summary",
                "no",
            ],
            "usage",
        ),
        (&["orch", "worker-read", "--dispatch", "d1", "--lines", "0"], "usage"),
        (&["orch", "worker-read", "--dispatch", "d1", "--lines", "2001"], "usage"),
        (&["orch", "gate-create", "--task", "t1"], "usage"),
        (&["orch", "gate-create", "--question", "Q?"], "usage"),
        (
            &[
                "orch",
                "gate-create",
                "--task",
                "t1",
                "--question",
                "Q?",
                "--stage",
                "mid",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "gate-create",
                "--task",
                "t1",
                "--question",
                "Q?",
                "--options",
                " , ",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "gate-create",
                "--task",
                "t1",
                "--question",
                "Q?",
                "--options",
                "[bad",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "gate-create",
                "--task",
                "t1",
                "--question",
                "Q?",
                "--options",
                r#"["ok", ""]"#,
            ],
            "usage",
        ),
        (&["orch", "gate-list", "--status", "bogus"], "usage"),
        (&["orch", "gate-resolve", "--gate", "g1"], "usage"),
        (&["orch", "gate-resolve", "--resolution", "yes"], "usage"),
        (
            &[
                "orch",
                "gate-resolve",
                "--gate",
                "g1",
                "--outcome",
                "pending",
                "--resolution",
                "no",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "gate-resolve",
                "--gate",
                "g1",
                "--outcome",
                "approved",
                "--status",
                "rejected",
                "--resolution",
                "conflict",
            ],
            "usage",
        ),
        (&["orch", "gate-wait"], "usage"),
        (&["orch", "gate-wait", "--gate", "g1", "--timeout-ms", "0"], "usage"),
        (
            &[
                "orch",
                "gate-wait",
                "--gate",
                "g1",
                "--timeout-ms",
                "3600001",
            ],
            "usage",
        ),
        (
            &[
                "orch",
                "gate-wait",
                "--gate",
                "g1",
                "--no-wait",
                "--timeout-ms",
                "1000",
            ],
            "usage",
        ),
    ];

    for (argv, expected_code) in cases {
        let err = parse_args(args(argv)).expect_err(&format!("should fail: {argv:?}"));
        assert_eq!(err.code, expected_code, "argv={argv:?}");
        assert_eq!(err.exit, EXIT_USAGE, "argv={argv:?}");
    }
}

fn spawn_mock_orch_server(
    responses: Vec<Box<dyn FnOnce(ControlRequest) -> ControlResponse + Send>>,
) -> (String, thread::JoinHandle<Vec<ControlRequest>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock orch listener");
    let addr = listener.local_addr().expect("mock local_addr").to_string();
    let handle = thread::spawn(move || {
        let mut received = Vec::with_capacity(responses.len());
        for handler in responses {
            let (mut stream, _) = listener.accept().expect("accept client");
            let mut line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut line)
                .expect("read control request");
            let req: ControlRequest = serde_json::from_str(&line).expect("parse control request");
            let resp = handler(req.clone());
            received.push(req);
            let mut bytes = serde_json::to_vec(&resp).expect("encode response");
            bytes.push(b'\n');
            stream.write_all(&bytes).expect("write response");
        }
        received
    });
    (addr, handle)
}

fn mock_descriptor(addr: String) -> ControlDescriptor {
    ControlDescriptor {
        protocol: PROTOCOL_VERSION,
        address: addr,
        token: "b".repeat(64),
        pid: std::process::id(),
        app_version: "test".into(),
    }
}

#[test]
fn orch_check_wait_slices_and_sends_ack_only_once() {
    use terax_control_protocol::METHOD_ORCH_MESSAGE_CHECK;

    let (addr, server) = spawn_mock_orch_server(vec![
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_MESSAGE_CHECK);
            assert_eq!(req.caller.pane_id, Some(4));
            assert_eq!(req.params["ack"], "del_1");
            assert_eq!(req.params["wait"], true);
            assert_eq!(req.params["timeoutMs"], 25);
            ControlResponse::success(
                req.id,
                json!({ "deliveryId": Value::Null, "messages": [], "timedOut": true }),
            )
        }),
        Box::new(|req| {
            assert!(req.params["ack"].is_null());
            assert_eq!(req.params["wait"], true);
            assert_eq!(req.params["timeoutMs"], 25);
            ControlResponse::success(
                req.id,
                json!({ "deliveryId": Value::Null, "messages": [], "timedOut": true }),
            )
        }),
        Box::new(|req| {
            assert!(req.params["ack"].is_null());
            assert_eq!(req.params["types"], json!(["worker_done"]));
            ControlResponse::success(
                req.id,
                json!({
                    "deliveryId": "del_2",
                    "messages": [{ "id": "msg_1", "msgType": "worker_done", "body": "ok" }],
                    "timedOut": false
                }),
            )
        }),
    ]);

    let descriptor = mock_descriptor(addr);
    let action = orch::OrchWaitAction::Check {
        run_id: Some("run_1".into()),
        dispatch_id: None,
        ack: Some("del_1".into()),
        types: vec!["worker_done".into()],
        total_timeout_ms: 75,
    };

    let (_id, method, result) =
        orch::run_orch_wait(&action, &descriptor, Some(4), 25).expect("sliced check succeeds");
    let requests = server.join().expect("join mock server");
    assert_eq!(requests.len(), 3);
    assert_eq!(method, METHOD_ORCH_MESSAGE_CHECK);
    assert_eq!(result["deliveryId"], "del_2");
    assert_eq!(result["messages"][0]["id"], "msg_1");
}

#[test]
fn orch_ask_slices_and_preserves_resume_message_id() {
    use terax_control_protocol::METHOD_ORCH_MESSAGE_ASK;

    let (addr, server) = spawn_mock_orch_server(vec![
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_MESSAGE_ASK);
            assert_eq!(req.params["body"], "Proceed?");
            assert!(req.params["resumeMessageId"].is_null());
            assert_eq!(req.params["timeoutMs"], 25);
            ControlResponse::success(
                req.id,
                json!({ "status": "pending", "messageId": "msg_q1", "reply": Value::Null }),
            )
        }),
        Box::new(|req| {
            assert!(req.params["body"].is_null());
            assert_eq!(req.params["resumeMessageId"], "msg_q1");
            assert_eq!(req.params["timeoutMs"], 25);
            ControlResponse::success(
                req.id,
                json!({ "status": "pending", "messageId": "msg_q1", "reply": Value::Null }),
            )
        }),
        Box::new(|req| {
            assert!(req.params["body"].is_null());
            assert_eq!(req.params["resumeMessageId"], "msg_q1");
            ControlResponse::success(
                req.id,
                json!({
                    "status": "answered",
                    "messageId": "msg_q1",
                    "reply": { "id": "msg_r1", "senderRole": "coordinator", "body": "Yes" }
                }),
            )
        }),
    ]);

    let descriptor = mock_descriptor(addr);
    let action = orch::OrchWaitAction::Ask {
        run_id: None,
        dispatch_id: Some("dsp_1".into()),
        body: Some("Proceed?".into()),
        resume_message_id: None,
        total_timeout_ms: 75,
    };

    let (_id, method, result) =
        orch::run_orch_wait(&action, &descriptor, Some(7), 25).expect("sliced ask succeeds");
    let requests = server.join().expect("join mock server");
    assert_eq!(requests.len(), 3);
    assert_eq!(method, METHOD_ORCH_MESSAGE_ASK);
    assert_eq!(result["status"], "answered");
    assert_eq!(result["reply"]["body"], "Yes");
}

#[test]
fn orch_wait_stops_at_total_timeout_and_propagates_server_errors() {
    use terax_control_protocol::{METHOD_ORCH_MESSAGE_ASK, METHOD_ORCH_MESSAGE_CHECK};

    let (addr, server) = spawn_mock_orch_server(vec![
        Box::new(|req| {
            ControlResponse::success(
                req.id,
                json!({ "deliveryId": Value::Null, "messages": [], "timedOut": true }),
            )
        }),
        Box::new(|req| {
            ControlResponse::success(
                req.id,
                json!({ "deliveryId": Value::Null, "messages": [], "timedOut": true }),
            )
        }),
    ]);
    let descriptor = mock_descriptor(addr);
    let action = orch::OrchWaitAction::Check {
        run_id: Some("run_1".into()),
        dispatch_id: None,
        ack: None,
        types: vec![],
        total_timeout_ms: 50,
    };
    let (_id, method, result) =
        orch::run_orch_wait(&action, &descriptor, None, 25).expect("timeout returns cleanly");
    assert_eq!(server.join().unwrap().len(), 2);
    assert_eq!(method, METHOD_ORCH_MESSAGE_CHECK);
    assert_eq!(result["timedOut"], true);

    let (addr_err, server_err) = spawn_mock_orch_server(vec![Box::new(|req| {
        ControlResponse::failure(req.id, "too_many_waiters", "waiter limit reached")
    })]);
    let descriptor_err = mock_descriptor(addr_err);
    let ask_action = orch::OrchWaitAction::Ask {
        run_id: None,
        dispatch_id: Some("dsp_1".into()),
        body: Some("blocked?".into()),
        resume_message_id: None,
        total_timeout_ms: 75,
    };
    let err = orch::run_orch_wait(&ask_action, &descriptor_err, None, 25)
        .expect_err("server error must abort wait immediately");
    assert_eq!(server_err.join().unwrap().len(), 1);
    assert_eq!(err.code, "too_many_waiters");
    assert_eq!(err.exit, EXIT_REQUEST);

    let (addr_pending, server_pending) = spawn_mock_orch_server(vec![
        Box::new(|req| {
            assert_eq!(req.params["body"], "blocked?");
            assert!(req.params["resumeMessageId"].is_null());
            ControlResponse::success(
                req.id,
                json!({ "status": "pending", "messageId": "msg_q9", "reply": Value::Null }),
            )
        }),
        Box::new(|req| {
            assert!(req.params["body"].is_null());
            assert_eq!(req.params["resumeMessageId"], "msg_q9");
            ControlResponse::success(
                req.id,
                json!({ "status": "pending", "messageId": "msg_q9", "reply": Value::Null }),
            )
        }),
    ]);
    let descriptor_pending = mock_descriptor(addr_pending);
    let ask_pending_action = orch::OrchWaitAction::Ask {
        run_id: None,
        dispatch_id: Some("dsp_1".into()),
        body: Some("blocked?".into()),
        resume_message_id: None,
        total_timeout_ms: 50,
    };
    let (_id, method, res_pending) = orch::run_orch_wait(&ask_pending_action, &descriptor_pending, None, 25)
        .expect("pending returns");
    assert_eq!(server_pending.join().unwrap().len(), 2);
    assert_eq!(method, METHOD_ORCH_MESSAGE_ASK);
    assert_eq!(res_pending["status"], "pending");
    assert_eq!(res_pending["messageId"], "msg_q9");
}

#[test]
fn orch_gate_wait_slices_and_aborts_on_server_error() {
    use terax_control_protocol::METHOD_ORCH_GATE_WAIT;

    let (addr, server) = spawn_mock_orch_server(vec![
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_GATE_WAIT);
            assert_eq!(req.params["gateId"], "gate_1");
            assert_eq!(req.params["wait"], true);
            assert_eq!(req.params["timeoutMs"], 25);
            ControlResponse::success(
                req.id,
                json!({
                    "gate": { "id": "gate_1", "status": "pending", "stage": "pre_dispatch" },
                    "timedOut": true
                }),
            )
        }),
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_GATE_WAIT);
            assert_eq!(req.params["gateId"], "gate_1");
            assert_eq!(req.params["wait"], true);
            ControlResponse::success(
                req.id,
                json!({
                    "gate": {
                        "id": "gate_1",
                        "status": "approved",
                        "stage": "pre_dispatch",
                        "resolution": "strict"
                    },
                    "timedOut": false
                }),
            )
        }),
    ]);

    let descriptor = mock_descriptor(addr);
    let action = orch::OrchWaitAction::GateWait {
        gate_id: "gate_1".into(),
        total_timeout_ms: 50,
    };
    let (_id, method, result) =
        orch::run_orch_wait(&action, &descriptor, Some(5), 25).expect("sliced gate-wait succeeds");
    assert_eq!(server.join().unwrap().len(), 2);
    assert_eq!(method, METHOD_ORCH_GATE_WAIT);
    assert_eq!(result["gate"]["status"], "approved");
    assert_eq!(result["gate"]["resolution"], "strict");
    assert_eq!(result["timedOut"], false);

    let (addr_err, server_err) = spawn_mock_orch_server(vec![Box::new(|req| {
        ControlResponse::failure(req.id, "run_closed", "run closed while gate pending")
    })]);
    let descriptor_err = mock_descriptor(addr_err);
    let err = orch::run_orch_wait(&action, &descriptor_err, Some(5), 25)
        .expect_err("run_closed aborts gate-wait immediately");
    assert_eq!(server_err.join().unwrap().len(), 1);
    assert_eq!(err.code, "run_closed");
    assert_eq!(err.exit, EXIT_REQUEST);

    // Multi-slice budget exhaustion returns Ok with timedOut=true and status="pending".
    let (addr_to, server_to) = spawn_mock_orch_server(vec![
        Box::new(|req| {
            ControlResponse::success(
                req.id,
                json!({ "gate": { "id": "gate_1", "status": "pending", "stage": "pre_dispatch" }, "timedOut": true }),
            )
        }),
        Box::new(|req| {
            ControlResponse::success(
                req.id,
                json!({ "gate": { "id": "gate_1", "status": "pending", "stage": "pre_dispatch" }, "timedOut": true }),
            )
        }),
    ]);
    let descriptor_to = mock_descriptor(addr_to);
    let (_id, _method, timed_res) =
        orch::run_orch_wait(&action, &descriptor_to, Some(5), 25).expect("timeout returns Ok");
    assert_eq!(server_to.join().unwrap().len(), 2);
    assert_eq!(timed_res["timedOut"], true);
    assert_eq!(timed_res["gate"]["status"], "pending");

    // Rejected and Cancelled gate statuses also terminate wait immediately.
    for term_status in ["rejected", "cancelled"] {
        let st = term_status.to_owned();
        let (addr_term, server_term) = spawn_mock_orch_server(vec![Box::new(move |req| {
            ControlResponse::success(
                req.id,
                json!({
                    "gate": { "id": "gate_1", "status": st, "stage": "post_completion", "resolution": "done" },
                    "timedOut": false
                }),
            )
        })]);
        let desc_term = mock_descriptor(addr_term);
        let (_id, _method, term_res) =
            orch::run_orch_wait(&action, &desc_term, Some(5), 25).expect("terminal gate resolves");
        assert_eq!(server_term.join().unwrap().len(), 1);
        assert_eq!(term_res["gate"]["status"], term_status);
        assert_eq!(term_res["timedOut"], false);
    }
}

#[test]
fn orch_help_and_human_output_formatters_work() {
    use terax_control_protocol::*;

    for argv in [
        &["orch", "--help"][..],
        &["orchestration", "-h"][..],
        &["orch", "worker-start", "--help"][..],
        &["orch", "heartbeat", "--help"][..],
        &["orch", "worker-retain", "--help"][..],
        &["orch", "worker-abandon", "--help"][..],
        &["orch", "gate-create", "--help"][..],
    ] {
        let cfg = parse_args(args(argv)).expect("parse help");
        assert_eq!(cfg.action, Action::Help);
    }

    let rendered_help = format_help("tetra");
    for usage in [
        "--pane <pane_id>",
        "--retry-of <dispatch_id>",
        "--lease-ms <0|10000..3600000>",
        "tetra orch heartbeat",
        "tetra orch worker-retain",
        "tetra orch worker-abandon",
        "tetra orch gate-create",
        "tetra orch gate-list",
        "tetra orch gate-resolve",
        "tetra orch gate-wait",
    ] {
        assert!(
            rendered_help.contains(usage),
            "format_help must include {usage}"
        );
    }

    let orch_methods = [
        METHOD_ORCH_RUN_CREATE,
        METHOD_ORCH_RUN_LIST,
        METHOD_ORCH_RUN_SHOW,
        METHOD_ORCH_RUN_CLOSE,
        METHOD_ORCH_TASK_CREATE,
        METHOD_ORCH_TASK_LIST,
        METHOD_ORCH_TASK_UPDATE,
        METHOD_ORCH_WORKER_START,
        METHOD_ORCH_WORKER_LIST,
        METHOD_ORCH_WORKER_SHOW,
        METHOD_ORCH_WORKER_READ,
        METHOD_ORCH_WORKER_STOP,
        METHOD_ORCH_WORKER_RELEASE,
        METHOD_ORCH_WORKER_HEARTBEAT,
        METHOD_ORCH_WORKER_RETAIN,
        METHOD_ORCH_WORKER_ABANDON,
        METHOD_ORCH_MESSAGE_SEND,
        METHOD_ORCH_MESSAGE_CHECK,
        METHOD_ORCH_MESSAGE_ASK,
        METHOD_ORCH_MESSAGE_REPLY,
        METHOD_ORCH_WORKER_DONE,
        METHOD_ORCH_GATE_CREATE,
        METHOD_ORCH_GATE_LIST,
        METHOD_ORCH_GATE_RESOLVE,
        METHOD_ORCH_GATE_WAIT,
    ];
    for method in orch_methods {
        assert!(
            orch::print_orch_result(method, &json!({})),
            "expected formatter coverage for {method}"
        );
    }
    let run_show_out = orch::format_orch_result(
        METHOD_ORCH_RUN_SHOW,
        &json!({
            "run": { "id": "run_1", "status": "open", "objective": "Ship" },
            "tasks": [{ "id": "task_1", "status": "gate_pending", "title": "Build" }],
            "dispatches": [],
            "workers": [],
            "gates": [{
                "id": "gate_1",
                "status": "pending",
                "stage": "pre_dispatch",
                "taskId": "task_1",
                "question": "Mode?"
            }]
        }),
    )
    .expect("run show rendered");
    assert!(run_show_out.contains("gates=1"));
    assert!(run_show_out.contains("gate gate_1  [pending]  stage=pre_dispatch  task=task_1  \"Mode?\""));

    let gate_create_out = orch::format_orch_result(
        METHOD_ORCH_GATE_CREATE,
        &json!({
            "gate": {
                "id": "gate_1",
                "status": "pending",
                "stage": "pre_dispatch",
                "taskId": "task_1",
                "question": "Mode?"
            }
        }),
    )
    .expect("gate create rendered");
    assert_eq!(
        gate_create_out,
        "Created gate gate_1 [pending]  stage=pre_dispatch  task=task_1  \"Mode?\"\n"
    );

    assert_eq!(
        orch::format_orch_result(METHOD_ORCH_GATE_LIST, &json!({ "gates": [] })).as_deref(),
        Some("No gates\n")
    );
    let gate_list_out = orch::format_orch_result(
        METHOD_ORCH_GATE_LIST,
        &json!({
            "gates": [{
                "id": "gate_1",
                "status": "approved",
                "stage": "pre_dispatch",
                "taskId": "task_1",
                "question": "Mode?"
            }]
        }),
    )
    .expect("gate list rendered");
    assert_eq!(
        gate_list_out,
        "gate_1  [approved]  stage=pre_dispatch  task=task_1  \"Mode?\"\n"
    );

    let gate_resolve_out = orch::format_orch_result(
        METHOD_ORCH_GATE_RESOLVE,
        &json!({
            "gate": { "id": "gate_1", "status": "approved", "resolution": "fast" },
            "task": { "id": "task_1", "status": "ready" }
        }),
    )
    .expect("gate resolve rendered");
    assert_eq!(
        gate_resolve_out,
        "Resolved gate gate_1 -> [approved]  task=task_1 [ready]  resolution=\"fast\"\n"
    );

    let gate_wait_timeout = orch::format_orch_result(
        METHOD_ORCH_GATE_WAIT,
        &json!({
            "gate": { "id": "gate_1", "status": "pending", "stage": "pre_dispatch" },
            "timedOut": true
        }),
    )
    .expect("gate wait timed out rendered");
    assert!(gate_wait_timeout.contains("(timed out)"));
    let gate_wait_done = orch::format_orch_result(
        METHOD_ORCH_GATE_WAIT,
        &json!({
            "gate": { "id": "gate_1", "status": "approved", "stage": "pre_dispatch", "resolution": "fast" },
            "timedOut": false
        }),
    )
    .expect("gate wait done rendered");
    assert!(!gate_wait_done.contains("(timed out)"));
    assert!(gate_wait_done.contains("Gate gate_1 [approved]"));
    assert_eq!(
        orch::format_orch_result(
            METHOD_ORCH_WORKER_RELEASE,
            &json!({ "worker": { "id": "w_1" }, "closedPaneId": Value::Null })
        )
        .as_deref(),
        Some("Released worker w_1 (pane preserved, worktree retained)\n")
    );
    assert_eq!(
        orch::format_orch_result(
            METHOD_ORCH_WORKER_RELEASE,
            &json!({ "worker": { "id": "w_2" }, "closedPaneId": 42 })
        )
        .as_deref(),
        Some("Released worker w_2 (closed pane 42, worktree retained)\n")
    );
    assert_eq!(
        orch::format_orch_result(
            METHOD_ORCH_WORKER_HEARTBEAT,
            &json!({ "dispatch": { "id": "dsp_1", "status": "active", "heartbeatPhase": "testing" } })
        )
        .as_deref(),
        Some("Heartbeat dsp_1 [active]  phase=testing\n")
    );
    assert_eq!(
        orch::format_orch_result(
            METHOD_ORCH_WORKER_HEARTBEAT,
            &json!({ "dispatch": { "id": "dsp_2", "status": "active" } })
        )
        .as_deref(),
        Some("Heartbeat dsp_2 [active]  phase=-\n")
    );
    assert_eq!(
        orch::format_orch_result(
            METHOD_ORCH_WORKER_RETAIN,
            &json!({ "worker": { "id": "w_3", "dispatchId": "dsp_3" } })
        )
        .as_deref(),
        Some("Retained worker w_3 (dispatch=dsp_3)\n")
    );
    assert_eq!(
        orch::format_orch_result(
            METHOD_ORCH_WORKER_ABANDON,
            &json!({
                "worker": { "id": "w_4" },
                "dispatch": { "id": "dsp_4", "status": "stopped" },
                "task": { "id": "task_4", "status": "failed" }
            })
        )
        .as_deref(),
        Some("Abandoned worker w_4 (dispatch=dsp_4 [stopped], task=task_4 [failed], terminal retained)\n")
    );

    assert_eq!(orch::format_orch_result(METHOD_PING, &json!({})), None);

    for cmd in [
        "gate-create",
        "gate-list",
        "gate-resolve",
        "gate-wait",
        "heartbeat",
        "worker-retain",
        "worker-abandon",
        "--pane",
        "--retry-of",
        "--lease-ms",
    ] {
        assert!(
            crate::skill::SKILL_CONTENT.contains(cmd),
            "SKILL.md must document {cmd}"
        );
    }
    assert!(!crate::skill::SKILL_CONTENT.contains('\u{2014}'));
    assert!(!crate::skill::SKILL_CONTENT.to_ascii_lowercase().contains("orca"));
}

#[test]
fn orch_parses_leases_reuse_heartbeat_retain_abandon_and_round_trips() {
    use terax_control_protocol::{
        METHOD_ORCH_WORKER_ABANDON, METHOD_ORCH_WORKER_HEARTBEAT, METHOD_ORCH_WORKER_RETAIN,
        METHOD_ORCH_WORKER_START,
    };

    let reuse = parse_args(args(&[
        "orch",
        "worker-start",
        "--task",
        "task_9",
        "--pane",
        "12",
        "--retry-of",
        "dsp_prev",
        "--lease-ms",
        "0",
        "--agent",
        "codex",
    ]))
    .expect("parse worker-start reuse");
    assert_eq!(
        reuse.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_START,
            params: json!({
                "runId": Value::Null,
                "spec": Value::Null,
                "taskId": "task_9",
                "title": Value::Null,
                "worktree": Value::Null,
                "project": Value::Null,
                "base": Value::Null,
                "spaceId": Value::Null,
                "agent": "codex",
                "command": Value::Null,
                "focus": true,
                "waitReadyMs": Value::Null,
                "paneId": 12,
                "retryOf": "dsp_prev",
                "leaseMs": 0,
            }),
            timeout_ms: Some(23_000),
        }
    );

    for (lease_str, lease_num) in [("10000", 10_000_u64), ("3600000", 3_600_000_u64)] {
        let cfg = parse_args(args(&[
            "orch",
            "worker-start",
            "--task",
            "task_9",
            "--pane",
            "12",
            "--lease-ms",
            lease_str,
            "--agent",
            "claude",
        ]))
        .expect("parse valid lease bound");
        let Action::Request { params, .. } = cfg.action else {
            panic!("expected request");
        };
        assert_eq!(params["leaseMs"], lease_num);
        assert_eq!(params["paneId"], 12);
    }

    let hb_default = parse_args(args(&["orch", "heartbeat"])).expect("heartbeat default");
    assert_eq!(
        hb_default.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_HEARTBEAT,
            params: json!({ "dispatchId": Value::Null, "phase": Value::Null }),
            timeout_ms: None,
        }
    );
    let exact_phase = "p".repeat(64);
    let exact_retry = "r".repeat(128);
    let retry_128 = parse_args(args(&[
        "orch",
        "worker-start",
        "--task",
        "t1",
        "--agent",
        "claude",
        "--retry-of",
        &exact_retry,
    ]))
    .expect("exact 128-byte retry-of succeeds");
    let Action::Request { params: r128_params, .. } = retry_128.action else {
        panic!("expected request");
    };
    assert_eq!(r128_params["retryOf"], exact_retry);
    let hb_alias = parse_args(args(&[
        "orch",
        "worker-heartbeat",
        "--dispatch",
        " dsp_5 ",
        "--phase",
        &exact_phase,
    ]))
    .expect("heartbeat alias");
    assert_eq!(
        hb_alias.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_HEARTBEAT,
            params: json!({ "dispatchId": "dsp_5", "phase": exact_phase }),
            timeout_ms: None,
        }
    );

    let retain = parse_args(args(&["orch", "worker-retain", "--dispatch", " dsp_6 "]))
        .expect("worker-retain");
    assert_eq!(
        retain.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_RETAIN,
            params: json!({ "dispatchId": "dsp_6" }),
            timeout_ms: None,
        }
    );

    let abandon_plain = parse_args(args(&["orch", "worker-abandon", "--dispatch", "dsp_7"]))
        .expect("worker-abandon");
    assert_eq!(
        abandon_plain.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_ABANDON,
            params: json!({ "dispatchId": "dsp_7", "reason": Value::Null }),
            timeout_ms: None,
        }
    );
    let abandon_reason = parse_args(args(&[
        "orch",
        "worker-abandon",
        "--dispatch",
        "dsp_7",
        "--reason",
        "stalled cleanly",
    ]))
    .expect("worker-abandon with reason");
    assert_eq!(
        abandon_reason.action,
        Action::Request {
            method: METHOD_ORCH_WORKER_ABANDON,
            params: json!({ "dispatchId": "dsp_7", "reason": "stalled cleanly" }),
            timeout_ms: None,
        }
    );

    let long_retry = "r".repeat(129);
    let long_phase = "p".repeat(65);
    let long_retry_argv = ["orch", "worker-start", "--task", "t1", "--agent", "claude", "--retry-of", &long_retry];
    let long_phase_argv = ["orch", "heartbeat", "--phase", &long_phase];
    let invalid_cases: Vec<(&[&str], &str)> = vec![
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--lease-ms", "1"], "--lease-ms"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--lease-ms", "9999"], "--lease-ms"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--lease-ms", "3600001"], "--lease-ms"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--lease-ms", "abc"], "--lease-ms"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--pane", "0"], "--pane"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--pane", "bad"], "--pane"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--pane", "12", "--worktree", "new:feat"], "--pane cannot be combined with --worktree new:"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--pane", "12", "--project", "tetra"], "--pane cannot be combined with --project or --base"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--pane", "12", "--base", "main"], "--pane cannot be combined with --project or --base"),
        (&["orch", "worker-start", "--spec", "S", "--agent", "claude", "--retry-of", "dsp_1"], "--retry-of requires --task"),
        (&["orch", "worker-start", "--task", "t1", "--agent", "claude", "--retry-of", "   "], "--retry-of requires a valid dispatch id"),
        (&long_retry_argv, "--retry-of requires a valid dispatch id"),
        (&["orch", "heartbeat", "--dispatch", "   "], "--dispatch must not be empty"),
        (&["orch", "heartbeat", "--phase", "   "], "--phase must be 1-64"),
        (&long_phase_argv, "--phase must be 1-64"),
        (&["orch", "heartbeat", "extra"], "unexpected positional argument"),
        (&["orch", "worker-retain"], "requires --dispatch"),
        (&["orch", "worker-retain", "--dispatch", "   "], "--dispatch must not be empty"),
        (&["orch", "worker-abandon"], "requires --dispatch"),
        (&["orch", "worker-abandon", "--dispatch", "   "], "--dispatch must not be empty"),
        (&["orch", "worker-abandon", "--dispatch", "dsp_1", "--reason", "   "], "--reason must not be empty"),
    ];
    for (argv, needle) in invalid_cases {
        let err = parse_args(args(argv)).expect_err(&format!("expected usage failure for {argv:?}"));
        assert_eq!(err.code, "usage", "argv={argv:?}");
        assert_eq!(err.exit, EXIT_USAGE, "argv={argv:?}");
        assert!(
            err.message.contains(needle),
            "expected '{needle}' in error '{}' for {argv:?}",
            err.message
        );
    }

    // Mock socket round-trip for worker-start reuse, heartbeat, worker-retain, and worker-abandon.
    let (addr, server) = spawn_mock_orch_server(vec![
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_WORKER_START);
            assert_eq!(req.caller.pane_id, Some(10));
            assert_eq!(req.params["paneId"], 12);
            assert_eq!(req.params["retryOf"], "dsp_prev");
            assert_eq!(req.params["leaseMs"], 0);
            ControlResponse::success(req.id, json!({ "worker": { "id": "w_9" }, "dispatch": { "id": "dsp_9" }, "task": { "id": "task_9" } }))
        }),
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_WORKER_HEARTBEAT);
            assert_eq!(req.caller.pane_id, Some(12));
            assert_eq!(req.params["dispatchId"], "dsp_9");
            assert_eq!(req.params["phase"], "building");
            ControlResponse::success(req.id, json!({ "dispatch": { "id": "dsp_9", "status": "active", "heartbeatPhase": "building" } }))
        }),
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_WORKER_RETAIN);
            assert_eq!(req.caller.pane_id, Some(10));
            assert_eq!(req.params["dispatchId"], "dsp_9");
            ControlResponse::success(req.id, json!({ "retained": true, "worker": { "id": "w_9", "dispatchId": "dsp_9" } }))
        }),
        Box::new(|req| {
            assert_eq!(req.method, METHOD_ORCH_WORKER_ABANDON);
            assert_eq!(req.caller.pane_id, Some(10));
            assert_eq!(req.params["dispatchId"], "dsp_9");
            assert_eq!(req.params["reason"], "timed out");
            ControlResponse::success(req.id, json!({ "abandoned": true, "worker": { "id": "w_9" }, "dispatch": { "id": "dsp_9", "status": "stopped" }, "task": { "id": "task_9", "status": "failed" } }))
        }),
    ]);

    let cmds: Vec<(&[&str], Option<u32>)> = vec![
        (&["orch", "worker-start", "--task", "task_9", "--pane", "12", "--retry-of", "dsp_prev", "--lease-ms", "0", "--agent", "codex"], Some(10)),
        (&["orch", "heartbeat", "--dispatch", "dsp_9", "--phase", "building"], Some(12)),
        (&["orch", "worker-retain", "--dispatch", "dsp_9"], Some(10)),
        (&["orch", "worker-abandon", "--dispatch", "dsp_9", "--reason", "timed out"], Some(10)),
    ];
    for (idx, (argv, caller_pane)) in cmds.into_iter().enumerate() {
        let cfg = parse_args(args(argv)).expect("parse command");
        let Action::Request { method, params, timeout_ms } = cfg.action else {
            panic!("expected request");
        };
        let req = ControlRequest {
            protocol: PROTOCOL_VERSION,
            id: format!("req-{idx}"),
            token: "t".repeat(64),
            method: method.into(),
            params,
            caller: CallerContext { pane_id: caller_pane },
            timeout_ms,
        };
        let resp = send_request(&addr, &req, DEFAULT_TIMEOUTS).expect("round-trip response");
        assert!(resp.ok, "response must succeed for {method}");
    }
    let recorded = server.join().expect("mock server thread");
    assert_eq!(recorded.len(), 4);
}

#[test]
fn load_endpoint_from_suppresses_pane_id_on_descriptor_fallback() {
    let descriptor_file = tempfile::NamedTempFile::new().expect("temp descriptor");
    let token_a = "a".repeat(64);
    let token_b = "b".repeat(64);
    let descriptor_json = json!({
        "protocol": PROTOCOL_VERSION,
        "address": "127.0.0.1:45556",
        "token": token_b,
        "pid": std::process::id(),
        "app_version": "test"
    });
    std::fs::write(
        descriptor_file.path(),
        serde_json::to_vec(&descriptor_json).expect("serialize descriptor"),
    )
    .expect("write descriptor");

    let (env_desc, env_caller) = load_endpoint_from(
        Some("127.0.0.1:45555".into()),
        Some(token_a.clone()),
        Some("42".into()),
        Some(descriptor_file.path()),
    )
    .expect("env endpoint");
    assert_eq!(env_desc.address, "127.0.0.1:45555");
    assert_eq!(env_caller, Some(42));

    let (fallback_desc, fallback_caller) = load_endpoint_from(
        None,
        None,
        Some("42".into()),
        Some(descriptor_file.path()),
    )
    .expect("fallback endpoint");
    assert_eq!(fallback_desc.address, "127.0.0.1:45556");
    assert_eq!(fallback_caller, None);

    let err_addr_only = load_endpoint_from(
        Some("127.0.0.1:45555".into()),
        None,
        Some("42".into()),
        Some(descriptor_file.path()),
    )
    .err()
    .expect("partial env addr must fail");
    assert_eq!(err_addr_only.code, "invalid_environment");

    let err_token_only = load_endpoint_from(
        None,
        Some(token_a),
        Some("42".into()),
        Some(descriptor_file.path()),
    )
    .err()
    .expect("partial env token must fail");
    assert_eq!(err_token_only.code, "invalid_environment");
}

#[test]
fn sandbox_permission_errors_map_to_runtime_access_denied() {
    let eperm = std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "Operation not permitted",
    );
    assert!(is_sandbox_permission_error(&eperm));
    let mapped = classify_socket_error("connect", eperm);
    assert_eq!(mapped.code, "runtime_access_denied");
    assert_eq!(mapped.exit, EXIT_UNAVAILABLE);
    assert!(mapped.message.contains("require_escalated"));

    #[cfg(unix)]
    {
        let raw_eperm = std::io::Error::from_raw_os_error(libc::EPERM);
        assert!(is_sandbox_permission_error(&raw_eperm));
        assert_eq!(
            classify_socket_error("connect", raw_eperm).code,
            "runtime_access_denied"
        );
    }

    let refused = std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        "Connection refused",
    );
    assert!(!is_sandbox_permission_error(&refused));
    assert_eq!(classify_socket_error("connect", refused).code, "io_error");
}
