use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};
use terax_control_protocol::{
    ControlRequest, ControlResponse, METHOD_BROWSER_CLICK, METHOD_BROWSER_CLOSE,
    METHOD_BROWSER_EVAL, METHOD_BROWSER_FILL, METHOD_BROWSER_GOTO, METHOD_BROWSER_LIST,
    METHOD_BROWSER_NAV, METHOD_BROWSER_OPEN, METHOD_BROWSER_SCREENSHOT, METHOD_BROWSER_SCROLL,
    METHOD_BROWSER_SELECT, METHOD_BROWSER_SNAPSHOT, METHOD_BROWSER_TYPE, METHOD_BROWSER_WAIT,
    METHOD_ORCH_GATE_CREATE, METHOD_ORCH_GATE_LIST, METHOD_ORCH_GATE_RESOLVE,
    METHOD_ORCH_GATE_WAIT, METHOD_ORCH_MESSAGE_ASK, METHOD_ORCH_MESSAGE_CHECK,
    METHOD_ORCH_MESSAGE_REPLY, METHOD_ORCH_MESSAGE_SEND, METHOD_ORCH_RUN_CLOSE,
    METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST, METHOD_ORCH_RUN_SHOW, METHOD_ORCH_TASK_CREATE,
    METHOD_ORCH_TASK_LIST, METHOD_ORCH_TASK_UPDATE, METHOD_ORCH_WORKER_ABANDON,
    METHOD_ORCH_WORKER_DONE, METHOD_ORCH_WORKER_HEARTBEAT, METHOD_ORCH_WORKER_LIST,
    METHOD_ORCH_WORKER_READ, METHOD_ORCH_WORKER_RELEASE, METHOD_ORCH_WORKER_RETAIN,
    METHOD_ORCH_WORKER_SHOW, METHOD_ORCH_WORKER_START, METHOD_ORCH_WORKER_STOP,
    METHOD_PROJECT_LIST, METHOD_SPACE_FOCUS, METHOD_SPACE_LIST,
    METHOD_TERMINAL_CLOSE, METHOD_TERMINAL_CREATE, METHOD_TERMINAL_LIST, METHOD_TERMINAL_READ,
    METHOD_TERMINAL_SEND, METHOD_TERMINAL_SPLIT, METHOD_TERMINAL_WAIT, METHOD_WORKTREE_ARCHIVE,
    METHOD_WORKTREE_CREATE, METHOD_WORKTREE_LIST, METHOD_WORKTREE_OPEN,
};
use terax_state::agents::reducer::AgentState;
use terax_state::workspace::pane::SplitDir;

use crate::modules::agent_state::{self, PtyAgentSummary};
use crate::modules::browser::platform::{self, ScreenshotFormat};
use crate::modules::browser::policy::{self, ValidatedTarget};
use crate::modules::browser::{
    self, BROWSER_SUBTAB_CLOSED_EVENT, BrowserState, BrowserStateSnapshot, BrowserSubTabClosedEvent,
    SubTabId, SubTabKey, automation,
};
use crate::modules::fs::to_canon;
use crate::modules::git::task_worktree::{
    self, TaskBase, TaskCreateRequest, TaskRecord, TaskStatus,
};
use crate::modules::git::worktree::RemoveBlocker;
use crate::modules::projects::{ProjectView, ProjectsState, list_projects_blocking};
use crate::modules::pty::PtyState;
use crate::modules::workspace::{WorkspaceEnv, WorkspaceRegistry};
use crate::modules::workspace_state::{self, SpaceSummary, TerminalPaneRecord};

