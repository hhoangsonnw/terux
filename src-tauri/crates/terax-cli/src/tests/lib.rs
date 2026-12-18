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
        "terux",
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
                "project": "terux",
                "name": "feat-p3",
                "base": "origin/main",
                "open": true,
            }),
            timeout_ms: Some(GIT_TIMEOUT_MS),
        }
    );

    let wt_open = parse_args(args(&["worktree", "open", "feat-p3", "--project", "terux"]))
        .expect("worktree open");
    assert_eq!(
        wt_open.action,
        Action::Request {
            method: METHOD_WORKTREE_OPEN,
            params: json!({ "target": "feat-p3", "project": "terux" }),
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
        parse_args(args(&["worktree", "create", "--project", "terux"])).expect_err("missing name");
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

    let typed = parse_args(args(&["browser", "type", "#search", "terux", "--enter"]))
        .expect("browser type");
    assert_eq!(
        typed.action,
        Action::Request {
            method: METHOD_BROWSER_TYPE,
            params: json!({
                "target": "#search",
                "text": "terux",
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
            json!({ "projects": [{ "id": "p1", "name": "terux" }], "cloneDir": "/tmp" }),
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
