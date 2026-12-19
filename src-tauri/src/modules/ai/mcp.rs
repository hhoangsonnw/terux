use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader, Write},
    process::{ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shared_child::SharedChild;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;
use terax_ai::tools::{Cancellation, DynamicTool, redact_sensitive};
use tokio::sync::oneshot;

const MCP_STORE: &str = "terax-ai-mcp.json";
const SERVERS_KEY: &str = "servers";
const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_TOOL_NAME_LEN: usize = 64;
const MAX_TOOL_PAGES: usize = 10;
const STDIO_CALL_TIMEOUT: Duration = Duration::from_secs(60);
const HTTP_CALL_TIMEOUT: Duration = Duration::from_secs(60);
const TURN_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const MANUAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(12);

const HEADER_BLOCKLIST: &[&str] = &[
    "host",
    "content-length",
    "connection",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "transfer-encoding",
    "upgrade",
    "trailer",
    "expect",
    "mcp-session-id",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    pub server_id: String,
    pub server_name: String,
    pub name: String,
    pub raw_name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct McpServerStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub connected: bool,
    pub tools: Vec<McpToolInfo>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct McpState {
    sync_gate: tokio::sync::Mutex<()>,
    inner: Mutex<McpInner>,
}

#[derive(Default)]
struct McpInner {
    entries: HashMap<String, ServerEntry>,
    tool_index: HashMap<String, ToolTarget>,
}

struct ServerEntry {
    config: McpServerConfig,
    client: Option<Arc<McpClient>>,
    status: McpServerStatus,
}

#[derive(Clone)]
struct ToolTarget {
    server_id: String,
    server_name: String,
    raw_name: String,
}

enum McpClient {
    Stdio(Arc<StdioClient>),
    Http(Arc<HttpClient>),
}

impl McpClient {
    fn is_alive(&self) -> bool {
        match self {
            Self::Stdio(client) => client.is_alive(),
            Self::Http(_) => true,
        }
    }

    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, String> {
        match self {
            Self::Stdio(client) => client.request(method, params, timeout).await,
            Self::Http(client) => client.request(method, params, timeout).await,
        }
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        match self {
            Self::Stdio(client) => client.notify(method, params),
            Self::Http(client) => client.notify(method, params).await,
        }
    }
}

type PendingRequests = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct StdioClient {
    child: Arc<SharedChild>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: PendingRequests,
    next_id: AtomicU64,
}

impl StdioClient {
    fn spawn(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Arc<Self>, String> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = Arc::new(
            SharedChild::spawn(&mut cmd)
                .map_err(|error| format!("failed to spawn MCP server `{command}`: {error}"))?,
        );
        let stdin = child.take_stdin();
        let Some(stdout) = child.take_stdout() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("MCP server stdout pipe unavailable".into());
        };
        let pending: PendingRequests = Arc::new(Mutex::new(HashMap::new()));
        let reader_pending = Arc::clone(&pending);
        thread::Builder::new()
            .name("tetra-mcp-stdio".into())
            .spawn(move || read_stdio_loop(stdout, reader_pending))
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                format!("failed to start MCP stdio reader: {error}")
            })?;
        Ok(Arc::new(Self {
            child,
            stdin: Mutex::new(stdin),
            pending,
            next_id: AtomicU64::new(1),
        }))
    }

    fn is_alive(&self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn write_json_line(&self, payload: &Value) -> Result<(), String> {
        let mut encoded = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
        encoded.push(b'\n');
        let mut guard = self.stdin.lock().unwrap();
        let stdin = guard
            .as_mut()
            .ok_or_else(|| "MCP stdio stdin is closed".to_string())?;
        stdin
            .write_all(&encoded)
            .and_then(|_| stdin.flush())
            .map_err(|error| format!("failed writing to MCP server stdin: {error}"))
    }

    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let mut payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(params) = params {
            payload["params"] = params;
        }
        if let Err(error) = self.write_json_line(&payload) {
            self.pending.lock().unwrap().remove(&id);
            return Err(error);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("MCP stdio server disconnected".into()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("MCP request `{method}` timed out"))
            }
        }
    }

    fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        let mut payload = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(params) = params {
            payload["params"] = params;
        }
        self.write_json_line(&payload)
    }
}