const MAX_NAME_LEN: usize = 120;
const DEFAULT_READ_LINES: u32 = 200;
const MAX_READ_LINES: u32 = 2_000;
const MAX_TAIL_BYTES: usize = 512 * 1024;
const MAX_SEND_BYTES: usize = 32 * 1024;
const MAX_PATTERN_BYTES: usize = 1024;
const MAX_REGEX_SIZE: usize = 256 * 1024;
const DEFAULT_WAIT_READY_MS: u64 = 3_000;
const DEFAULT_CMD_WAIT_READY_MS: u64 = 5_000;
const MAX_WAIT_READY_MS: u64 = 30_000;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
const MIN_WAIT_TIMEOUT_MS: u64 = 500;
const MAX_WAIT_TIMEOUT_MS: u64 = 290_000;
const DEFAULT_IDLE_MS: u64 = 1_500;
const MIN_IDLE_MS: u64 = 200;
const MAX_IDLE_MS: u64 = 60_000;
const TUI_AGENT_SETTLE_MS: u64 = 300;
const DEFAULT_BROWSER_WAIT_READY_MS: u64 = 5_000;
const DEFAULT_EVAL_TIMEOUT_MS: u64 = 10_000;
const MIN_EVAL_TIMEOUT_MS: u64 = 500;
const MAX_EVAL_TIMEOUT_MS: u64 = 60_000;
const MAX_SCREENSHOT_BASE64_BYTES: usize = 700 * 1024;
const MAX_SCREENSHOT_WIDTH_PX: f64 = 8_192.0;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeListParams {
    project: Option<String>,
    #[serde(default)]
    include_archived: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeCreateParams {
    project: String,
    name: String,
    base: Option<String>,
    #[serde(default)]
    open: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeTargetParams {
    target: String,
    project: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeArchiveParams {
    target: String,
    project: Option<String>,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpaceFocusParams {
    space_id: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalListParams {
    space_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalCreateParams {
    space_id: Option<String>,
    cwd: Option<String>,
    title: Option<String>,
    command: Option<String>,
    focus: Option<bool>,
    wait_ready_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalSplitParams {
    pane_id: Option<u32>,
    direction: Option<String>,
    wait_ready_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalReadParams {
    pane_id: u32,
    lines: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalSendParams {
    pane_id: u32,
    text: Option<String>,
    keys: Option<String>,
    #[serde(default)]
    enter: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalWaitParams {
    pane_id: u32,
    #[serde(rename = "for")]
    condition: String,
    pattern: Option<String>,
    idle_ms: Option<u64>,
    timeout_ms: Option<u64>,
    lines: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalCloseParams {
    pane_id: u32,
    #[serde(default)]
    force: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TerminalListEntry {
    #[serde(flatten)]
    record: TerminalPaneRecord,
    pty_id: Option<u32>,
    alive: bool,
    shell_pid: Option<u32>,
    shell_program: Option<String>,
    has_foreground_process: bool,
    has_foreground_job: bool,
    last_output_ms_ago: Option<u64>,
    agent: Option<PtyAgentSummary>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserListParams {
    space_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserOpenParams {
    url: String,
    space_id: Option<String>,
    focus: Option<bool>,
    wait_ready_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserGotoParams {
    url: String,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserNavParams {
    action: String,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserSnapshotParams {
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
    max_elements: Option<usize>,
    max_text_bytes: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserClickParams {
    target: String,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserFillParams {
    target: String,
    value: String,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserTypeParams {
    target: String,
    text: String,
    #[serde(default)]
    enter: bool,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserSelectParams {
    target: String,
    value: String,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserScrollParams {
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
    to: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    delta_x: Option<f64>,
    delta_y: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserEvalParams {
    script: String,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserWaitParams {
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
    #[serde(rename = "for")]
    condition: String,
    selector: Option<String>,
    text: Option<String>,
    url: Option<String>,
    timeout_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserScreenshotParams {
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
    out: Option<String>,
    format: Option<String>,
    max_width: Option<f64>,
    #[serde(default)]
    base64: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserCloseParams {
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeEntryView {
    project_id: String,
    project_name: String,
    space_id: Option<String>,
    #[serde(flatten)]
    worktree: TaskRecord,
}

#[derive(Debug)]
pub(crate) struct ApiError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl ApiError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub(crate) fn dispatch(request: ControlRequest, app: &AppHandle) -> ControlResponse {
    let id = request.id.clone();
    let caller_pane_id = request.caller.pane_id;
    let outcome = match request.method.as_str() {
        METHOD_PROJECT_LIST => handle_project_list(app),
        METHOD_WORKTREE_LIST => handle_worktree_list(app, request.params),
        METHOD_WORKTREE_CREATE => handle_worktree_create(app, request.params),
        METHOD_WORKTREE_OPEN => handle_worktree_open(app, request.params),
        METHOD_WORKTREE_ARCHIVE => handle_worktree_archive(app, request.params),
        METHOD_SPACE_LIST => handle_space_list(app),
        METHOD_SPACE_FOCUS => handle_space_focus(app, request.params),
        METHOD_TERMINAL_LIST => handle_terminal_list(app, request.params, caller_pane_id),
        METHOD_TERMINAL_CREATE => handle_terminal_create(app, request.params),
        METHOD_TERMINAL_SPLIT => handle_terminal_split(app, request.params, caller_pane_id),
        METHOD_TERMINAL_READ => handle_terminal_read(app, request.params),
        METHOD_TERMINAL_SEND => handle_terminal_send(app, request.params),
        METHOD_TERMINAL_WAIT => handle_terminal_wait(app, request.params),
        METHOD_TERMINAL_CLOSE => handle_terminal_close(app, request.params),
        METHOD_BROWSER_LIST => handle_browser_list(app, request.params),
        METHOD_BROWSER_OPEN => handle_browser_open(app, request.params),
        METHOD_BROWSER_GOTO => handle_browser_goto(app, request.params),
        METHOD_BROWSER_NAV => handle_browser_nav(app, request.params),
        METHOD_BROWSER_SNAPSHOT => handle_browser_snapshot(app, request.params),
        METHOD_BROWSER_CLICK => handle_browser_click(app, request.params),
        METHOD_BROWSER_FILL => handle_browser_fill(app, request.params),
        METHOD_BROWSER_TYPE => handle_browser_type(app, request.params),
        METHOD_BROWSER_SELECT => handle_browser_select(app, request.params),
        METHOD_BROWSER_SCROLL => handle_browser_scroll(app, request.params),
        METHOD_BROWSER_EVAL => handle_browser_eval(app, request.params),
        METHOD_BROWSER_WAIT => handle_browser_wait(app, request.params),
        METHOD_BROWSER_SCREENSHOT => handle_browser_screenshot(app, request.params),
        METHOD_BROWSER_CLOSE => handle_browser_close(app, request.params),
        METHOD_ORCH_RUN_CREATE
        | METHOD_ORCH_RUN_LIST
        | METHOD_ORCH_RUN_SHOW
        | METHOD_ORCH_RUN_CLOSE
        | METHOD_ORCH_TASK_CREATE
        | METHOD_ORCH_TASK_LIST
        | METHOD_ORCH_TASK_UPDATE
        | METHOD_ORCH_MESSAGE_SEND
        | METHOD_ORCH_MESSAGE_CHECK
        | METHOD_ORCH_MESSAGE_ASK
        | METHOD_ORCH_MESSAGE_REPLY
        | METHOD_ORCH_WORKER_DONE
        | METHOD_ORCH_GATE_CREATE
        | METHOD_ORCH_GATE_LIST
        | METHOD_ORCH_GATE_RESOLVE
        | METHOD_ORCH_GATE_WAIT => {
            crate::modules::orchestration::dispatch_core_for_app(
                app,
                &request.method,
                request.params,
                caller_pane_id,
            )
            .map_err(|err| ApiError::new(err.code(), err.to_string()))
        }
        METHOD_ORCH_WORKER_START
        | METHOD_ORCH_WORKER_LIST
        | METHOD_ORCH_WORKER_SHOW
        | METHOD_ORCH_WORKER_READ
        | METHOD_ORCH_WORKER_STOP
        | METHOD_ORCH_WORKER_RELEASE
        | METHOD_ORCH_WORKER_HEARTBEAT
        | METHOD_ORCH_WORKER_RETAIN
        | METHOD_ORCH_WORKER_ABANDON => {
            crate::modules::orchestration::dispatch_worker_for_app(
                app,
                &request.method,
                request.params,
                caller_pane_id,
            )
            .map_err(|err| ApiError::new(err.code(), err.to_string()))
        }
        _ => {
            return ControlResponse::failure(id, "unknown_method", "unknown control method");
        }
    };
    match outcome {
        Ok(result) => ControlResponse::success(id, result),
        Err(err) => ControlResponse::failure(id, err.code, err.message),
    }
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, ApiError> {
    serde_json::from_value(params)
        .map_err(|err| ApiError::new("invalid_params", format!("invalid parameters: {err}")))
}

pub(crate) fn projects_state(app: &AppHandle) -> Result<ProjectsState, ApiError> {
    app.try_state::<ProjectsState>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| ApiError::new("internal_error", "projects registry is unavailable"))
}

pub(crate) fn home_dir() -> Result<std::path::PathBuf, ApiError> {
    dirs::home_dir().ok_or_else(|| ApiError::new("internal_error", "home directory unavailable"))
}

fn handle_project_list(app: &AppHandle) -> Result<Value, ApiError> {
    let state = projects_state(app)?;
    let snapshot =
        list_projects_blocking(app, &state).map_err(|e| ApiError::new("internal_error", e))?;
    serde_json::to_value(snapshot)
        .map_err(|e| ApiError::new("internal_error", format!("serialize projects: {e}")))
}

pub(crate) fn canon_or_string(raw: &str) -> String {
    let trimmed = raw.trim();
    std::fs::canonicalize(trimmed)
        .map(to_canon)
        .unwrap_or_else(|_| trimmed.to_owned())
}

pub(crate) fn resolve_project<'a>(
    projects: &'a [ProjectView],
    selector: &str,
) -> Result<&'a ProjectView, ApiError> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new("invalid_params", "project selector is empty"));
    }
    if let Some(exact_id) = projects.iter().find(|p| p.id == trimmed) {
        return Ok(exact_id);
    }
    let canon = canon_or_string(trimmed);
    if let Some(by_root) = projects
        .iter()
        .find(|p| canon_or_string(&p.root) == canon || p.root == trimmed)
    {
        return Ok(by_root);
    }
    let name_matches: Vec<&ProjectView> = projects
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case(trimmed))
        .collect();
    match name_matches.len() {
        1 => Ok(name_matches[0]),
        0 => Err(ApiError::new(
            "project_not_found",
            format!("no registered project matching '{trimmed}'"),
        )),
        _ => {
            let candidates: Vec<String> = name_matches
                .iter()
                .map(|p| format!("{} ({})", p.id, p.root))
                .collect();
            Err(ApiError::new(
                "ambiguous_project",
                format!(
                    "multiple projects named '{trimmed}': {}",
                    candidates.join(", ")
                ),
            ))
        }
    }
}

fn space_lookup(spaces: &[SpaceSummary]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for space in spaces {
        if let Some(root) = &space.root {
            map.insert(canon_or_string(root), space.id.clone());
        }
    }
    map
}

fn handle_worktree_list(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: WorktreeListParams = if raw_params.is_null() {
        WorktreeListParams::default()
    } else {
        parse_params(raw_params)?
    };
    let state = projects_state(app)?;
    let snapshot =
        list_projects_blocking(app, &state).map_err(|e| ApiError::new("internal_error", e))?;
    let selected: Vec<&ProjectView> = match params.project.as_deref() {
        Some(sel) => vec![resolve_project(&snapshot.projects, sel)?],
        None => snapshot.projects.iter().filter(|p| p.exists).collect(),
    };
    let home = home_dir()?;
    let registry = app.state::<WorkspaceRegistry>();
    let spaces = workspace_state::list_spaces(app).unwrap_or_default();
    let space_by_root = space_lookup(&spaces);

    let mut out = Vec::new();
    for project in selected {
        if !Path::new(&project.root).is_dir() {
            if params.project.is_some() {
                return Err(ApiError::new(
                    "path_not_found",
                    format!("project folder does not exist: {}", project.root),
                ));
            }
            continue;
        }
        let records = match task_worktree::list(&registry, &project.root, &WorkspaceEnv::Local, &home)
        {
            Ok(records) => records,
            Err(err) if params.project.is_some() => {
                return Err(ApiError::new("git_error", err.to_string()));
            }
            Err(_) => continue,
        };
        for record in records {
            if !params.include_archived
                && (record.status == TaskStatus::Archived
                    || !std::path::Path::new(&record.path).exists())
            {
                continue;
            }
            let space_id = space_by_root.get(&canon_or_string(&record.path)).cloned();
            out.push(WorktreeEntryView {
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                space_id,
                worktree: record,
            });
        }
    }
    Ok(json!({ "worktrees": out }))
}

pub(crate) fn parse_task_base(raw: Option<&str>) -> Result<Option<TaskBase>, ApiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if let Some(branch) = trimmed.strip_prefix("origin/") {
        if branch.is_empty() {
            return Err(ApiError::new(
                "invalid_params",
                "origin branch name must not be empty",
            ));
        }
        return Ok(Some(TaskBase::Origin {
            branch: branch.to_owned(),
        }));
    }
    Ok(Some(TaskBase::Branch {
        name: trimmed.to_owned(),
    }))
}

fn handle_worktree_create(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: WorktreeCreateParams = parse_params(raw_params)?;
    let name = params.name.trim();
    if name.is_empty() || name.len() > MAX_NAME_LEN || name.contains('\0') {
        return Err(ApiError::new(
            "invalid_params",
            format!("worktree name must be 1-{MAX_NAME_LEN} valid characters"),
        ));
    }
    let state = projects_state(app)?;
    let snapshot =
        list_projects_blocking(app, &state).map_err(|e| ApiError::new("internal_error", e))?;
    let project = resolve_project(&snapshot.projects, &params.project)?;
    let base = parse_task_base(params.base.as_deref())?;
    let home = home_dir()?;
    let registry = app.state::<WorkspaceRegistry>();

    let created = task_worktree::create(
        &registry,
        &project.root,
        &TaskCreateRequest {
            name: name.to_owned(),
            base,
        },
        &WorkspaceEnv::Local,
        &home,
    )
    .map_err(|e| ApiError::new("git_error", e.to_string()))?;

    let _ = registry.authorize(&created.task.path);
    crate::modules::git::watch::emit_worktrees_changed(app, &project.root);
    let space = if params.open {
        let (summary, _) = workspace_state::open_worktree_space(
            app,
            Some(project.id.clone()),
            created.task.name.clone(),
            created.task.path.clone(),
        )
        .map_err(|e| ApiError::new("workspace_error", e))?;
        Some(summary)
    } else {
        None
    };

    Ok(json!({
        "projectId": project.id,
        "projectName": project.name,
        "worktree": created.task,
        "space": space,
    }))
}

fn resolve_worktree<'a>(
    candidates: &'a [(&'a ProjectView, TaskRecord)],
    selector: &str,
) -> Result<&'a (&'a ProjectView, TaskRecord), ApiError> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            "invalid_params",
            "worktree target is required",
        ));
    }
    if let Some(by_id) = candidates.iter().find(|(_, t)| t.id == trimmed) {
        return Ok(by_id);
    }
    let canon = canon_or_string(trimmed);
    if let Some(by_path) = candidates
        .iter()
        .find(|(_, t)| canon_or_string(&t.path) == canon || t.path == trimmed)
    {
        return Ok(by_path);
    }
    let by_name: Vec<&(&ProjectView, TaskRecord)> = candidates
        .iter()
        .filter(|(_, t)| t.name.eq_ignore_ascii_case(trimmed))
        .collect();
    match by_name.len() {
        1 => Ok(by_name[0]),
        0 => Err(ApiError::new(
            "worktree_not_found",
            format!("no worktree matching '{trimmed}'"),
        )),
        _ => {
            let matches: Vec<String> = by_name
                .iter()
                .map(|(p, t)| format!("{} ({}/{})", t.id, p.name, t.name))
                .collect();
            Err(ApiError::new(
                "ambiguous_worktree",
                format!(
                    "multiple worktrees match '{trimmed}': {}",
                    matches.join(", ")
                ),
            ))
        }
    }
}

fn collect_project_worktrees<'a>(
    app: &AppHandle,
    projects: &'a [ProjectView],
    project_filter: Option<&str>,
) -> Result<Vec<(&'a ProjectView, TaskRecord)>, ApiError> {
    let selected: Vec<&ProjectView> = match project_filter {
        Some(sel) => vec![resolve_project(projects, sel)?],
        None => projects.iter().filter(|p| p.exists).collect(),
    };
    let home = home_dir()?;
    let registry = app.state::<WorkspaceRegistry>();
    let mut all = Vec::new();
    for project in selected {
        if !Path::new(&project.root).is_dir() {
            continue;
        }
        if let Ok(records) =
            task_worktree::list(&registry, &project.root, &WorkspaceEnv::Local, &home)
        {
            for record in records {
                all.push((project, record));
            }
        }
    }
    Ok(all)
}

fn handle_worktree_open(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: WorktreeTargetParams = parse_params(raw_params)?;
    let state = projects_state(app)?;
    let snapshot =
        list_projects_blocking(app, &state).map_err(|e| ApiError::new("internal_error", e))?;
    let all = collect_project_worktrees(app, &snapshot.projects, params.project.as_deref())?;
    let (project, task) = resolve_worktree(&all, &params.target)?;
    if task.status == TaskStatus::Archived {
        return Err(ApiError::new(
            "worktree_archived",
            format!("worktree '{}' is archived and cannot be opened", task.name),
        ));
    }
    let (space, created) = workspace_state::open_worktree_space(
        app,
        Some(project.id.clone()),
        task.name.clone(),
        task.path.clone(),
    )
    .map_err(|e| ApiError::new("workspace_error", e))?;

    Ok(json!({
        "projectId": project.id,
        "projectName": project.name,
        "worktree": task,
        "space": space,
        "created": created,
    }))
}

fn blocker_label(blocker: &RemoveBlocker) -> &'static str {
    match blocker {
        RemoveBlocker::Locked => "locked",
        RemoveBlocker::Dirty => "uncommitted edits",
        RemoveBlocker::Unmerged => "unmerged commits",
        RemoveBlocker::Ignored => "untracked ignored files",
        RemoveBlocker::Inconclusive => "safety check inconclusive",
    }
}

fn handle_worktree_archive(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: WorktreeArchiveParams = parse_params(raw_params)?;
    let state = projects_state(app)?;
    let snapshot =
        list_projects_blocking(app, &state).map_err(|e| ApiError::new("internal_error", e))?;
    let all = collect_project_worktrees(app, &snapshot.projects, params.project.as_deref())?;
    let (project, task) = resolve_worktree(&all, &params.target)?;
    if task.status == TaskStatus::Archived {
        return Err(ApiError::new(
            "worktree_archived",
            format!("worktree '{}' is already archived", task.name),
        ));
    }
    let home = home_dir()?;
    let registry = app.state::<WorkspaceRegistry>();
    let archive = task_worktree::archive(
        &registry,
        &project.root,
        &task.id,
        params.force,
        &WorkspaceEnv::Local,
        &home,
    )
    .map_err(|e| ApiError::new("git_error", e.to_string()))?;

    if archive.removal.removed {
        crate::modules::git::watch::emit_worktrees_changed(app, &project.root);
    }

    if !params.force && !archive.removal.blockers.is_empty() {
        let reasons: Vec<&'static str> = archive
            .removal
            .blockers
            .iter()
            .map(blocker_label)
            .collect();
        return Err(ApiError::new(
            "dirty_worktree",
            format!(
                "worktree '{}' has blockers: {} (re-run with --force to archive anyway)",
                archive.task.name,
                reasons.join(", ")
            ),
        ));
    }

    Ok(json!({
        "projectId": project.id,
        "projectName": project.name,
        "archived": true,
        "worktree": archive.task,
        "removed": archive.removal.removed,
    }))
}

fn handle_space_list(app: &AppHandle) -> Result<Value, ApiError> {
    let spaces = workspace_state::list_spaces(app).map_err(|e| ApiError::new("workspace_error", e))?;
    let active_space_id = spaces
        .iter()
        .find(|s| s.active)
        .map(|s| s.id.clone());
    Ok(json!({
        "spaces": spaces,
        "activeSpaceId": active_space_id,
    }))
}

fn handle_space_focus(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: SpaceFocusParams = parse_params(raw_params)?;
    let space_id = params.space_id.trim();
    if space_id.is_empty() {
        return Err(ApiError::new("invalid_params", "spaceId is required"));
    }
    let space = workspace_state::focus_space(app, space_id).map_err(|err| {
        if err.contains("UnknownSpace") {
            ApiError::new("space_not_found", format!("no space with id '{space_id}'"))
        } else {
            ApiError::new("workspace_error", err)
        }
    })?;
    Ok(json!({ "space": space }))
}

pub(crate) fn map_workspace_err(err: String) -> ApiError {
    if err.contains("UnknownSpace") {
        ApiError::new("space_not_found", "space was not found")
    } else if err.contains("UnknownPane") {
        ApiError::new("terminal_not_found", "terminal pane was not found")
    } else if err.contains("UnknownTab") {
        ApiError::new("browser_not_found", "browser tab was not found")
    } else if err.contains("PrivateTerminal") {
        ApiError::new("private_terminal", "terminal is in Privacy mode")
    } else if err.contains("SplitNotAllowed") {
        ApiError::new(
            "split_not_allowed",
            "cannot split terminal pane (blocks mode or max panes reached)",
        )
    } else if err.contains("RunningProcess") {
        ApiError::new(
            "running_process",
            "terminal has a running foreground process; pass force=true to close",
        )
    } else if err.contains("LastTab") {
        ApiError::new("last_terminal", "cannot close the last tab in the window")
    } else {
        ApiError::new("workspace_error", err)
    }
}

pub(crate) fn poll_pane_pty(app: &AppHandle, pane_id: u32, wait_ms: u64) -> Option<u32> {
    let ptys = app.state::<PtyState>();
    if let Some(id) = ptys.pane_pty("main", pane_id) {
        return Some(id);
    }
    if wait_ms == 0 {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(id) = ptys.pane_pty("main", pane_id) {
            return Some(id);
        }
    }
    None
}

fn parse_split_dir(raw: Option<&str>) -> Result<SplitDir, ApiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(SplitDir::Row);
    };
    match trimmed.to_ascii_lowercase().as_str() {
        "right" | "horizontal" | "row" => Ok(SplitDir::Row),
        "down" | "vertical" | "col" => Ok(SplitDir::Col),
        _ => Err(ApiError::new(
            "invalid_params",
            format!(
                "invalid split direction '{trimmed}'; expected right, down, horizontal, vertical, row, or col"
            ),
        )),
    }
}

fn split_dir_label(dir: SplitDir) -> &'static str {
    match dir {
        SplitDir::Row => "row",
        SplitDir::Col => "col",
    }
}

fn encode_terminal_input(
    text: Option<&str>,
    keys: Option<&str>,
    enter: bool,
) -> Result<Vec<u8>, ApiError> {
    if text.is_some() && keys.is_some() {
        return Err(ApiError::new(
            "invalid_params",
            "pass either text or keys, not both",
        ));
    }
    if text.is_none() && keys.is_none() && !enter {
        return Err(ApiError::new(
            "invalid_params",
            "terminal send requires text, keys, or enter",
        ));
    }
    let mut bytes = Vec::new();
    let mut already_enter = false;
    if let Some(raw_text) = text {
        if raw_text.is_empty() && !enter {
            return Err(ApiError::new(
                "invalid_params",
                "text cannot be empty without enter=true",
            ));
        }
        bytes.extend_from_slice(raw_text.as_bytes());
    } else if let Some(raw_key) = keys {
        let normalized = raw_key.trim().to_ascii_lowercase();
        let seq: &[u8] = match normalized.as_str() {
            "ctrl-c" => b"\x03",
            "ctrl-d" => b"\x04",
            "ctrl-z" => b"\x1a",
            "ctrl-l" => b"\x0c",
            "enter" => {
                already_enter = true;
                b"\r"
            }
            "tab" => b"\t",
            "escape" | "esc" => b"\x1b",
            "up" => b"\x1b[A",
            "down" => b"\x1b[B",
            "right" => b"\x1b[C",
            "left" => b"\x1b[D",
            _ => {
                return Err(ApiError::new(
                    "invalid_params",
                    format!("unsupported key sequence '{raw_key}'"),
                ));
            }
        };
        bytes.extend_from_slice(seq);
    }
    if enter && !already_enter {
        bytes.push(b'\r');
    }
    if bytes.len() > MAX_SEND_BYTES {
        return Err(ApiError::new(
            "invalid_params",
            format!("terminal input exceeds {MAX_SEND_BYTES} bytes"),
        ));
    }
    Ok(bytes)
}

pub(crate) fn truncate_tail_utf8(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    (&text[start..], true)
}

fn evaluate_tui_idle(
    agent: Option<&PtyAgentSummary>,
    agent_armed: bool,
    agent_waiting: bool,
    last_output_ms_ago: u64,
    idle_ms: u64,
) -> Option<&'static str> {
    if let Some(summary) = agent {
        if matches!(summary.state, AgentState::Starting | AgentState::Working) {
            return None;
        }
        if matches!(
            summary.state,
            AgentState::NeedsInput
                | AgentState::NeedsApproval
                | AgentState::Done
                | AgentState::Idle
                | AgentState::Error
        ) && last_output_ms_ago >= TUI_AGENT_SETTLE_MS
        {
            return Some("agent_state");
        }
        return None;
    }
    if agent_armed {
        if agent_waiting && last_output_ms_ago >= TUI_AGENT_SETTLE_MS {
            return Some("agent_waiting");
        }
        return None;
    }
    (last_output_ms_ago >= idle_ms).then_some("output_quiet")
}

fn handle_terminal_list(
    app: &AppHandle,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<Value, ApiError> {
    let params: TerminalListParams = if raw_params.is_null() {
        TerminalListParams::default()
    } else {
        parse_params(raw_params)?
    };
    let filter = params
        .space_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let records = workspace_state::list_terminal_panes(app, filter).map_err(map_workspace_err)?;
    let ptys = app.state::<PtyState>();
    let mut terminals = Vec::with_capacity(records.len());
    for record in records {
        let meta = ptys.pane_meta("main", record.pane_id);
        let agent = meta
            .as_ref()
            .and_then(|m| agent_state::pty_summary(app, "main", m.pty_id));
        terminals.push(TerminalListEntry {
            record,
            pty_id: meta.as_ref().map(|m| m.pty_id),
            alive: meta.as_ref().is_some_and(|m| m.alive),
            shell_pid: meta
                .as_ref()
                .and_then(|m| (m.shell_pid != 0).then_some(m.shell_pid)),
            shell_program: meta.as_ref().map(|m| m.shell_program.clone()),
            has_foreground_process: meta.as_ref().is_some_and(|m| m.has_foreground_process),
            has_foreground_job: meta.as_ref().is_some_and(|m| m.has_foreground_job),
            last_output_ms_ago: meta.as_ref().map(|m| m.last_output_ms_ago),
            agent,
        });
    }
    Ok(json!({
        "terminals": terminals,
        "callerPaneId": caller_pane_id,
    }))
}

fn handle_terminal_create(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: TerminalCreateParams = if raw_params.is_null() {
        TerminalCreateParams::default()
    } else {
        parse_params(raw_params)?
    };
    let space_id = params
        .space_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cwd = params
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(ref title) = params.title {
        if title.contains('\0') || title.trim().chars().count() > MAX_NAME_LEN {
            return Err(ApiError::new(
                "invalid_params",
                format!("title must be at most {MAX_NAME_LEN} characters and must not contain NUL"),
            ));
        }
    }
    let command = params.command;
    if let Some(ref cmd) = command {
        if cmd.is_empty() || cmd.contains('\0') {
            return Err(ApiError::new(
                "invalid_params",
                "command must be non-empty and must not contain NUL",
            ));
        }
        if cmd.len() + 1 > MAX_SEND_BYTES {
            return Err(ApiError::new(
                "invalid_params",
                format!("command exceeds {MAX_SEND_BYTES} bytes"),
            ));
        }
    }

    let focus = params.focus.unwrap_or(true);
    let wait_ms = match (params.wait_ready_ms, command.is_some(), focus) {
        (Some(ms), _, _) => ms.min(MAX_WAIT_READY_MS),
        (None, true, _) => DEFAULT_CMD_WAIT_READY_MS,
        (None, false, true) => DEFAULT_WAIT_READY_MS,
        (None, false, false) => 0,
    };

    let prior_space = workspace_state::active_space_id(app).ok().flatten();
    let mut record = workspace_state::create_terminal_tab(app, space_id, cwd, params.title, focus)
        .map_err(map_workspace_err)?;
    if !record.active_space && (focus || wait_ms > 0) {
        let _ = workspace_state::focus_space(app, &record.space_id);
    }
    let pty_id = poll_pane_pty(app, record.pane_id, wait_ms);
    if !focus {
        if let Some(prev) = prior_space
            .as_deref()
            .filter(|id| *id != record.space_id)
        {
            let _ = workspace_state::focus_space(app, prev);
            record.active_space = false;
        }
    }

    let mut command_sent = false;
    if let Some(cmd) = command {
        let target_pty = pty_id.ok_or_else(|| {
            ApiError::new(
                "terminal_not_ready",
                format!(
                    "terminal pane {} PTY did not become ready within {wait_ms} ms",
                    record.pane_id
                ),
            )
        })?;
        let mut bytes = cmd.into_bytes();
        bytes.push(b'\r');
        app.state::<PtyState>()
            .write_pane_blocking(
                "main",
                record.pane_id,
                Some(target_pty),
                bytes,
                Duration::from_secs(5),
            )
            .map_err(|e| ApiError::new("terminal_error", e))?;
        command_sent = true;
    }

    Ok(json!({
        "terminal": record,
        "ptyId": pty_id,
        "ready": pty_id.is_some(),
        "commandSent": command_sent,
    }))
}

fn handle_terminal_split(
    app: &AppHandle,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<Value, ApiError> {
    let params: TerminalSplitParams = if raw_params.is_null() {
        TerminalSplitParams::default()
    } else {
        parse_params(raw_params)?
    };
    let dir = parse_split_dir(params.direction.as_deref())?;
    let target_pane = params
        .pane_id
        .or(caller_pane_id)
        .or_else(|| workspace_state::active_terminal_pane_id(app).ok().flatten())
        .ok_or_else(|| ApiError::new("terminal_not_found", "no target terminal pane to split"))?;

    let record = workspace_state::split_terminal_pane(app, target_pane, dir)
        .map_err(map_workspace_err)?;
    let wait_ms = params
        .wait_ready_ms
        .unwrap_or(DEFAULT_WAIT_READY_MS)
        .min(MAX_WAIT_READY_MS);
    let pty_id = poll_pane_pty(app, record.pane_id, wait_ms);

    Ok(json!({
        "terminal": record,
        "ptyId": pty_id,
        "ready": pty_id.is_some(),
        "direction": split_dir_label(dir),
    }))
}

fn handle_terminal_read(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: TerminalReadParams = parse_params(raw_params)?;
    let lines = match params.lines {
        Some(0) => {
            return Err(ApiError::new(
                "invalid_params",
                "lines must be between 1 and 2000",
            ));
        }
        Some(n) if n > MAX_READ_LINES => {
            return Err(ApiError::new(
                "invalid_params",
                format!("lines must not exceed {MAX_READ_LINES}"),
            ));
        }
        Some(n) => n,
        None => DEFAULT_READ_LINES,
    };

    let (record, pty_id, maybe_text) =
        workspace_state::read_terminal_pane_tail(app, params.pane_id, lines)
            .map_err(map_workspace_err)?;
    let pty_id = pty_id.ok_or_else(|| {
        ApiError::new(
            "terminal_not_ready",
            format!("terminal pane {} has no live PTY", params.pane_id),
        )
    })?;
    let raw_text = maybe_text.unwrap_or_default();
    let (sliced, truncated) = truncate_tail_utf8(&raw_text, MAX_TAIL_BYTES);
    let line_count = if sliced.is_empty() {
        0
    } else {
        sliced.lines().count()
    };

    Ok(json!({
        "paneId": record.pane_id,
        "tabId": record.tab_id,
        "spaceId": record.space_id,
        "ptyId": pty_id,
        "linesRequested": lines,
        "lineCount": line_count,
        "truncated": truncated,
        "text": sliced,
    }))
}

fn handle_terminal_send(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: TerminalSendParams = parse_params(raw_params)?;
    let bytes = encode_terminal_input(params.text.as_deref(), params.keys.as_deref(), params.enter)?;
    let pane = workspace_state::find_terminal_pane(app, params.pane_id)
        .map_err(map_workspace_err)?
        .ok_or_else(|| {
            ApiError::new(
                "terminal_not_found",
                format!("no terminal pane with id {}", params.pane_id),
            )
        })?;
    if pane.private {
        return Err(ApiError::new(
            "private_terminal",
            "cannot send input to a terminal in Privacy mode",
        ));
    }
    let byte_len = bytes.len();
    let pty_id = app
        .state::<PtyState>()
        .write_pane_blocking("main", params.pane_id, None, bytes, Duration::from_secs(5))
        .map_err(|err| {
            if err == "terminal is not ready" {
                ApiError::new(
                    "terminal_not_ready",
                    format!("terminal pane {} has no live PTY", params.pane_id),
                )
            } else {
                ApiError::new("terminal_error", err)
            }
        })?;
    Ok(json!({
        "paneId": params.pane_id,
        "ptyId": pty_id,
        "bytesWritten": byte_len,
    }))
}

fn handle_terminal_wait(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: TerminalWaitParams = parse_params(raw_params)?;
    let condition = params.condition.trim().to_ascii_lowercase();
    if !matches!(
        condition.as_str(),
        "pattern" | "idle" | "tui-idle" | "exit"
    ) {
        return Err(ApiError::new(
            "invalid_params",
            format!("invalid wait condition '{}'; expected pattern, idle, tui-idle, or exit", params.condition),
        ));
    }
    let lines = match params.lines {
        Some(0) => {
            return Err(ApiError::new(
                "invalid_params",
                format!("lines must be between 1 and {MAX_READ_LINES}"),
            ));
        }
        Some(n) if n > MAX_READ_LINES => {
            return Err(ApiError::new(
                "invalid_params",
                format!("lines must not exceed {MAX_READ_LINES}"),
            ));
        }
        Some(n) => n,
        None => DEFAULT_READ_LINES,
    };
    let compiled_pattern = if condition == "pattern" {
        let pat = params.pattern.as_deref().ok_or_else(|| {
            ApiError::new("invalid_params", "condition 'pattern' requires pattern")
        })?;
        if pat.is_empty() || pat.len() > MAX_PATTERN_BYTES {
            return Err(ApiError::new(
                "invalid_params",
                format!("pattern must be 1..={MAX_PATTERN_BYTES} bytes"),
            ));
        }
        Some(
            RegexBuilder::new(pat)
                .size_limit(MAX_REGEX_SIZE)
                .build()
                .map_err(|e| ApiError::new("invalid_params", format!("invalid regex pattern: {e}")))?,
        )
    } else {
        None
    };

    let timeout_ms = params
        .timeout_ms
        .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
        .clamp(MIN_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS);
    let idle_ms = params
        .idle_ms
        .unwrap_or(DEFAULT_IDLE_MS)
        .clamp(MIN_IDLE_MS, MAX_IDLE_MS);

    let initial_pane = workspace_state::find_terminal_pane(app, params.pane_id)
        .map_err(map_workspace_err)?
        .ok_or_else(|| {
            ApiError::new(
                "terminal_not_found",
                format!("no terminal pane with id {}", params.pane_id),
            )
        })?;
    if initial_pane.private {
        return Err(ApiError::new(
            "private_terminal",
            "cannot wait on a terminal in Privacy mode",
        ));
    }

    let ptys = app.state::<PtyState>();
    let start = Instant::now();
    let Some(target_pty) = ptys.pane_pty("main", params.pane_id) else {
        if condition == "exit" {
            return Ok(json!({
                "matched": true,
                "condition": "exit",
                "reason": "no_live_pty",
                "paneId": params.pane_id,
                "ptyId": Value::Null,
                "exitCode": Value::Null,
                "elapsedMs": 0,
            }));
        }
        return Err(ApiError::new(
            "terminal_not_ready",
            format!("terminal pane {} has no live PTY", params.pane_id),
        ));
    };

    let deadline = start + Duration::from_millis(timeout_ms);
    let mut last_seq: Option<u64> = None;

    loop {
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let pane = workspace_state::find_terminal_pane(app, params.pane_id)
            .map_err(map_workspace_err)?;
        match pane {
            None => {
                if condition == "exit" {
                    return Ok(json!({
                        "matched": true,
                        "condition": "exit",
                        "reason": "pane_closed",
                        "paneId": params.pane_id,
                        "ptyId": target_pty,
                        "exitCode": ptys.recent_exit_code(target_pty),
                        "elapsedMs": elapsed_ms,
                    }));
                }
                return Err(ApiError::new(
                    "terminal_not_found",
                    format!("terminal pane {} was closed", params.pane_id),
                ));
            }
            Some(record) if record.private => {
                return Err(ApiError::new(
                    "private_terminal",
                    "terminal entered Privacy mode during wait",
                ));
            }
            Some(_) => {}
        }

        if let Some(meta) = ptys.pty_meta_by_id("main", target_pty) {
            match condition.as_str() {
                "pattern" => {
                    if last_seq != Some(meta.output_seq) {
                        last_seq = Some(meta.output_seq);
                        match ptys.owned_tail_lines("main", params.pane_id, Some(target_pty), lines)
                        {
                            Ok(Some(ref text)) => {
                                let (slice, _) = truncate_tail_utf8(text, MAX_TAIL_BYTES);
                                if compiled_pattern
                                    .as_ref()
                                    .is_some_and(|regex| regex.is_match(slice))
                                {
                                    return Ok(json!({
                                        "matched": true,
                                        "condition": "pattern",
                                        "paneId": params.pane_id,
                                        "ptyId": target_pty,
                                        "elapsedMs": elapsed_ms,
                                    }));
                                }
                            }
                            Ok(None) => {}
                            Err(err) if err == "agent terminal is no longer available" => {}
                            Err(err) => return Err(ApiError::new("terminal_error", err)),
                        }
                    }
                }
                "idle" => {
                    if !meta.has_foreground_job && meta.last_output_ms_ago >= idle_ms {
                        return Ok(json!({
                            "matched": true,
                            "condition": "idle",
                            "reason": "output_quiet",
                            "paneId": params.pane_id,
                            "ptyId": target_pty,
                            "elapsedMs": elapsed_ms,
                        }));
                    }
                }
                "tui-idle" => {
                    let agent = agent_state::pty_summary(app, "main", target_pty);
                    if let Some(reason) = evaluate_tui_idle(
                        agent.as_ref(),
                        meta.agent_armed,
                        meta.agent_waiting,
                        meta.last_output_ms_ago,
                        idle_ms,
                    ) {
                        return Ok(json!({
                            "matched": true,
                            "condition": "tui-idle",
                            "reason": reason,
                            "paneId": params.pane_id,
                            "ptyId": target_pty,
                            "agent": agent,
                            "elapsedMs": elapsed_ms,
                        }));
                    }
                }
                "exit" => {
                    if !meta.alive {
                        return Ok(json!({
                            "matched": true,
                            "condition": "exit",
                            "reason": "pty_exited",
                            "paneId": params.pane_id,
                            "ptyId": target_pty,
                            "exitCode": ptys.recent_exit_code(target_pty),
                            "elapsedMs": elapsed_ms,
                        }));
                    }
                }
                _ => unreachable!(),
            }

            if !meta.alive {
                return Err(ApiError::new(
                    "terminal_exited",
                    format!("terminal pane {} PTY {target_pty} exited before condition '{condition}' matched", params.pane_id),
                ));
            }
        } else {
            let exit_code = ptys.recent_exit_code(target_pty);
            if condition == "exit" {
                return Ok(json!({
                    "matched": true,
                    "condition": "exit",
                    "reason": "pty_exited",
                    "paneId": params.pane_id,
                    "ptyId": target_pty,
                    "exitCode": exit_code,
                    "elapsedMs": elapsed_ms,
                }));
            }
            return Err(ApiError::new(
                "terminal_exited",
                format!(
                    "terminal pane {} PTY {target_pty} exited before condition '{condition}' matched",
                    params.pane_id
                ),
            ));
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(ApiError::new(
                "wait_timeout",
                format!(
                    "timed out waiting for '{condition}' on pane {} after {timeout_ms} ms",
                    params.pane_id
                ),
            ));
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(100)));
    }
}

fn handle_terminal_close(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: TerminalCloseParams = parse_params(raw_params)?;
    let record = workspace_state::close_terminal_pane(app, params.pane_id, params.force)
        .map_err(map_workspace_err)?;
    Ok(json!({
        "closed": true,
        "paneId": record.pane_id,
        "tabId": record.tab_id,
        "spaceId": record.space_id,
    }))
}

fn map_browser_target_err(err: String) -> ApiError {
    if err.contains("outside authorized workspaces") {
        ApiError::new("path_not_accessible", err)
    } else {
        ApiError::new("invalid_target", err)
    }
}

fn resolve_browser_target(raw: &str, registry: &WorkspaceRegistry) -> Result<ValidatedTarget, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new("invalid_params", "browser target URL or path is required"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file://")
    {
        return policy::validate_target(trimmed, registry).map_err(map_browser_target_err);
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed == "~"
        || Path::new(trimmed).exists()
    {
        return policy::validate_artifact_path(trimmed, registry).map_err(map_browser_target_err);
    }
    policy::validate_target(trimmed, registry).map_err(map_browser_target_err)
}

fn resolve_live_browser_key(
    app: &AppHandle,
    tab_id: Option<u32>,
    sub_tab_id: Option<SubTabId>,
) -> Result<SubTabKey, ApiError> {
    let active_tab = workspace_state::active_browser_tab_id(app).ok().flatten();
    app.state::<BrowserState>()
        .resolve_target_subtab(tab_id, sub_tab_id, active_tab)
        .ok_or_else(|| {
            ApiError::new(
                "browser_not_found",
                "no matching live browser tab or sub-tab is open",
            )
        })
}

fn parse_screenshot_format(raw: Option<&str>) -> Result<ScreenshotFormat, ApiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(ScreenshotFormat::Png);
    };
    match trimmed.to_ascii_lowercase().as_str() {
        "png" => Ok(ScreenshotFormat::Png),
        "jpeg" | "jpg" => Ok(ScreenshotFormat::Jpeg),
        _ => Err(ApiError::new(
            "invalid_params",
            format!("invalid screenshot format '{trimmed}'; expected png or jpeg"),
        )),
    }
}

fn validate_nav_action(raw: &str) -> Result<&'static str, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "back" => Ok("back"),
        "forward" => Ok("forward"),
        "reload" => Ok("reload"),
        "stop" => Ok("stop"),
        _ => Err(ApiError::new(
            "invalid_params",
            format!(
                "invalid navigation action '{}'; expected back, forward, reload, or stop",
                raw
            ),
        )),
    }
}

fn resolve_screenshot_path(
    out: Option<&str>,
    key: SubTabKey,
    format: ScreenshotFormat,
    registry: &WorkspaceRegistry,
) -> Result<(PathBuf, bool), ApiError> {
    let ext = match format {
        ScreenshotFormat::Png => "png",
        ScreenshotFormat::Jpeg => "jpg",
    };
    let Some(raw) = out else {
        let dir = std::env::temp_dir().join("tetra-screenshots");
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        return Ok((dir.join(format!("browser-{}-{}-{ts}.{ext}", key.0, key.1)), true));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(ApiError::new(
            "invalid_params",
            "screenshot output path is invalid",
        ));
    }
    let path = Path::new(trimmed);
    if path.is_dir() {
        return Err(ApiError::new(
            "invalid_params",
            "screenshot output path must be a file path, not a directory",
        ));
    }
    let file_name = path.file_name().ok_or_else(|| {
        ApiError::new(
            "invalid_params",
            "screenshot output path must include a file name",
        )
    })?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canon_parent = std::fs::canonicalize(parent).map_err(|err| {
        ApiError::new(
            "path_not_found",
            format!("cannot resolve screenshot directory {}: {err}", parent.display()),
        )
    })?;
    let canon_temp = std::fs::canonicalize(std::env::temp_dir()).ok();
    let in_temp = canon_temp
        .as_ref()
        .is_some_and(|temp| canon_parent.starts_with(temp));
    if !in_temp && !registry.is_authorized(&canon_parent) {
        return Err(ApiError::new(
            "path_not_accessible",
            format!(
                "screenshot directory is outside authorized workspaces and temp dir: {}",
                canon_parent.display()
            ),
        ));
    }
    Ok((canon_parent.join(file_name), false))
}

fn run_dom_script(
    app: &AppHandle,
    key: SubTabKey,
    script: String,
    timeout_ms: u64,
) -> Result<Value, ApiError> {
    let raw = tauri::async_runtime::block_on(async {
        browser::ensure_awake_control(app, key).await?;
        platform::eval_js_string(app, key, &script, timeout_ms).await
    })
    .map_err(|err| ApiError::new("browser_error", err))?;
    automation::parse_automation_result(&raw).map_err(|err| ApiError::new("automation_error", err))
}

fn handle_browser_list(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserListParams = if raw_params.is_null() {
        BrowserListParams::default()
    } else {
        parse_params(raw_params)?
    };
    let filter = params
        .space_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tabs = workspace_state::list_browser_tabs(app, filter).map_err(map_workspace_err)?;
    let tab_ids: std::collections::HashSet<u32> = tabs.iter().map(|t| t.tab_id).collect();
    let subtabs: Vec<BrowserStateSnapshot> = app
        .state::<BrowserState>()
        .list()
        .into_iter()
        .filter(|snap| filter.is_none() || tab_ids.contains(&snap.tab_id))
        .collect();
    Ok(json!({
        "tabs": tabs,
        "subtabs": subtabs,
    }))
}

fn handle_browser_open(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserOpenParams = parse_params(raw_params)?;
    let registry = app.state::<WorkspaceRegistry>();
    let target = resolve_browser_target(&params.url, &registry)?;
    let target_url = match &target {
        ValidatedTarget::Web(url) => url.to_string(),
        ValidatedTarget::Artifact { url, .. } => url.to_string(),
    };
    let space_id = params
        .space_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let focus = params.focus.unwrap_or(true);
    let wait_ms = match (params.wait_ready_ms, focus) {
        (Some(ms), _) => ms.min(MAX_WAIT_READY_MS),
        (None, true) => DEFAULT_BROWSER_WAIT_READY_MS,
        (None, false) => 0,
    };

    let tab = workspace_state::create_browser_tab(app, space_id, target_url.clone(), focus)
        .map_err(map_workspace_err)?;
    let key = (tab.tab_id, 1);
    let browser_state = app.state::<BrowserState>();
    let is_ready = || {
        browser_state.snapshot(key).is_some()
            && (!cfg!(target_os = "macos") || platform::has_native_webview(key))
    };

    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut ready = is_ready();
    while !ready && wait_ms > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
        ready = is_ready();
    }
    let snapshot = browser_state.snapshot(key);

    Ok(json!({
        "tab": tab,
        "tabId": key.0,
        "subTabId": key.1,
        "url": target_url,
        "ready": ready,
        "snapshot": snapshot,
    }))
}

fn handle_browser_goto(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserGotoParams = parse_params(raw_params)?;
    let registry = app.state::<WorkspaceRegistry>();
    let target = resolve_browser_target(&params.url, &registry)?;
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let snapshot = tauri::async_runtime::block_on(browser::navigate_control(app, key, target))
        .map_err(|err| ApiError::new("browser_error", err))?;
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "snapshot": snapshot,
    }))
}

fn handle_browser_nav(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserNavParams = parse_params(raw_params)?;
    let action = validate_nav_action(&params.action)?;
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    tauri::async_runtime::block_on(browser::nav_action_control(app, key, action))
        .map_err(|err| ApiError::new("browser_error", err))?;
    let snapshot = app.state::<BrowserState>().snapshot(key);
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "action": action,
        "snapshot": snapshot,
    }))
}

