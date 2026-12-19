use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod hook;

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
pub const MIN_TIMEOUT_MS: u64 = 1_000;
pub const MAX_TIMEOUT_MS: u64 = 300_000;
pub const METHOD_PING: &str = "ping";
pub const METHOD_CAPABILITIES: &str = "capabilities";
pub const METHOD_IDENTIFY: &str = "identify";
pub const METHOD_OPEN: &str = "open";
pub const METHOD_HOOK: &str = "hook";
pub const METHOD_PROJECT_LIST: &str = "project.list";
pub const METHOD_WORKTREE_LIST: &str = "worktree.list";
pub const METHOD_WORKTREE_CREATE: &str = "worktree.create";
pub const METHOD_WORKTREE_OPEN: &str = "worktree.open";
pub const METHOD_WORKTREE_ARCHIVE: &str = "worktree.archive";
pub const METHOD_SPACE_LIST: &str = "space.list";
pub const METHOD_SPACE_FOCUS: &str = "space.focus";
pub const METHOD_TERMINAL_LIST: &str = "terminal.list";
pub const METHOD_TERMINAL_CREATE: &str = "terminal.create";
pub const METHOD_TERMINAL_SPLIT: &str = "terminal.split";
pub const METHOD_TERMINAL_READ: &str = "terminal.read";
pub const METHOD_TERMINAL_SEND: &str = "terminal.send";
pub const METHOD_TERMINAL_WAIT: &str = "terminal.wait";
pub const METHOD_TERMINAL_CLOSE: &str = "terminal.close";
pub const METHOD_BROWSER_LIST: &str = "browser.list";
pub const METHOD_BROWSER_OPEN: &str = "browser.open";
pub const METHOD_BROWSER_GOTO: &str = "browser.goto";
pub const METHOD_BROWSER_NAV: &str = "browser.nav";
pub const METHOD_BROWSER_SNAPSHOT: &str = "browser.snapshot";
pub const METHOD_BROWSER_CLICK: &str = "browser.click";
pub const METHOD_BROWSER_FILL: &str = "browser.fill";
pub const METHOD_BROWSER_TYPE: &str = "browser.type";
pub const METHOD_BROWSER_SELECT: &str = "browser.select";
pub const METHOD_BROWSER_SCROLL: &str = "browser.scroll";
pub const METHOD_BROWSER_EVAL: &str = "browser.eval";
pub const METHOD_BROWSER_WAIT: &str = "browser.wait";
pub const METHOD_BROWSER_SCREENSHOT: &str = "browser.screenshot";
pub const METHOD_BROWSER_CLOSE: &str = "browser.close";
pub const METHOD_ORCH_RUN_CREATE: &str = "orch.run.create";
pub const METHOD_ORCH_RUN_LIST: &str = "orch.run.list";
pub const METHOD_ORCH_RUN_SHOW: &str = "orch.run.show";
pub const METHOD_ORCH_RUN_CLOSE: &str = "orch.run.close";
pub const METHOD_ORCH_TASK_CREATE: &str = "orch.task.create";
pub const METHOD_ORCH_TASK_LIST: &str = "orch.task.list";
pub const METHOD_ORCH_TASK_UPDATE: &str = "orch.task.update";
pub const METHOD_ORCH_MESSAGE_SEND: &str = "orch.message.send";
pub const METHOD_ORCH_MESSAGE_CHECK: &str = "orch.message.check";
pub const METHOD_ORCH_MESSAGE_ASK: &str = "orch.message.ask";
pub const METHOD_ORCH_MESSAGE_REPLY: &str = "orch.message.reply";
pub const METHOD_ORCH_WORKER_DONE: &str = "orch.worker.done";
pub const METHOD_ORCH_WORKER_START: &str = "orch.worker.start";
pub const METHOD_ORCH_WORKER_LIST: &str = "orch.worker.list";
pub const METHOD_ORCH_WORKER_SHOW: &str = "orch.worker.show";
pub const METHOD_ORCH_WORKER_READ: &str = "orch.worker.read";
pub const METHOD_ORCH_WORKER_STOP: &str = "orch.worker.stop";
pub const METHOD_ORCH_WORKER_RELEASE: &str = "orch.worker.release";
pub const METHOD_ORCH_WORKER_HEARTBEAT: &str = "orch.worker.heartbeat";
pub const METHOD_ORCH_WORKER_RETAIN: &str = "orch.worker.retain";
pub const METHOD_ORCH_WORKER_ABANDON: &str = "orch.worker.abandon";
pub const METHOD_ORCH_GATE_CREATE: &str = "orch.gate.create";
pub const METHOD_ORCH_GATE_LIST: &str = "orch.gate.list";
pub const METHOD_ORCH_GATE_RESOLVE: &str = "orch.gate.resolve";
pub const METHOD_ORCH_GATE_WAIT: &str = "orch.gate.wait";
pub const SERVER_RESPONSE_ID: &str = "server";
pub const METHODS: &[&str] = &[
    METHOD_PING,
    METHOD_CAPABILITIES,
    METHOD_IDENTIFY,
    METHOD_OPEN,
    METHOD_HOOK,
    METHOD_PROJECT_LIST,
    METHOD_WORKTREE_LIST,
    METHOD_WORKTREE_CREATE,
    METHOD_WORKTREE_OPEN,
    METHOD_WORKTREE_ARCHIVE,
    METHOD_SPACE_LIST,
    METHOD_SPACE_FOCUS,
    METHOD_TERMINAL_LIST,
    METHOD_TERMINAL_CREATE,
    METHOD_TERMINAL_SPLIT,
    METHOD_TERMINAL_READ,
    METHOD_TERMINAL_SEND,
    METHOD_TERMINAL_WAIT,
    METHOD_TERMINAL_CLOSE,
    METHOD_BROWSER_LIST,
    METHOD_BROWSER_OPEN,
    METHOD_BROWSER_GOTO,
    METHOD_BROWSER_NAV,
    METHOD_BROWSER_SNAPSHOT,
    METHOD_BROWSER_CLICK,
    METHOD_BROWSER_FILL,
    METHOD_BROWSER_TYPE,
    METHOD_BROWSER_SELECT,
    METHOD_BROWSER_SCROLL,
    METHOD_BROWSER_EVAL,
    METHOD_BROWSER_WAIT,
    METHOD_BROWSER_SCREENSHOT,
    METHOD_BROWSER_CLOSE,
    METHOD_ORCH_RUN_CREATE,
    METHOD_ORCH_RUN_LIST,
    METHOD_ORCH_RUN_SHOW,
    METHOD_ORCH_RUN_CLOSE,
    METHOD_ORCH_TASK_CREATE,
    METHOD_ORCH_TASK_LIST,
    METHOD_ORCH_TASK_UPDATE,
    METHOD_ORCH_MESSAGE_SEND,
    METHOD_ORCH_MESSAGE_CHECK,
    METHOD_ORCH_MESSAGE_ASK,
    METHOD_ORCH_MESSAGE_REPLY,
    METHOD_ORCH_WORKER_DONE,
    METHOD_ORCH_WORKER_START,
    METHOD_ORCH_WORKER_LIST,
    METHOD_ORCH_WORKER_SHOW,
    METHOD_ORCH_WORKER_READ,
    METHOD_ORCH_WORKER_STOP,
    METHOD_ORCH_WORKER_RELEASE,
    METHOD_ORCH_WORKER_HEARTBEAT,
    METHOD_ORCH_WORKER_RETAIN,
    METHOD_ORCH_WORKER_ABANDON,
    METHOD_ORCH_GATE_CREATE,
    METHOD_ORCH_GATE_LIST,
    METHOD_ORCH_GATE_RESOLVE,
    METHOD_ORCH_GATE_WAIT,
];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct CallerContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<u32>,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
pub struct ControlRequest {
    pub protocol: u16,
    pub id: String,
    pub token: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub caller: CallerContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ControlError {
    pub code: String,
    pub message: String,
}

impl ControlError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ControlResponse {
    pub protocol: u16,
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ControlError>,
}

impl ControlResponse {
    pub fn success(id: impl Into<String>, result: Value) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            id: id.into(),
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(
        id: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            id: id.into(),
            ok: false,
            result: None,
            error: Some(ControlError::new(code, message)),
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
pub struct ControlDescriptor {
    pub protocol: u16,
    pub address: String,
    pub token: String,
    pub pid: u32,
    pub app_version: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct FrontendRequest {
    pub id: String,
    pub method: String,
    pub params: Value,
    pub caller: CallerContext,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct FrontendResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ControlError>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OpenParams {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    #[serde(default = "default_focus")]
    pub focus: bool,
}

fn default_focus() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_round_trips_without_caller_context() {
        let raw = json!({
            "protocol": PROTOCOL_VERSION,
            "id": "42",
            "token": "secret",
            "method": METHOD_PING,
            "params": {}
        });
        let request: ControlRequest = serde_json::from_value(raw).expect("deserialize request");
        assert_eq!(request.caller, CallerContext::default());
        assert_eq!(request.method, METHOD_PING);
    }

    #[test]
    fn response_shapes_are_unambiguous() {
        let success = ControlResponse::success("1", json!({ "pong": true }));
        assert!(success.ok);
        assert!(success.result.is_some());
        assert!(success.error.is_none());

        let failure = ControlResponse::failure("2", "invalid_request", "bad request");
        assert!(!failure.ok);
        assert!(failure.result.is_none());
        assert_eq!(failure.error.expect("error").code, "invalid_request");
    }

    #[test]
    fn open_defaults_to_focusing_the_target() {
        let params: OpenParams =
            serde_json::from_value(json!({ "path": "/tmp/a" })).expect("deserialize open params");
        assert!(params.focus);
    }

    #[test]
    fn protocol_version_is_locked_at_one() {
        assert_eq!(PROTOCOL_VERSION, 1);
        assert_eq!(MAX_MESSAGE_BYTES, 64 * 1024);
        assert_eq!(MAX_RESPONSE_BYTES, 1024 * 1024);
        assert_eq!(MIN_TIMEOUT_MS, 1_000);
        assert_eq!(MAX_TIMEOUT_MS, 300_000);
    }

    #[test]
    fn methods_catalog_matches_the_wire_literals() {
        assert_eq!(
            METHODS,
            &[
                "ping",
                "capabilities",
                "identify",
                "open",
                "hook",
                "project.list",
                "worktree.list",
                "worktree.create",
                "worktree.open",
                "worktree.archive",
                "space.list",
                "space.focus",
                "terminal.list",
                "terminal.create",
                "terminal.split",
                "terminal.read",
                "terminal.send",
                "terminal.wait",
                "terminal.close",
                "browser.list",
                "browser.open",
                "browser.goto",
                "browser.nav",
                "browser.snapshot",
                "browser.click",
                "browser.fill",
                "browser.type",
                "browser.select",
                "browser.scroll",
                "browser.eval",
                "browser.wait",
                "browser.screenshot",
                "browser.close",
                "orch.run.create",
                "orch.run.list",
                "orch.run.show",
                "orch.run.close",
                "orch.task.create",
                "orch.task.list",
                "orch.task.update",
                "orch.message.send",
                "orch.message.check",
                "orch.message.ask",
                "orch.message.reply",
                "orch.worker.done",
                "orch.worker.start",
                "orch.worker.list",
                "orch.worker.show",
                "orch.worker.read",
                "orch.worker.stop",
                "orch.worker.release",
                "orch.worker.heartbeat",
                "orch.worker.retain",
                "orch.worker.abandon",
                "orch.gate.create",
                "orch.gate.list",
                "orch.gate.resolve",
                "orch.gate.wait",
            ]
        );
        let unique: std::collections::HashSet<&str> = METHODS.iter().copied().collect();
        assert_eq!(unique.len(), METHODS.len());
    }

    #[test]
    fn request_timeout_is_optional_and_round_trips() {
        let minimal = ControlRequest {
            protocol: PROTOCOL_VERSION,
            id: "t1".into(),
            token: "tok".into(),
            method: METHOD_PING.into(),
            params: json!({}),
            caller: CallerContext::default(),
            timeout_ms: None,
        };
        let minimal_json = serde_json::to_value(&minimal).unwrap();
        assert!(minimal_json.get("timeout_ms").is_none());
        let decoded_minimal: ControlRequest = serde_json::from_value(minimal_json).unwrap();
        assert_eq!(decoded_minimal.timeout_ms, None);

        let with_timeout = ControlRequest {
            timeout_ms: Some(30_000),
            ..minimal
        };
        let timeout_json = serde_json::to_value(&with_timeout).unwrap();
        assert_eq!(timeout_json["timeout_ms"], 30_000);
        let decoded: ControlRequest = serde_json::from_value(timeout_json).unwrap();
        assert_eq!(decoded.timeout_ms, Some(30_000));
    }

    #[test]
    fn open_params_omit_absent_optionals_from_the_wire() {
        let minimal = OpenParams {
            path: "/tmp/a".into(),
            line: None,
            column: None,
            focus: true,
        };
        assert_eq!(
            serde_json::to_value(&minimal).unwrap(),
            json!({ "path": "/tmp/a", "focus": true })
        );

        let located = OpenParams {
            path: "/tmp/a".into(),
            line: Some(12),
            column: Some(34),
            focus: false,
        };
        assert_eq!(
            serde_json::to_value(&located).unwrap(),
            json!({
                "path": "/tmp/a",
                "line": 12,
                "column": 34,
                "focus": false,
            })
        );
    }

    #[test]
    fn success_responses_omit_null_fields_and_failures_omit_results() {
        let success = ControlResponse::success("7", json!({ "version": "0.8.6" }));
        let value = serde_json::to_value(&success).unwrap();
        assert!(value.get("result").is_some());
        assert!(value.get("error").is_none());

        let failure = ControlResponse::failure("8", "unauthorized", "bad token");
        let value = serde_json::to_value(&failure).unwrap();
        assert!(value.get("result").is_none());
        assert!(value.get("error").is_some());
    }

    #[test]
    fn caller_context_round_trips_with_and_without_a_pane() {
        let with_pane = CallerContext {
            pane_id: Some(3),
        };
        let value = serde_json::to_value(&with_pane).unwrap();
        assert_eq!(value, json!({ "pane_id": 3 }));
        let back: CallerContext = serde_json::from_value(value).unwrap();
        assert_eq!(back, with_pane);

        let value = serde_json::to_value(CallerContext::default()).unwrap();
        assert_eq!(value, json!({}));
    }

    #[test]
    fn frontend_exchange_shapes_survive_a_round_trip() {
        let request = FrontendRequest {
            id: "9".into(),
            method: METHOD_OPEN.into(),
            params: json!({ "path": "/tmp/a", "line": 1 }),
            caller: CallerContext { pane_id: Some(5) },
        };
        let value = serde_json::to_value(&request).unwrap();
        let back: FrontendRequest = serde_json::from_value(value).unwrap();
        assert_eq!(back, request);

        let response = FrontendResponse {
            ok: true,
            result: Some(json!({ "opened": true })),
            error: None,
        };
        let value = serde_json::to_value(&response).unwrap();
        assert!(value.get("error").is_none());
        let back: FrontendResponse = serde_json::from_value(value).unwrap();
        assert_eq!(back, response);
    }

    #[test]
    fn descriptor_carries_the_discovery_fields() {
        let descriptor = ControlDescriptor {
            protocol: PROTOCOL_VERSION,
            address: "127.0.0.1:54321".into(),
            token: "tok".into(),
            pid: 4242,
            app_version: "0.8.6".into(),
        };
        let back: ControlDescriptor =
            serde_json::from_str(&serde_json::to_string(&descriptor).unwrap()).unwrap();
        assert_eq!(back.protocol, 1);
        assert_eq!(back.address, "127.0.0.1:54321");
        assert_eq!(back.token, "tok");
        assert_eq!(back.pid, 4242);
        assert_eq!(back.app_version, "0.8.6");
    }
}