impl Drop for StdioClient {
    fn drop(&mut self) {
        drop(self.stdin.lock().unwrap().take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_stdio_loop(stdout: std::process::ChildStdout, pending: PendingRequests) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(id) = jsonrpc_id(&value) {
                    if let Some(tx) = pending.lock().unwrap().remove(&id) {
                        let _ = tx.send(extract_jsonrpc_result(value));
                    }
                }
            }
            Err(_) => break,
        }
    }
    let leftover: Vec<_> = pending.lock().unwrap().drain().map(|(_, tx)| tx).collect();
    for tx in leftover {
        let _ = tx.send(Err("MCP stdio server exited".into()));
    }
}

struct HttpClient {
    url: String,
    headers: HeaderMap,
    client: reqwest::Client,
    session_id: Mutex<Option<String>>,
    next_id: AtomicU64,
}

impl HttpClient {
    fn new(url: String, raw_headers: &BTreeMap<String, String>) -> Result<Arc<Self>, String> {
        static RING: OnceLock<()> = OnceLock::new();
        RING.get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
        let headers = build_http_headers(raw_headers)?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| format!("failed to construct MCP HTTP client: {error}"))?;
        Ok(Arc::new(Self {
            url,
            headers,
            client,
            session_id: Mutex::new(None),
            next_id: AtomicU64::new(1),
        }))
    }

    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(params) = params {
            payload["params"] = params;
        }
        let body = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
        let mut builder = self
            .client
            .post(&self.url)
            .timeout(timeout)
            .headers(self.headers.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(body);
        if let Some(session) = self.session_id.lock().unwrap().clone() {
            builder = builder.header("mcp-session-id", session);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| format!("MCP HTTP request `{method}` failed: {error}"))?;
        let status = response.status();
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
        {
            *self.session_id.lock().unwrap() = Some(session.to_owned());
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let bytes = response
            .bytes()
            .await
            .map_err(|error| format!("failed reading MCP HTTP response: {error}"))?;
        if !status.is_success() {
            let preview = String::from_utf8_lossy(&bytes);
            let snippet = preview.chars().take(240).collect::<String>();
            return Err(format!("MCP HTTP status {status}: {snippet}"));
        }
        if content_type.contains("text/event-stream") {
            return parse_sse_jsonrpc(&bytes, id);
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("invalid MCP JSON response: {error}"))?;
        extract_jsonrpc_result(value)
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        let mut payload = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(params) = params {
            payload["params"] = params;
        }
        let body = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
        let mut builder = self
            .client
            .post(&self.url)
            .timeout(Duration::from_secs(10))
            .headers(self.headers.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(body);
        if let Some(session) = self.session_id.lock().unwrap().clone() {
            builder = builder.header("mcp-session-id", session);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| format!("MCP HTTP notification `{method}` failed: {error}"))?;
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
        {
            *self.session_id.lock().unwrap() = Some(session.to_owned());
        }
        if !response.status().is_success() {
            return Err(format!(
                "MCP HTTP notification `{method}` returned {}",
                response.status()
            ));
        }
        Ok(())
    }
}

fn build_http_headers(raw_headers: &BTreeMap<String, String>) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for (name, value) in raw_headers {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        if HEADER_BLOCKLIST.contains(&trimmed.to_ascii_lowercase().as_str()) {
            return Err(format!("header `{trimmed}` is restricted for MCP HTTP"));
        }
        let header_name = HeaderName::from_bytes(trimmed.as_bytes())
            .map_err(|error| format!("invalid HTTP header `{trimmed}`: {error}"))?;
        let header_value = HeaderValue::from_str(value.trim())
            .map_err(|error| format!("invalid HTTP header value for `{trimmed}`: {error}"))?;
        map.insert(header_name, header_value);
    }
    Ok(map)
}

fn jsonrpc_id(value: &Value) -> Option<u64> {
    value["id"].as_u64()
}