fn handle_browser_snapshot(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserSnapshotParams = if raw_params.is_null() {
        BrowserSnapshotParams::default()
    } else {
        parse_params(raw_params)?
    };
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let max_elements = params
        .max_elements
        .unwrap_or(automation::DEFAULT_MAX_ELEMENTS);
    let max_text_bytes = params
        .max_text_bytes
        .unwrap_or(automation::DEFAULT_MAX_TEXT_BYTES);
    let script = automation::build_snapshot_script(max_elements, max_text_bytes);
    let snapshot = run_dom_script(app, key, script, DEFAULT_EVAL_TIMEOUT_MS)?;
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "snapshot": snapshot,
    }))
}

fn handle_browser_click(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserClickParams = parse_params(raw_params)?;
    let script = automation::build_click_script(&params.target)
        .map_err(|err| ApiError::new("invalid_params", err))?;
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let result = run_dom_script(app, key, script, DEFAULT_EVAL_TIMEOUT_MS)?;
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "result": result,
    }))
}

fn handle_browser_fill(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserFillParams = parse_params(raw_params)?;
    let script = automation::build_fill_script(&params.target, &params.value)
        .map_err(|err| ApiError::new("invalid_params", err))?;
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let result = run_dom_script(app, key, script, DEFAULT_EVAL_TIMEOUT_MS)?;
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "result": result,
    }))
}