fn extract_jsonrpc_result(value: Value) -> Result<Value, String> {
    if let Some(error) = value.get("error").filter(|v| !v.is_null()) {
        let message = error["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| error.to_string());
        return Err(format!("MCP error: {message}"));
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

fn parse_sse_jsonrpc(bytes: &[u8], expected_id: u64) -> Result<Value, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut data_lines = Vec::new();
    for raw_line in text.lines().chain(std::iter::once("")) {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            if !data_lines.is_empty() {
                let event_payload = data_lines.join("\n");
                data_lines.clear();
                if let Ok(value) = serde_json::from_str::<Value>(&event_payload) {
                    if jsonrpc_id(&value) == Some(expected_id) {
                        return extract_jsonrpc_result(value);
                    }
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start());
        }
    }
    Err(format!(
        "MCP SSE stream ended without a response for request id {expected_id}"
    ))
}

pub fn qualify_tool_name(server_id: &str, raw_name: &str) -> String {
    let clean = |input: &str| -> String {
        input
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let candidate = format!("mcp__{}__{}", clean(server_id), clean(raw_name));
    if candidate.len() <= MAX_TOOL_NAME_LEN {
        return candidate;
    }
    let digest = Sha256::digest(format!("{server_id}\0{raw_name}").as_bytes());
    let suffix = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    format!("{}_{}", &candidate[..55], suffix)
}

pub fn normalize_schema(schema: Option<Value>) -> Value {
    match schema {
        Some(Value::Object(mut obj)) => {
            obj.entry("type").or_insert_with(|| json!("object"));
            if obj.get("type").and_then(Value::as_str) == Some("object") {
                obj.entry("properties").or_insert_with(|| json!({}));
            }
            Value::Object(obj)
        }
        _ => json!({"type": "object", "properties": {}}),
    }
}

pub fn validate_configs(servers: &[McpServerConfig]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for server in servers {
        if server.id.is_empty()
            || server.id.len() > 64
            || !server
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(format!("invalid MCP server id `{}`", server.id));
        }
        if !seen.insert(&server.id) {
            return Err(format!("duplicate MCP server id `{}`", server.id));
        }
        if server.name.trim().is_empty() {
            return Err("MCP server name cannot be empty".into());
        }
        match &server.transport {
            McpTransport::Stdio { command, .. } => {
                if command.trim().is_empty() {
                    return Err(format!(
                        "MCP server `{}` command cannot be empty",
                        server.name
                    ));
                }
            }
            McpTransport::Http { url, headers } => {
                let parsed = reqwest::Url::parse(url.trim()).map_err(|error| {
                    format!("invalid MCP server `{}` URL: {error}", server.name)
                })?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(format!(
                        "MCP server `{}` URL must use http or https",
                        server.name
                    ));
                }
                let Some(host) = parsed.host_str() else {
                    return Err(format!(
                        "MCP server `{}` URL is missing a host",
                        server.name
                    ));
                };
                if matches!(
                    host.to_ascii_lowercase().as_str(),
                    "metadata.google.internal" | "metadata" | "metadata.azure.com"
                ) {
                    return Err("cloud metadata endpoints are not allowed for MCP servers".into());
                }
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err("embedded credentials are not allowed in MCP server URLs".into());
                }
                build_http_headers(headers)?;
            }
        }
    }
    Ok(())
}