fn handle_browser_type(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserTypeParams = parse_params(raw_params)?;
    let script = automation::build_type_script(&params.target, &params.text, params.enter)
        .map_err(|err| ApiError::new("invalid_params", err))?;
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let result = run_dom_script(app, key, script, DEFAULT_EVAL_TIMEOUT_MS)?;
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "result": result,
    }))
}

fn handle_browser_select(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserSelectParams = parse_params(raw_params)?;
    let script = automation::build_select_script(&params.target, &params.value)
        .map_err(|err| ApiError::new("invalid_params", err))?;
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let result = run_dom_script(app, key, script, DEFAULT_EVAL_TIMEOUT_MS)?;
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "result": result,
    }))
}

fn handle_browser_scroll(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserScrollParams = if raw_params.is_null() {
        BrowserScrollParams::default()
    } else {
        parse_params(raw_params)?
    };
    let script = automation::build_scroll_script(
        params.to.as_deref(),
        params.x,
        params.y,
        params.delta_x,
        params.delta_y,
    )
    .map_err(|err| ApiError::new("invalid_params", err))?;
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let result = run_dom_script(app, key, script, DEFAULT_EVAL_TIMEOUT_MS)?;
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "result": result,
    }))
}

fn handle_browser_eval(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserEvalParams = parse_params(raw_params)?;
    let script = automation::build_eval_script(&params.script)
        .map_err(|err| ApiError::new("invalid_params", err))?;
    let timeout_ms = params
        .timeout_ms
        .unwrap_or(DEFAULT_EVAL_TIMEOUT_MS)
        .clamp(MIN_EVAL_TIMEOUT_MS, MAX_EVAL_TIMEOUT_MS);
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let value = run_dom_script(app, key, script, timeout_ms)?;
    let encoded_len = serde_json::to_vec(&value).map(|b| b.len()).unwrap_or(0);
    if encoded_len > automation::MAX_EVAL_RESULT_BYTES {
        return Err(ApiError::new(
            "eval_result_too_large",
            format!(
                "eval result ({encoded_len} bytes) exceeds {} byte limit",
                automation::MAX_EVAL_RESULT_BYTES
            ),
        ));
    }
    Ok(json!({
        "tabId": key.0,
        "subTabId": key.1,
        "value": value,
    }))
}