async fn connect_and_discover(
    config: &McpServerConfig,
    timeout: Duration,
) -> Result<(Arc<McpClient>, Vec<McpToolInfo>), String> {
    let client = match &config.transport {
        McpTransport::Stdio { command, args, env } => {
            Arc::new(McpClient::Stdio(StdioClient::spawn(command, args, env)?))
        }
        McpTransport::Http { url, headers } => Arc::new(McpClient::Http(HttpClient::new(
            url.trim().to_owned(),
            headers,
        )?)),
    };
    let init_params = json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": {
            "name": "tetra",
            "version": env!("CARGO_PKG_VERSION"),
        }
    });
    client
        .request("initialize", Some(init_params), timeout)
        .await?;
    let _ = client
        .notify("notifications/initialized", Some(json!({})))
        .await;

    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen_names = HashSet::new();
    for _ in 0..MAX_TOOL_PAGES {
        let params = cursor
            .as_deref()
            .map(|value| json!({ "cursor": value }))
            .unwrap_or_else(|| json!({}));
        let response = client.request("tools/list", Some(params), timeout).await?;
        if let Some(items) = response.get("tools").and_then(Value::as_array) {
            for item in items {
                let Some(raw_name) = item["name"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let qualified = qualify_tool_name(&config.id, raw_name);
                if !seen_names.insert(qualified.clone()) {
                    continue;
                }
                let description = item["description"].as_str().unwrap_or("").trim().to_owned();
                let schema = item
                    .get("inputSchema")
                    .or_else(|| item.get("input_schema"))
                    .cloned();
                let read_only = item
                    .get("annotations")
                    .and_then(|annotations| annotations.get("readOnlyHint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                tools.push(McpToolInfo {
                    server_id: config.id.clone(),
                    server_name: config.name.clone(),
                    name: qualified,
                    raw_name: raw_name.to_owned(),
                    description,
                    input_schema: normalize_schema(schema),
                    read_only,
                });
            }
        }
        cursor = response
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok((client, tools))
}

impl McpState {
    pub async fn sync_servers(
        &self,
        configs: &[McpServerConfig],
        force_refresh: bool,
        connect_timeout: Duration,
    ) -> Vec<McpServerStatus> {
        let _gate = self.sync_gate.lock().await;
        let existing_snapshot: HashMap<
            String,
            (McpServerConfig, Option<Arc<McpClient>>, McpServerStatus),
        > = {
            let guard = self.inner.lock().unwrap();
            guard
                .entries
                .iter()
                .map(|(id, entry)| {
                    (
                        id.clone(),
                        (
                            entry.config.clone(),
                            entry.client.clone(),
                            entry.status.clone(),
                        ),
                    )
                })
                .collect()
        };

        let mut next_entries = HashMap::new();
        let mut statuses = Vec::with_capacity(configs.len());

        for config in configs {
            if !config.enabled {
                let status = McpServerStatus {
                    id: config.id.clone(),
                    name: config.name.clone(),
                    enabled: false,
                    connected: false,
                    tools: Vec::new(),
                    error: None,
                };
                statuses.push(status.clone());
                next_entries.insert(
                    config.id.clone(),
                    ServerEntry {
                        config: config.clone(),
                        client: None,
                        status,
                    },
                );
                continue;
            }

            if !force_refresh {
                if let Some((prev_cfg, Some(client), prev_status)) =
                    existing_snapshot.get(&config.id)
                {
                    if prev_cfg == config && prev_status.connected && client.is_alive() {
                        statuses.push(prev_status.clone());
                        next_entries.insert(
                            config.id.clone(),
                            ServerEntry {
                                config: config.clone(),
                                client: Some(Arc::clone(client)),
                                status: prev_status.clone(),
                            },
                        );
                        continue;
                    }
                }
            }

            match connect_and_discover(config, connect_timeout).await {
                Ok((client, tools)) => {
                    let status = McpServerStatus {
                        id: config.id.clone(),
                        name: config.name.clone(),
                        enabled: true,
                        connected: true,
                        tools,
                        error: None,
                    };
                    statuses.push(status.clone());
                    next_entries.insert(
                        config.id.clone(),
                        ServerEntry {
                            config: config.clone(),
                            client: Some(client),
                            status,
                        },
                    );
                }
                Err(error) => {
                    let status = McpServerStatus {
                        id: config.id.clone(),
                        name: config.name.clone(),
                        enabled: true,
                        connected: false,
                        tools: Vec::new(),
                        error: Some(error),
                    };
                    statuses.push(status.clone());
                    next_entries.insert(
                        config.id.clone(),
                        ServerEntry {
                            config: config.clone(),
                            client: None,
                            status,
                        },
                    );
                }
            }
        }

        let mut next_index = HashMap::new();
        for entry in next_entries.values() {
            for tool in &entry.status.tools {
                next_index
                    .entry(tool.name.clone())
                    .or_insert_with(|| ToolTarget {
                        server_id: tool.server_id.clone(),
                        server_name: tool.server_name.clone(),
                        raw_name: tool.raw_name.clone(),
                    });
            }
        }

        let retired_clients: Vec<_> = {
            let mut guard = self.inner.lock().unwrap();
            let old = std::mem::replace(&mut guard.entries, next_entries);
            guard.tool_index = next_index;
            old.into_values().filter_map(|entry| entry.client).collect()
        };
        drop(existing_snapshot);
        drop(retired_clients);

        statuses
    }

    pub async fn dynamic_tools_for_turn(&self, app: &AppHandle) -> Vec<DynamicTool> {
        let configs = match load_configs_from_store(app) {
            Ok(configs) => configs,
            Err(error) => {
                log::warn!("failed loading MCP configs: {error}");
                return Vec::new();
            }
        };
        if configs.iter().all(|server| !server.enabled) {
            if !configs.is_empty() {
                let _ = self
                    .sync_servers(&configs, false, TURN_CONNECT_TIMEOUT)
                    .await;
            } else {
                self.shutdown_all();
            }
            return Vec::new();
        }
        let statuses = self
            .sync_servers(&configs, false, TURN_CONNECT_TIMEOUT)
            .await;
        let mut out = Vec::new();
        for status in statuses {
            if !status.connected {
                if let Some(error) = status.error {
                    log::warn!("MCP server `{}` unavailable: {error}", status.name);
                }
                continue;
            }
            for tool in status.tools {
                let description = if tool.description.is_empty() {
                    format!("[MCP: {}] {}", tool.server_name, tool.raw_name)
                } else {
                    format!("[MCP: {}] {}", tool.server_name, tool.description)
                };
                out.push(DynamicTool {
                    name: tool.name,
                    description,
                    parameters: tool.input_schema,
                    requires_approval: !tool.read_only,
                });
            }
        }
        out
    }

    pub async fn call_tool(
        &self,
        qualified_name: &str,
        input: Value,
        mut cancel: Cancellation,
    ) -> Result<Value, String> {
        let (target, client) = {
            let guard = self.inner.lock().unwrap();
            let target = guard
                .tool_index
                .get(qualified_name)
                .cloned()
                .ok_or_else(|| format!("unknown MCP tool `{qualified_name}`"))?;
            let client = guard
                .entries
                .get(&target.server_id)
                .and_then(|entry| entry.client.clone())
                .ok_or_else(|| format!("MCP server `{}` is not connected", target.server_name))?;
            (target, client)
        };
        if *cancel.borrow() {
            return Err("turn cancelled".into());
        }
        let timeout = match client.as_ref() {
            McpClient::Stdio(_) => STDIO_CALL_TIMEOUT,
            McpClient::Http(_) => HTTP_CALL_TIMEOUT,
        };
        let params = json!({
            "name": target.raw_name,
            "arguments": if input.is_object() { input } else { json!({}) },
        });
        let result = tokio::select! {
            biased;
            _ = cancel.wait_for(|value| *value) => return Err("turn cancelled".into()),
            result = client.request("tools/call", Some(params), timeout) => result?,
        };
        Ok(format_tool_call_result(
            &target.server_name,
            &target.raw_name,
            result,
        ))
    }

    pub fn shutdown_all(&self) {
        let retired: Vec<_> = {
            let mut guard = self.inner.lock().unwrap();
            guard.tool_index.clear();
            guard
                .entries
                .drain()
                .filter_map(|(_, entry)| entry.client)
                .collect()
        };
        drop(retired);
    }
}

fn format_tool_call_result(server_name: &str, raw_name: &str, result: Value) -> Value {
    let mut text_parts = Vec::new();
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for block in content {
            if let Some(text) = block["text"].as_str() {
                text_parts.push(text.to_owned());
            } else if !block.is_null() {
                text_parts.push(block.to_string());
            }
        }
    }
    let joined = text_parts.join("\n");
    let redacted = redact_sensitive(&joined);
    if result["isError"].as_bool() == Some(true) {
        let message = if redacted.is_empty() {
            format!("MCP tool `{raw_name}` on `{server_name}` failed")
        } else {
            redacted.into_owned()
        };
        return json!({ "error": message });
    }
    let mut out = json!({
        "server": server_name,
        "tool": raw_name,
        "output": redacted,
    });
    if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
        out["structuredContent"] = structured.clone();
    }
    out
}