fn handle_browser_wait(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserWaitParams = parse_params(raw_params)?;
    let condition = params.condition.trim().to_ascii_lowercase();
    let probe_script = automation::build_wait_probe_script(
        &condition,
        params.selector.as_deref(),
        params.text.as_deref(),
        params.url.as_deref(),
    )
    .map_err(|err| ApiError::new("invalid_params", err))?;
    let timeout_ms = params
        .timeout_ms
        .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
        .clamp(MIN_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS);
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    tauri::async_runtime::block_on(browser::ensure_awake_control(app, key))
        .map_err(|err| ApiError::new("browser_error", err))?;

    let browser_state = app.state::<BrowserState>();
    let start = Instant::now();
    let deadline = start + Duration::from_millis(timeout_ms);

    loop {
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let Some(snap) = browser_state.snapshot(key) else {
            return Err(ApiError::new(
                "browser_not_found",
                format!("browser tab {} sub-tab {} was closed", key.0, key.1),
            ));
        };
        let now = Instant::now();
        let remaining_ms = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(200, 5_000) as u64;

        let probe_res = tauri::async_runtime::block_on(platform::eval_js_string(
            app,
            key,
            &probe_script,
            remaining_ms,
        ))
        .and_then(|raw| automation::parse_automation_result(&raw));

        if let Ok(probe) = probe_res {
            let dom_matched = probe.get("matched").and_then(Value::as_bool) == Some(true);
            let matched = if condition == "load" {
                !snap.loading && dom_matched
            } else {
                dom_matched
            };
            if matched {
                return Ok(json!({
                    "matched": true,
                    "condition": condition,
                    "tabId": key.0,
                    "subTabId": key.1,
                    "url": probe.get("url").cloned().unwrap_or_else(|| json!(snap.url)),
                    "title": probe.get("title").cloned().unwrap_or_else(|| json!(snap.title)),
                    "elapsedMs": elapsed_ms,
                }));
            }
        } else if let Err(err) = probe_res {
            if !cfg!(target_os = "macos") {
                return Err(ApiError::new("browser_error", err));
            }
        }

        if Instant::now() >= deadline {
            return Err(ApiError::new(
                "wait_timeout",
                format!(
                    "timed out waiting for '{condition}' on browser tab {} sub-tab {} after {timeout_ms} ms",
                    key.0, key.1
                ),
            ));
        }
        let sleep_for = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(100));
        if !sleep_for.is_zero() {
            std::thread::sleep(sleep_for);
        }
    }
}

fn handle_browser_screenshot(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserScreenshotParams = if raw_params.is_null() {
        BrowserScreenshotParams::default()
    } else {
        parse_params(raw_params)?
    };
    let format = parse_screenshot_format(params.format.as_deref())?;
    if let Some(width) = params.max_width {
        if !width.is_finite() || width < 1.0 || width > MAX_SCREENSHOT_WIDTH_PX {
            return Err(ApiError::new(
                "invalid_params",
                format!("maxWidth must be between 1 and {MAX_SCREENSHOT_WIDTH_PX}"),
            ));
        }
    }
    let key = resolve_live_browser_key(app, params.tab_id, params.sub_tab_id)?;
    let registry = app.state::<WorkspaceRegistry>();
    let (out_path, create_temp_dir) =
        resolve_screenshot_path(params.out.as_deref(), key, format, &registry)?;

    let bytes = tauri::async_runtime::block_on(async {
        browser::ensure_awake_control(app, key).await?;
        platform::capture_screenshot_bytes(app, key, format, params.max_width, 10_000).await
    })
    .map_err(|err| ApiError::new("browser_error", err))?;

    let encoded_base64 = if params.base64 {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        if b64.len() > MAX_SCREENSHOT_BASE64_BYTES {
            return Err(ApiError::new(
                "screenshot_too_large",
                format!(
                    "encoded screenshot ({} bytes) exceeds {MAX_SCREENSHOT_BASE64_BYTES} byte limit; omit --base64 or pass --max-width",
                    b64.len()
                ),
            ));
        }
        Some(b64)
    } else {
        None
    };

    if create_temp_dir {
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                ApiError::new("io_error", format!("create screenshot directory: {err}"))
            })?;
        }
    }
    std::fs::write(&out_path, &bytes).map_err(|err| {
        ApiError::new(
            "io_error",
            format!("write screenshot {}: {err}", out_path.display()),
        )
    })?;

    let mime_type = match format {
        ScreenshotFormat::Png => "image/png",
        ScreenshotFormat::Jpeg => "image/jpeg",
    };
    let mut payload = json!({
        "tabId": key.0,
        "subTabId": key.1,
        "path": to_canon(&out_path),
        "bytes": bytes.len(),
        "mimeType": mime_type,
    });
    if let Some(b64) = encoded_base64 {
        payload["base64"] = Value::String(b64);
    }
    Ok(payload)
}