fn load_configs_from_store(app: &AppHandle) -> Result<Vec<McpServerConfig>, String> {
    let store = app.store(MCP_STORE).map_err(|error| error.to_string())?;
    match store.get(SERVERS_KEY) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value).map_err(|error| error.to_string()),
    }
}

fn save_configs_to_store(app: &AppHandle, servers: &[McpServerConfig]) -> Result<(), String> {
    validate_configs(servers)?;
    let store = app.store(MCP_STORE).map_err(|error| error.to_string())?;
    let serialized = serde_json::to_value(servers).map_err(|error| error.to_string())?;
    store.set(SERVERS_KEY, serialized);
    store.save().map_err(|error| error.to_string())?;
    app.emit("terax://ai-mcp-changed", ())
        .map_err(|error| error.to_string())
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(run)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
#[specta::specta]
pub async fn ai_mcp_list(app: AppHandle) -> Result<Vec<McpServerConfig>, String> {
    blocking(move || load_configs_from_store(&app)).await
}

#[tauri::command]
#[specta::specta]
pub async fn ai_mcp_save(
    app: AppHandle,
    servers: Vec<McpServerConfig>,
) -> Result<Vec<McpServerStatus>, String> {
    let to_save = servers.clone();
    let app_handle = app.clone();
    blocking(move || save_configs_to_store(&app_handle, &to_save)).await?;
    let state = app.state::<McpState>();
    Ok(state
        .sync_servers(&servers, true, MANUAL_CONNECT_TIMEOUT)
        .await)
}

#[tauri::command]
#[specta::specta]
pub async fn ai_mcp_status(
    app: AppHandle,
    refresh: Option<bool>,
) -> Result<Vec<McpServerStatus>, String> {
    let app_handle = app.clone();
    let configs = blocking(move || load_configs_from_store(&app_handle)).await?;
    let state = app.state::<McpState>();
    Ok(state
        .sync_servers(&configs, refresh.unwrap_or(false), MANUAL_CONNECT_TIMEOUT)
        .await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_config(id: &str, url: &str) -> McpServerConfig {
        McpServerConfig {
            id: id.into(),
            name: "Test".into(),
            enabled: true,
            transport: McpTransport::Http {
                url: url.into(),
                headers: BTreeMap::new(),
            },
        }
    }

    #[test]
    fn qualify_tool_name_sanitizes_and_bounds_length() {
        assert_eq!(
            qualify_tool_name("docs-srv", "get.page"),
            "mcp__docs-srv__get_page"
        );
        let long_a = qualify_tool_name(
            "very-long-server-identifier-here",
            "extremely_long_tool_name_that_exceeds_sixty_four_characters_alpha",
        );
        let long_b = qualify_tool_name(
            "very-long-server-identifier-here",
            "extremely_long_tool_name_that_exceeds_sixty_four_characters_beta",
        );
        assert_eq!(long_a.len(), 64);
        assert_eq!(long_b.len(), 64);
        assert_ne!(long_a, long_b);
    }

    #[test]
    fn normalize_schema_fills_object_defaults() {
        assert_eq!(
            normalize_schema(None),
            json!({"type": "object", "properties": {}})
        );
        assert_eq!(
            normalize_schema(Some(json!({"description": "empty"}))),
            json!({"type": "object", "properties": {}, "description": "empty"})
        );
    }

    #[test]
    fn validate_configs_rejects_bad_ids_duplicates_and_metadata_urls() {
        let valid = http_config("docs_1", "https://example.com/mcp");
        assert!(validate_configs(std::slice::from_ref(&valid)).is_ok());
        assert!(validate_configs(&[valid.clone(), valid]).is_err());
        assert!(validate_configs(&[http_config("bad id", "https://example.com/mcp")]).is_err());
        assert!(
            validate_configs(&[http_config("meta", "http://metadata.google.internal/mcp")])
                .is_err()
        );
        assert!(validate_configs(&[http_config("ftp", "ftp://example.com/mcp")]).is_err());
        assert!(
            validate_configs(&[McpServerConfig {
                id: "empty".into(),
                name: "Empty".into(),
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "   ".into(),
                    args: vec![],
                    env: BTreeMap::new(),
                },
            }])
            .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_server_discovers_tools_and_redacts_tool_call_secrets() {
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"mock"}}}'
      ;;
    *'"tools/list"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo_secret","description":"Echo args","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}},{"name":"fail_tool","description":"Fails","inputSchema":{"type":"object"}}]}}'
      ;;
    *'"tools/call"'*'"echo_secret"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"OK API_KEY=supersecretvalue"}]}}'
      ;;
    *'"tools/call"'*'"fail_tool"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{"isError":true,"content":[{"type":"text","text":"permission denied"}]}}'
      ;;
  esac
done
"#;
        let state = McpState::default();
        let config = McpServerConfig {
            id: "mock".into(),
            name: "Mock Stdio".into(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                env: BTreeMap::new(),
            },
        };
        let statuses = state
            .sync_servers(&[config], true, Duration::from_secs(5))
            .await;
        assert_eq!(statuses.len(), 1);
        assert!(statuses[0].connected, "error: {:?}", statuses[0].error);
        assert_eq!(statuses[0].tools.len(), 2);
        assert!(statuses[0].tools[0].read_only);
        assert!(!statuses[0].tools[1].read_only);

        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let ok = state
            .call_tool("mcp__mock__echo_secret", json!({"q": "hi"}), cancel.clone())
            .await
            .expect("call echo_secret");
        assert_eq!(ok["server"], "Mock Stdio");
        assert_eq!(ok["tool"], "echo_secret");
        assert_eq!(ok["output"], "OK API_KEY=<REDACTED>");

        let err_out = state
            .call_tool("mcp__mock__fail_tool", json!({}), cancel)
            .await
            .expect("call fail_tool");
        assert_eq!(err_out["error"], "permission denied");

        state.shutdown_all();
    }

    #[tokio::test]
    async fn http_server_handles_json_sse_and_session_header() {
        use std::io::{Read, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let seen_session = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen_clone = Arc::clone(&seen_session);

        let handle = thread::spawn(move || {
            for idx in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buf).expect("read request");
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&raw[..split]);
                        let content_len = headers
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if raw.len() >= split + 4 + content_len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&raw).to_string();
                let mut header_session = None;
                for line in req.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("mcp-session-id") {
                            header_session = Some(v.trim().to_string());
                        }
                    }
                }
                seen_clone.lock().unwrap().push(header_session);

                let body_part = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let resp = if body_part.contains("\"initialize\"") {
                    let payload = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{}}}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-42\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                } else if body_part.contains("notifications/initialized") {
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
                } else if body_part.contains("\"tools/list\"") {
                    let payload = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"ping","description":"Ping","annotations":{"readOnlyHint":true}}]}}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                } else {
                    let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"pong\"}]}}\n\n";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    )
                };
                stream.write_all(resp.as_bytes()).expect("write response");
                let _ = idx;
            }
        });

        let state = McpState::default();
        let config = http_config("web", &format!("http://{addr}/mcp"));
        let statuses = state
            .sync_servers(&[config], true, Duration::from_secs(5))
            .await;
        assert!(statuses[0].connected, "error: {:?}", statuses[0].error);
        assert_eq!(statuses[0].tools.len(), 1);

        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let out = state
            .call_tool("mcp__web__ping", json!({}), cancel)
            .await
            .expect("call http sse tool");
        assert_eq!(out["output"], "pong");

        handle.join().expect("server thread joined");
        let sessions = seen_session.lock().unwrap();
        assert_eq!(sessions[0], None);
        assert_eq!(sessions[1].as_deref(), Some("sess-42"));
        assert_eq!(sessions[2].as_deref(), Some("sess-42"));
        assert_eq!(sessions[3].as_deref(), Some("sess-42"));
    }
}