fn handle_browser_close(app: &AppHandle, raw_params: Value) -> Result<Value, ApiError> {
    let params: BrowserCloseParams = if raw_params.is_null() {
        BrowserCloseParams::default()
    } else {
        parse_params(raw_params)?
    };
    let browser_state = app.state::<BrowserState>();
    if let Some(sub_id) = params.sub_tab_id {
        let key = resolve_live_browser_key(app, params.tab_id, Some(sub_id))?;
        let siblings = browser_state
            .list()
            .into_iter()
            .filter(|snap| snap.tab_id == key.0)
            .count();
        if siblings > 1 {
            browser_state.close_subtab(app, key);
            let _ = app.emit_to(
                "main",
                BROWSER_SUBTAB_CLOSED_EVENT,
                BrowserSubTabClosedEvent {
                    tab_id: key.0,
                    sub_tab_id: key.1,
                },
            );
            return Ok(json!({
                "closed": true,
                "scope": "subtab",
                "tabId": key.0,
                "subTabId": key.1,
            }));
        }
        let record = workspace_state::close_browser_tab(app, key.0).map_err(map_workspace_err)?;
        return Ok(json!({
            "closed": true,
            "scope": "tab",
            "tabId": record.tab_id,
            "spaceId": record.space_id,
        }));
    }

    let tab_id = if let Some(explicit) = params.tab_id {
        explicit
    } else if let Some(active) = workspace_state::active_browser_tab_id(app)
        .ok()
        .flatten()
    {
        active
    } else {
        resolve_live_browser_key(app, None, None)?.0
    };
    let record = workspace_state::close_browser_tab(app, tab_id).map_err(map_workspace_err)?;
    Ok(json!({
        "closed": true,
        "scope": "tab",
        "tabId": record.tab_id,
        "spaceId": record.space_id,
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::modules::git::task_worktree::{TaskBase, TaskRecord, TaskStatus};
    use crate::modules::projects::ProjectView;

    use super::{
        MAX_SEND_BYTES, PtyAgentSummary, encode_terminal_input, evaluate_tui_idle, parse_split_dir,
        parse_task_base, parse_screenshot_format, resolve_project, resolve_screenshot_path,
        resolve_worktree, truncate_tail_utf8, validate_nav_action,
    };

    fn sample_project(id: &str, name: &str, root: &str) -> ProjectView {
        ProjectView {
            id: id.into(),
            name: name.into(),
            root: root.into(),
            added_at: 1.0,
            exists: true,
        }
    }

    fn sample_task(id: &str, name: &str, root: &str, path: &str) -> TaskRecord {
        TaskRecord {
            id: id.into(),
            name: name.into(),
            root: root.into(),
            path: path.into(),
            branch: format!("task/{name}"),
            status: TaskStatus::Active,
            port: 4100,
            port_count: 10,
            snapshot: None,
            archive_script: String::new(),
            include: Vec::new(),
            shared: Vec::new(),
            shared_links: BTreeMap::new(),
        }
    }

    #[test]
    fn resolves_projects_by_id_root_or_unique_name() {
        let projects = vec![
            sample_project("proj-1", "tetra", "/tmp/a/tetra"),
            sample_project("proj-2", "tetra", "/tmp/b/tetra"),
            sample_project("proj-3", "orca", "/tmp/c/orca"),
        ];

        assert_eq!(resolve_project(&projects, "proj-2").unwrap().id, "proj-2");
        assert_eq!(
            resolve_project(&projects, "/tmp/a/tetra").unwrap().id,
            "proj-1"
        );
        assert_eq!(resolve_project(&projects, "ORCA").unwrap().id, "proj-3");

        let ambig = resolve_project(&projects, "tetra").expect_err("ambiguous name");
        assert_eq!(ambig.code, "ambiguous_project");

        let missing = resolve_project(&projects, "nope").expect_err("missing project");
        assert_eq!(missing.code, "project_not_found");
    }

    #[test]
    fn resolves_worktrees_by_id_path_or_unique_name() {
        let p1 = sample_project("p1", "app", "/tmp/app");
        let p2 = sample_project("p2", "lib", "/tmp/lib");
        let t1 = sample_task("wt-1", "feat-auth", "/tmp/app", "/tmp/wt/app/feat-auth");
        let t2 = sample_task("wt-2", "feat-auth", "/tmp/lib", "/tmp/wt/lib/feat-auth");
        let t3 = sample_task("wt-3", "bugfix", "/tmp/app", "/tmp/wt/app/bugfix");
        let candidates = vec![(&p1, t1), (&p2, t2), (&p1, t3)];

        assert_eq!(resolve_worktree(&candidates, "wt-2").unwrap().1.id, "wt-2");
        assert_eq!(
            resolve_worktree(&candidates, "/tmp/wt/app/feat-auth")
                .unwrap()
                .1
                .id,
            "wt-1"
        );
        assert_eq!(
            resolve_worktree(&candidates, "BugFix").unwrap().1.id,
            "wt-3"
        );

        let ambig = resolve_worktree(&candidates, "feat-auth").expect_err("ambiguous worktree");
        assert_eq!(ambig.code, "ambiguous_worktree");

        let missing = resolve_worktree(&candidates, "ghost").expect_err("missing worktree");
        assert_eq!(missing.code, "worktree_not_found");
    }

    #[test]
    fn parses_optional_task_base_branch_or_origin() {
        assert!(parse_task_base(None).unwrap().is_none());
        assert!(parse_task_base(Some("   ")).unwrap().is_none());
        assert!(matches!(
            parse_task_base(Some("main")).unwrap(),
            Some(TaskBase::Branch { name }) if name == "main"
        ));
        assert!(matches!(
            parse_task_base(Some("origin/release")).unwrap(),
            Some(TaskBase::Origin { branch }) if branch == "release"
        ));
        let err = parse_task_base(Some("origin/")).expect_err("empty origin branch");
        assert_eq!(err.code, "invalid_params");
    }

    #[test]
    fn parses_split_directions_and_rejects_unknown_values() {
        use terax_state::workspace::pane::SplitDir;

        assert_eq!(parse_split_dir(None).unwrap(), SplitDir::Row);
        assert_eq!(parse_split_dir(Some("RIGHT")).unwrap(), SplitDir::Row);
        assert_eq!(parse_split_dir(Some("horizontal")).unwrap(), SplitDir::Row);
        assert_eq!(parse_split_dir(Some("row")).unwrap(), SplitDir::Row);
        assert_eq!(parse_split_dir(Some("Down")).unwrap(), SplitDir::Col);
        assert_eq!(parse_split_dir(Some("vertical")).unwrap(), SplitDir::Col);
        assert_eq!(parse_split_dir(Some("col")).unwrap(), SplitDir::Col);
        assert_eq!(
            parse_split_dir(Some("diagonal")).unwrap_err().code,
            "invalid_params"
        );
    }

    #[test]
    fn encodes_terminal_text_named_keys_and_enter_bounds() {
        assert_eq!(
            encode_terminal_input(Some("echo hi"), None, false).unwrap(),
            b"echo hi"
        );
        assert_eq!(
            encode_terminal_input(Some("ls"), None, true).unwrap(),
            b"ls\r"
        );
        assert_eq!(
            encode_terminal_input(None, None, true).unwrap(),
            b"\r"
        );
        assert_eq!(
            encode_terminal_input(None, Some("ctrl-c"), false).unwrap(),
            b"\x03"
        );
        assert_eq!(
            encode_terminal_input(None, Some("ctrl-d"), false).unwrap(),
            b"\x04"
        );
        assert_eq!(
            encode_terminal_input(None, Some("ctrl-z"), false).unwrap(),
            b"\x1a"
        );
        assert_eq!(
            encode_terminal_input(None, Some("ctrl-l"), false).unwrap(),
            b"\x0c"
        );
        assert_eq!(
            encode_terminal_input(None, Some("Enter"), true).unwrap(),
            b"\r"
        );
        assert_eq!(
            encode_terminal_input(None, Some("tab"), false).unwrap(),
            b"\t"
        );
        assert_eq!(
            encode_terminal_input(None, Some("esc"), false).unwrap(),
            b"\x1b"
        );
        assert_eq!(
            encode_terminal_input(None, Some("escape"), false).unwrap(),
            b"\x1b"
        );
        assert_eq!(
            encode_terminal_input(None, Some("up"), false).unwrap(),
            b"\x1b[A"
        );
        assert_eq!(
            encode_terminal_input(None, Some("down"), false).unwrap(),
            b"\x1b[B"
        );
        assert_eq!(
            encode_terminal_input(None, Some("right"), false).unwrap(),
            b"\x1b[C"
        );
        assert_eq!(
            encode_terminal_input(None, Some("left"), false).unwrap(),
            b"\x1b[D"
        );

        assert_eq!(
            encode_terminal_input(Some("a"), Some("enter"), false)
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            encode_terminal_input(None, None, false).unwrap_err().code,
            "invalid_params"
        );
        assert_eq!(
            encode_terminal_input(None, Some("f13"), false)
                .unwrap_err()
                .code,
            "invalid_params"
        );
        let huge = "x".repeat(MAX_SEND_BYTES + 1);
        assert_eq!(
            encode_terminal_input(Some(&huge), None, false)
                .unwrap_err()
                .code,
            "invalid_params"
        );
    }

    #[test]
    fn truncates_tail_on_utf8_boundaries() {
        assert_eq!(truncate_tail_utf8("hello", 5), ("hello", false));
        assert_eq!(truncate_tail_utf8("hello", 3), ("llo", true));

        let multi = "ab😀cd";
        // '😀' takes 4 bytes; slicing last 5 bytes splits inside '😀' and advances to 'cd'
        let (sliced, truncated) = truncate_tail_utf8(multi, 5);
        assert!(truncated);
        assert_eq!(sliced, "cd");
        assert!(sliced.len() <= 5);
    }

    #[test]
    fn evaluates_tui_idle_from_agent_state_link_or_output_quietness() {
        use terax_state::agents::Activity;
        use terax_state::agents::reducer::AgentState;

        let working = PtyAgentSummary {
            agent: "claude".into(),
            state: AgentState::Working,
            activity: Activity::Working,
        };
        assert_eq!(
            evaluate_tui_idle(Some(&working), true, true, 10_000, 1_500),
            None
        );

        let waiting = PtyAgentSummary {
            agent: "claude".into(),
            state: AgentState::NeedsInput,
            activity: Activity::Attention,
        };
        assert_eq!(
            evaluate_tui_idle(Some(&waiting), true, true, 100, 1_500),
            None
        );
        assert_eq!(
            evaluate_tui_idle(Some(&waiting), true, true, 300, 1_500),
            Some("agent_state")
        );

        let done = PtyAgentSummary {
            agent: "codex".into(),
            state: AgentState::Done,
            activity: Activity::Finished,
        };
        assert_eq!(
            evaluate_tui_idle(Some(&done), false, false, 350, 1_500),
            Some("agent_state")
        );

        assert_eq!(evaluate_tui_idle(None, true, false, 5_000, 1_500), None);
        assert_eq!(
            evaluate_tui_idle(None, true, true, 350, 1_500),
            Some("agent_waiting")
        );
        assert_eq!(evaluate_tui_idle(None, false, false, 1_499, 1_500), None);
        assert_eq!(
            evaluate_tui_idle(None, false, false, 1_500, 1_500),
            Some("output_quiet")
        );
    }

    #[test]
    fn validates_browser_screenshot_paths_formats_and_nav_actions() {
        use crate::modules::browser::platform::ScreenshotFormat;
        use crate::modules::workspace::WorkspaceRegistry;

        assert_eq!(parse_screenshot_format(None).unwrap(), ScreenshotFormat::Png);
        assert_eq!(
            parse_screenshot_format(Some("jpg")).unwrap(),
            ScreenshotFormat::Jpeg
        );
        assert_eq!(
            parse_screenshot_format(Some("webp")).unwrap_err().code,
            "invalid_params"
        );

        assert_eq!(validate_nav_action(" Back ").unwrap(), "back");
        assert_eq!(validate_nav_action("forward").unwrap(), "forward");
        assert_eq!(validate_nav_action("RELOAD").unwrap(), "reload");
        assert_eq!(validate_nav_action("stop").unwrap(), "stop");
        assert_eq!(
            validate_nav_action("home").unwrap_err().code,
            "invalid_params"
        );

        let registry = WorkspaceRegistry::default();
        let (default_path, created) =
            resolve_screenshot_path(None, (7, 2), ScreenshotFormat::Png, &registry).unwrap();
        assert!(created);
        assert!(default_path.starts_with(std::env::temp_dir().join("tetra-screenshots")));
        assert!(default_path.to_string_lossy().ends_with(".png"));

        let tmp = tempfile::tempdir().expect("tempdir");
        let allowed_out = tmp.path().join("shot.jpg");
        let (resolved, is_temp_default) = resolve_screenshot_path(
            Some(allowed_out.to_str().unwrap()),
            (7, 2),
            ScreenshotFormat::Jpeg,
            &registry,
        )
        .unwrap();
        assert!(!is_temp_default);
        assert_eq!(resolved.file_name().unwrap(), "shot.jpg");

        let denied = resolve_screenshot_path(
            Some("/etc/tetra-forbidden.png"),
            (7, 2),
            ScreenshotFormat::Png,
            &registry,
        )
        .unwrap_err();
        assert_eq!(denied.code, "path_not_accessible");
    }
}
