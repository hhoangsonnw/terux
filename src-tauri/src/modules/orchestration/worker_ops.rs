use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};
use terax_control_protocol::{
    METHOD_ORCH_WORKER_ABANDON, METHOD_ORCH_WORKER_HEARTBEAT, METHOD_ORCH_WORKER_LIST,
    METHOD_ORCH_WORKER_READ, METHOD_ORCH_WORKER_RELEASE, METHOD_ORCH_WORKER_RETAIN,
    METHOD_ORCH_WORKER_SHOW, METHOD_ORCH_WORKER_START, METHOD_ORCH_WORKER_STOP,
};
use terax_orchestration::{
    AbandonWorkerInput, CreateDispatchInput, CreateTaskInput, DEFAULT_LEASE_TTL_MS, Dispatch,
    DispatchStatus, GateStage, GateStatus, ListGatesInput, MAX_LEASE_TTL_MS, MAX_SUMMARY_BYTES,
    MAX_TITLE_BYTES, MAX_WORKER_DEPTH, MIN_LEASE_TTL_MS, OrchError, OrchHub, RegisterWorkerInput,
    Task, TerminalState, Worker, WorkerHeartbeatInput,
};
use terax_state::agents::reducer::AgentState;

use crate::modules::agent_state;
use crate::modules::control_api::{
    canon_or_string, home_dir, parse_task_base, poll_pane_pty, projects_state, resolve_project,
    truncate_tail_utf8,
};
use crate::modules::git::task_worktree::{self, TaskCreateRequest};
use crate::modules::projects::list_projects_blocking;
use crate::modules::pty::PtyState;
use crate::modules::workspace::{WorkspaceEnv, WorkspaceRegistry};
use crate::modules::workspace_state;

use super::handlers::{parse_params, resolve_run_id, verify_strict_coordinator_caller};
use super::launcher::{
    agent_state_label, build_launch_plan, build_tui_reuse_plan, classify_liveness,
    resolve_agent_binary, validate_custom_command, validate_tui_reuse_agent,
};

const DEFAULT_READ_LINES: u32 = 200;
const MAX_READ_LINES: u32 = 2_000;
const MAX_READ_TAIL_BYTES: usize = 64 * 1024;
const DEFAULT_WAIT_READY_MS: u64 = 8_000;
const MAX_WAIT_READY_MS: u64 = 30_000;
const MAX_WORKTREE_SLUG_LEN: usize = 120;
pub(crate) const LEASE_SWEEP_INTERVAL_MS: u64 = 15_000;

#[derive(Debug, Clone)]
pub(crate) struct SpacePlacement {
    pub space_id: String,
    pub worktree_path: String,
    pub worktree_name: Option<String>,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct TerminalSpawned {
    pub pane_id: u32,
    pub tab_id: u32,
    pub pty_id: u32,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PaneProbe {
    pub pty_alive: bool,
    pub pty_id: Option<u32>,
    pub agent_state: Option<AgentState>,
    pub agent_name: Option<String>,
    pub last_output_ms_ago: Option<u64>,
}

pub(crate) trait WorkerHost {
    fn prompts_dir(&self) -> Result<PathBuf, OrchError>;
    fn binary_exists(&self, bin: &str) -> bool;
    fn resolve_current_space(
        &self,
        space_id: Option<&str>,
        caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String>;
    fn create_worktree_space(
        &self,
        project: Option<&str>,
        slug: &str,
        base: Option<&str>,
        caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String>;
    fn create_and_wait_terminal(
        &self,
        space_id: &str,
        cwd: &str,
        title: &str,
        focus: bool,
        wait_ready_ms: u64,
    ) -> Result<(Option<u32>, TerminalSpawned), (Option<u32>, String)>;
    fn send_command_to_pane(&self, pane_id: u32, pty_id: u32, command: &str) -> Result<(), String>;
    fn probe_pane(&self, pane_id: u32) -> PaneProbe;
    fn inspect_existing_pane(
        &self,
        pane_id: u32,
    ) -> Result<(TerminalSpawned, SpacePlacement, PaneProbe), OrchError>;
    fn read_pane_tail(&self, pane_id: u32, lines: u32) -> Result<(u32, String), OrchError>;
    fn stop_pane(&self, pane_id: u32) -> Result<(), OrchError>;
    fn close_pane_force(&self, pane_id: u32) -> Result<(), OrchError>;
    fn active_space_id(&self) -> Option<String> {
        None
    }
    fn focus_space(&self, _space_id: &str) {}
}

pub(crate) struct TauriWorkerHost<'a>(pub(crate) &'a AppHandle);

impl WorkerHost for TauriWorkerHost<'_> {
    fn prompts_dir(&self) -> Result<PathBuf, OrchError> {
        self.0
            .path()
            .app_data_dir()
            .map(|dir| dir.join("orchestration").join("prompts"))
            .map_err(|err| OrchError::WorkerStartFailed(format!("resolve prompts dir: {err}")))
    }

    fn binary_exists(&self, bin: &str) -> bool {
        which::which(bin).is_ok()
    }

    fn resolve_current_space(
        &self,
        space_id: Option<&str>,
        caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String> {
        let spaces = workspace_state::list_spaces(self.0)?;
        let caller_space_id = caller_pane_id.and_then(|pane_id| {
            workspace_state::find_terminal_pane(self.0, pane_id)
                .ok()
                .flatten()
                .map(|pane| pane.space_id)
        });

        let selected = if let Some(explicit) = space_id {
            spaces
                .into_iter()
                .find(|s| s.id == explicit)
                .ok_or_else(|| format!("space '{explicit}' was not found"))?
        } else if let Some(ref caller_sid) = caller_space_id {
            spaces
                .into_iter()
                .find(|s| s.id == *caller_sid)
                .ok_or_else(|| format!("caller space '{caller_sid}' was not found"))?
        } else {
            spaces
                .into_iter()
                .find(|s| s.active)
                .ok_or_else(|| "no active workspace space found".to_owned())?
        };

        let root = selected
            .root
            .or_else(|| {
                caller_pane_id.and_then(|pane| {
                    workspace_state::find_terminal_pane(self.0, pane)
                        .ok()
                        .flatten()
                        .and_then(|p| p.cwd)
                })
            })
            .or_else(|| dirs::home_dir().map(|p| p.to_string_lossy().into_owned()))
            .ok_or_else(|| format!("space '{}' has no root directory", selected.id))?;

        Ok(SpacePlacement {
            space_id: selected.id,
            worktree_path: root,
            worktree_name: Some(selected.name),
            project_id: selected.project_id,
        })
    }

    fn create_worktree_space(
        &self,
        project_selector: Option<&str>,
        slug: &str,
        base: Option<&str>,
        caller_pane_id: Option<u32>,
    ) -> Result<SpacePlacement, String> {
        let state = projects_state(self.0).map_err(|e| e.message)?;
        let snapshot = list_projects_blocking(self.0, &state)?;
        let project = if let Some(selector) = project_selector {
            resolve_project(&snapshot.projects, selector)
                .map_err(|e| e.message)?
                .clone()
        } else {
            let current = self.resolve_current_space(None, caller_pane_id).ok();
            let by_id = current
                .as_ref()
                .and_then(|c| c.project_id.as_deref())
                .and_then(|pid| snapshot.projects.iter().find(|p| p.id == pid));
            let by_root = current.as_ref().and_then(|c| {
                let c_canon = canon_or_string(&c.worktree_path);
                snapshot.projects.iter().find(|p| {
                    let p_canon = canon_or_string(&p.root);
                    c_canon == p_canon || c_canon.starts_with(&format!("{p_canon}/"))
                })
            });
            match by_id.or(by_root) {
                Some(p) => p.clone(),
                None if snapshot.projects.len() == 1 => snapshot.projects[0].clone(),
                None => {
                    return Err(
                        "could not infer target project for new worktree; pass --project <id|name|path>"
                            .to_owned(),
                    );
                }
            }
        };

        let parsed_base = parse_task_base(base).map_err(|e| e.message)?;
        let home = home_dir().map_err(|e| e.message)?;
        let registry = self.0.state::<WorkspaceRegistry>();
        let created = task_worktree::create(
            &registry,
            &project.root,
            &TaskCreateRequest {
                name: slug.to_owned(),
                base: parsed_base,
            },
            &WorkspaceEnv::Local,
            &home,
        )
        .map_err(|e| e.to_string())?;
        let _ = registry.authorize(&created.task.path);
        crate::modules::git::watch::emit_worktrees_changed(self.0, &project.root);

        let (space, _) = workspace_state::open_worktree_space(
            self.0,
            Some(project.id.clone()),
            created.task.name.clone(),
            created.task.path.clone(),
        )?;

        Ok(SpacePlacement {
            space_id: space.id,
            worktree_path: created.task.path,
            worktree_name: Some(created.task.name),
            project_id: Some(project.id),
        })
    }

    fn create_and_wait_terminal(
        &self,
        space_id: &str,
        cwd: &str,
        title: &str,
        focus: bool,
        wait_ready_ms: u64,
    ) -> Result<(Option<u32>, TerminalSpawned), (Option<u32>, String)> {
        let record = workspace_state::create_terminal_tab(
            self.0,
            Some(space_id),
            Some(cwd.to_owned()),
            Some(title.to_owned()),
            focus,
        )
        .map_err(|err| (None, err))?;

        if !record.active_space {
            let _ = workspace_state::focus_space(self.0, &record.space_id);
        }

        let Some(pty_id) = poll_pane_pty(self.0, record.pane_id, wait_ready_ms) else {
            return Err((
                Some(record.pane_id),
                format!(
                    "worker pane {} PTY did not become ready within {wait_ready_ms} ms",
                    record.pane_id
                ),
            ));
        };

        Ok((
            Some(record.pane_id),
            TerminalSpawned {
                pane_id: record.pane_id,
                tab_id: record.tab_id,
                pty_id,
            },
        ))
    }

    fn send_command_to_pane(&self, pane_id: u32, pty_id: u32, command: &str) -> Result<(), String> {
        let mut bytes = command.as_bytes().to_vec();
        bytes.push(b'\r');
        self.0
            .state::<PtyState>()
            .write_pane_blocking("main", pane_id, Some(pty_id), bytes, Duration::from_secs(5))
            .map(|_| ())
    }

    fn probe_pane(&self, pane_id: u32) -> PaneProbe {
        let meta = self.0.state::<PtyState>().pane_meta("main", pane_id);
        let agent = meta
            .as_ref()
            .and_then(|m| agent_state::pty_summary(self.0, "main", m.pty_id));
        PaneProbe {
            pty_alive: meta.as_ref().is_some_and(|m| m.alive),
            pty_id: meta.as_ref().map(|m| m.pty_id),
            agent_name: agent.as_ref().map(|a| a.agent.clone()),
            agent_state: agent.map(|a| a.state),
            last_output_ms_ago: meta.as_ref().map(|m| m.last_output_ms_ago),
        }
    }

    fn inspect_existing_pane(
        &self,
        pane_id: u32,
    ) -> Result<(TerminalSpawned, SpacePlacement, PaneProbe), OrchError> {
        let record = workspace_state::find_terminal_pane(self.0, pane_id)
            .map_err(OrchError::Db)?
            .ok_or_else(|| {
                OrchError::WorkerNotFound(format!("terminal pane {pane_id} was not found"))
            })?;
        if record.private {
            return Err(OrchError::InvalidTransition(format!(
                "terminal pane {pane_id} is in Privacy mode and cannot host a dispatched worker"
            )));
        }
        let probe = self.probe_pane(pane_id);
        let Some(pty_id) = probe.pty_id.filter(|_| probe.pty_alive) else {
            return Err(OrchError::WorkerNotFound(format!(
                "terminal pane {pane_id} has no live PTY"
            )));
        };

        let spaces = workspace_state::list_spaces(self.0).map_err(OrchError::Db)?;
        let space = spaces.into_iter().find(|s| s.id == record.space_id);
        let worktree_name = space
            .as_ref()
            .map(|s| s.name.clone())
            .or_else(|| Some(record.space_name.clone()));
        let project_id = space.as_ref().and_then(|s| s.project_id.clone());
        let space_root = space.and_then(|s| s.root);
        let worktree_path = space_root
            .or_else(|| record.cwd.clone())
            .or_else(|| dirs::home_dir().map(|p| p.to_string_lossy().into_owned()))
            .ok_or_else(|| {
                OrchError::InvalidParams(format!(
                    "pane {pane_id} space '{}' has no working directory",
                    record.space_id
                ))
            })?;

        Ok((
            TerminalSpawned {
                pane_id: record.pane_id,
                tab_id: record.tab_id,
                pty_id,
            },
            SpacePlacement {
                space_id: record.space_id,
                worktree_path,
                worktree_name,
                project_id,
            },
            probe,
        ))
    }

    fn read_pane_tail(&self, pane_id: u32, lines: u32) -> Result<(u32, String), OrchError> {
        let (_record, maybe_pty, maybe_text) =
            workspace_state::read_terminal_pane_tail(self.0, pane_id, lines).map_err(|err| {
                if err.contains("UnknownPane") {
                    OrchError::WorkerNotFound(format!("terminal pane {pane_id} is no longer open"))
                } else {
                    OrchError::Db(err)
                }
            })?;
        let pty_id = maybe_pty.ok_or_else(|| {
            OrchError::WorkerNotFound(format!("worker pane {pane_id} has no live PTY"))
        })?;
        Ok((pty_id, maybe_text.unwrap_or_default()))
    }

    fn stop_pane(&self, pane_id: u32) -> Result<(), OrchError> {
        self.0
            .state::<PtyState>()
            .close_owned_pane("main", pane_id);
        Ok(())
    }

    fn close_pane_force(&self, pane_id: u32) -> Result<(), OrchError> {
        match workspace_state::close_terminal_pane(self.0, pane_id, true) {
            Ok(_) => Ok(()),
            Err(err) if err.contains("UnknownPane") => Ok(()),
            Err(err) => Err(OrchError::Db(format!("close worker pane {pane_id}: {err}"))),
        }
    }

    fn active_space_id(&self) -> Option<String> {
        workspace_state::active_space_id(self.0).ok().flatten()
    }

    fn focus_space(&self, space_id: &str) {
        let _ = workspace_state::focus_space(self.0, space_id);
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct WorkerStartParams {
    run_id: Option<String>,
    spec: Option<String>,
    task_id: Option<String>,
    title: Option<String>,
    worktree: Option<String>,
    project: Option<String>,
    base: Option<String>,
    space_id: Option<String>,
    agent: Option<String>,
    command: Option<String>,
    focus: Option<bool>,
    wait_ready_ms: Option<u64>,
    #[serde(alias = "pane")]
    pane_id: Option<u32>,
    #[serde(alias = "retryOfDispatchId")]
    retry_of: Option<String>,
    #[serde(alias = "leaseTtlMs")]
    lease_ms: Option<u64>,
}

#[derive(Clone, Copy)]
enum ReuseMode {
    TuiPrompt,
    Shell,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct WorkerListParams {
    run_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerDispatchParams {
    dispatch_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerReadParams {
    dispatch_id: String,
    lines: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerStopParams {
    dispatch_id: String,
    reason: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct WorkerHeartbeatParams {
    dispatch_id: Option<String>,
    phase: Option<String>,
}

pub(crate) fn is_active_agent_state(state: Option<AgentState>) -> bool {
    matches!(
        state,
        Some(
            AgentState::Working
                | AgentState::Starting
                | AgentState::NeedsInput
                | AgentState::NeedsApproval
        )
    )
}

pub(crate) fn should_auto_renew_lease(
    probe: &PaneProbe,
    lease_ttl_ms: u64,
    remaining_ms: u64,
) -> bool {
    if !probe.pty_alive || lease_ttl_ms == 0 {
        return false;
    }
    if is_active_agent_state(probe.agent_state) {
        return true;
    }
    probe
        .last_output_ms_ago
        .is_some_and(|ago| ago.saturating_add(remaining_ms) < lease_ttl_ms)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LivenessView {
    status: &'static str,
    reason: &'static str,
    pty_alive: bool,
    pty_id: Option<u32>,
    agent_state: Option<&'static str>,
    last_output_ms_ago: Option<u64>,
}

enum WorktreeTarget {
    Current,
    New { slug: String },
}

fn parse_worktree_target(raw: Option<&str>) -> Result<WorktreeTarget, OrchError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(WorktreeTarget::Current);
    };
    if trimmed.eq_ignore_ascii_case("current") {
        return Ok(WorktreeTarget::Current);
    }
    if let Some(slug) = trimmed.strip_prefix("new:") {
        let cleaned = slug.trim();
        if cleaned.is_empty() || cleaned.contains('\0') || cleaned.len() > MAX_WORKTREE_SLUG_LEN {
            return Err(OrchError::InvalidParams(format!(
                "worktree name in 'new:<name>' must be 1-{MAX_WORKTREE_SLUG_LEN} valid characters"
            )));
        }
        return Ok(WorktreeTarget::New {
            slug: cleaned.to_owned(),
        });
    }
    Err(OrchError::InvalidParams(format!(
        "invalid worktree mode '{trimmed}'; expected 'current' or 'new:<name>'"
    )))
}

fn derive_task_title(spec: &str, explicit_title: Option<&str>) -> String {
    if let Some(raw) = explicit_title.map(str::trim).filter(|s| !s.is_empty()) {
        return raw.to_owned();
    }
    let first_line = spec
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Worker task");
    let mut truncated = String::new();
    for ch in first_line.chars() {
        if truncated.len() + ch.len_utf8() > MAX_TITLE_BYTES.min(80) {
            break;
        }
        truncated.push(ch);
    }
    if truncated.trim().is_empty() {
        "Worker task".to_owned()
    } else {
        truncated.trim().to_owned()
    }
}

fn build_liveness_view(
    probe: &PaneProbe,
    dispatch_status: DispatchStatus,
    terminal_state: TerminalState,
) -> LivenessView {
    let (status, reason) = classify_liveness(
        probe.pty_alive,
        probe.agent_state,
        dispatch_status,
        terminal_state,
    );
    LivenessView {
        status,
        reason,
        pty_alive: probe.pty_alive,
        pty_id: probe.pty_id,
        agent_state: probe.agent_state.map(agent_state_label),
        last_output_ms_ago: probe.last_output_ms_ago,
    }
}

#[derive(Default)]
struct ResidualTracker {
    dispatch_id: String,
    task_id: String,
    worktree_path: Option<String>,
    space_id: Option<String>,
    pane_id: Option<u32>,
    prompt_file: Option<String>,
}

fn sanitize_failure_summary(stage: &str, reason: &str) -> String {
    let clean_reason = reason.replace('\0', "");
    let full = format!("worker-start failed at {stage}: {clean_reason}");
    if full.len() <= MAX_SUMMARY_BYTES {
        return full;
    }
    let mut end = MAX_SUMMARY_BYTES.saturating_sub(3);
    while end > 0 && !full.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &full[..end])
}

fn fail_worker_start(
    hub: &OrchHub,
    stage: &str,
    reason: String,
    residual: ResidualTracker,
    has_worker_row: bool,
) -> OrchError {
    let _ = hub.write(|store| {
        if has_worker_row {
            let _ = store.worker_mark_stopped(&residual.dispatch_id);
        }
        let _ = store.dispatch_settle(
            &residual.dispatch_id,
            DispatchStatus::Stopped,
            Some(sanitize_failure_summary(stage, &reason)),
            vec![],
            None,
        );
        Ok(())
    });

    let payload = json!({
        "message": format!("worker start failed at {stage}: {reason}"),
        "failedStage": stage,
        "reason": reason,
        "residualResources": {
            "dispatchId": residual.dispatch_id,
            "taskId": residual.task_id,
            "worktreePath": residual.worktree_path,
            "spaceId": residual.space_id,
            "paneId": residual.pane_id,
            "promptFile": residual.prompt_file,
        }
    });
    OrchError::WorkerStartFailed(payload.to_string())
}

pub(crate) fn sweep_leases(hub: &OrchHub, host: &dyn WorkerHost) -> Result<Vec<String>, OrchError> {
    sweep_leases_at(hub, host, terax_orchestration::ids::now_ms())
}

pub(crate) fn sweep_leases_at(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    now_ms: i64,
) -> Result<Vec<String>, OrchError> {
    if now_ms < 0 {
        return Err(OrchError::InvalidParams("nowMs must be non-negative".into()));
    }
    let candidates = hub.read(|store| {
        let active = store.list_active_leased_dispatches()?;
        let mut selected = Vec::new();
        for dispatch in active {
            let Some(expires_at) = dispatch.lease_expires_at_ms else {
                continue;
            };
            let ttl = dispatch.lease_ttl_ms.unwrap_or(0);
            let near_due_window = i64::try_from((ttl / 2).min(LEASE_SWEEP_INTERVAL_MS))
                .unwrap_or(i64::try_from(LEASE_SWEEP_INTERVAL_MS).unwrap_or(15_000));
            if expires_at.saturating_sub(near_due_window) <= now_ms {
                let worker = match store.worker_get_by_dispatch(&dispatch.id) {
                    Ok(w) => Some(w),
                    Err(OrchError::WorkerNotFound(_)) => None,
                    Err(err) => return Err(err),
                };
                selected.push((dispatch, worker));
            }
        }
        Ok(selected)
    })?;

    let mut expired_runs: Vec<String> = Vec::new();
    for (dispatch, mut maybe_worker) in candidates {
        let Some(expires_at) = dispatch.lease_expires_at_ms else {
            continue;
        };
        let ttl = dispatch.lease_ttl_ms.unwrap_or(0);
        let overdue = now_ms >= expires_at;
        let remaining_ms = if overdue {
            0
        } else {
            u64::try_from(expires_at - now_ms).unwrap_or(0)
        };
        if overdue && maybe_worker.is_none() {
            maybe_worker = hub.read(|store| match store.worker_get_by_dispatch(&dispatch.id) {
                Ok(w) => Ok(Some(w)),
                Err(OrchError::WorkerNotFound(_)) => Ok(None),
                Err(err) => Err(err),
            })?;
        }
        let probe = match maybe_worker {
            Some(ref w) if w.terminal_state != TerminalState::Released => {
                host.probe_pane(w.pane_id)
            }
            _ => PaneProbe::default(),
        };

        if should_auto_renew_lease(&probe, ttl, remaining_ms) {
            match hub.renew_dispatch_lease(&dispatch.id, now_ms) {
                Ok(_) => {}
                Err(
                    OrchError::AlreadySettled(_)
                    | OrchError::RunClosed(_)
                    | OrchError::ConsumerFenced(_)
                    | OrchError::DispatchNotFound(_)
                    | OrchError::InvalidParams(_),
                ) => {}
                Err(err) => return Err(err),
            }
        } else if overdue {
            match hub.expire_dispatch_lease(&dispatch.id, now_ms) {
                Ok(res) => {
                    if !expired_runs.contains(&res.dispatch.run_id) {
                        expired_runs.push(res.dispatch.run_id);
                    }
                }
                Err(
                    OrchError::AlreadySettled(_)
                    | OrchError::RunClosed(_)
                    | OrchError::InvalidTransition(_)
                    | OrchError::DispatchNotFound(_)
                    | OrchError::InvalidParams(_),
                ) => {}
                Err(err) => return Err(err),
            }
        }
    }
    Ok(expired_runs)
}

pub(crate) fn dispatch_worker_with_events(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    method: &str,
    raw_params: Value,
    caller_pane_id: Option<u32>,
    on_changed: impl FnMut(&str),
) -> Result<Value, OrchError> {
    dispatch_worker_with_events_at(
        hub,
        host,
        method,
        raw_params,
        caller_pane_id,
        terax_orchestration::ids::now_ms(),
        on_changed,
    )
}

pub(crate) fn dispatch_worker_with_events_at(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    method: &str,
    raw_params: Value,
    caller_pane_id: Option<u32>,
    now_ms: i64,
    mut on_changed: impl FnMut(&str),
) -> Result<Value, OrchError> {
    let mut expired = Vec::new();
    if matches!(method, METHOD_ORCH_WORKER_LIST | METHOD_ORCH_WORKER_SHOW) {
        expired = sweep_leases_at(hub, host, now_ms)?;
        for run_id in &expired {
            on_changed(run_id);
        }
    }
    let (val, changed) = match method {
        METHOD_ORCH_WORKER_START => handle_worker_start(hub, host, raw_params, caller_pane_id),
        METHOD_ORCH_WORKER_LIST => handle_worker_list(hub, host, raw_params, caller_pane_id),
        METHOD_ORCH_WORKER_SHOW => handle_worker_show(hub, host, raw_params),
        METHOD_ORCH_WORKER_READ => handle_worker_read(hub, host, raw_params),
        METHOD_ORCH_WORKER_STOP => handle_worker_stop(hub, host, raw_params, caller_pane_id),
        METHOD_ORCH_WORKER_RELEASE => handle_worker_release(hub, host, raw_params, caller_pane_id),
        METHOD_ORCH_WORKER_HEARTBEAT => handle_worker_heartbeat(hub, raw_params, caller_pane_id),
        METHOD_ORCH_WORKER_RETAIN => handle_worker_retain(hub, raw_params, caller_pane_id),
        METHOD_ORCH_WORKER_ABANDON => handle_worker_abandon(hub, raw_params, caller_pane_id),
        other => Err(OrchError::InvalidParams(format!(
            "unsupported worker method '{other}'"
        ))),
    }?;
    if let Some(run_id) = changed {
        if !expired.contains(&run_id) {
            on_changed(&run_id);
        }
    }
    Ok(val)
}

#[cfg(test)]
pub(crate) fn dispatch_worker(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    method: &str,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let mut last_changed: Option<String> = None;
    let val =
        dispatch_worker_with_events(hub, host, method, raw_params, caller_pane_id, |run_id| {
            last_changed = Some(run_id.to_owned());
        })?;
    Ok((val, last_changed))
}

fn handle_worker_start(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerStartParams = parse_params(raw_params, false)?;
    match (&params.spec, &params.task_id) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(OrchError::InvalidParams(
                "worker.start requires exactly one of 'spec' or 'taskId'".into(),
            ));
        }
        _ => {}
    }

    // Validate launch launcher & agent binary BEFORE any DB/worktree/terminal mutation.
    match (params.agent.as_deref(), params.command.as_deref()) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(OrchError::InvalidParams(
                "worker.start requires exactly one of 'agent' or 'command'".into(),
            ));
        }
        (Some(raw_agent), None) => {
            let (_canonical, bin) = resolve_agent_binary(raw_agent, |b| host.binary_exists(b))?;
            if !host.binary_exists(bin) {
                return Err(OrchError::UnsupportedAgent(format!(
                    "agent CLI '{bin}' was not found on PATH; install it or pass --command"
                )));
            }
        }
        (None, Some(cmd)) => {
            validate_custom_command(cmd)?;
        }
    }

    let worktree_target = parse_worktree_target(params.worktree.as_deref())?;
    let effective_lease_ms = params.lease_ms.unwrap_or(DEFAULT_LEASE_TTL_MS);
    if effective_lease_ms != 0
        && !(MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&effective_lease_ms)
    {
        return Err(OrchError::InvalidParams(format!(
            "leaseMs must be 0 or between {MIN_LEASE_TTL_MS} and {MAX_LEASE_TTL_MS}"
        )));
    }
    let retry_of_owned = if let Some(ref raw_retry) = params.retry_of {
        let trimmed = raw_retry.trim();
        if trimmed.is_empty() || trimmed.contains('\0') || trimmed.len() > 128 {
            return Err(OrchError::InvalidParams(
                "retryOf must be 1-128 valid characters".into(),
            ));
        }
        if params.spec.is_some() {
            return Err(OrchError::InvalidParams(
                "retryOf requires 'taskId' for an existing failed or stopped task".into(),
            ));
        }
        Some(trimmed.to_owned())
    } else {
        None
    };

    let reused_existing = if let Some(target_pane_id) = params.pane_id {
        if matches!(worktree_target, WorktreeTarget::New { .. }) {
            return Err(OrchError::InvalidParams(
                "cannot combine 'paneId' with 'worktree' mode 'new:<name>'".into(),
            ));
        }
        if params.project.is_some() || params.base.is_some() {
            return Err(OrchError::InvalidParams(
                "cannot combine 'paneId' with 'project' or 'base'".into(),
            ));
        }
        let (existing_term, existing_placement, probe) =
            host.inspect_existing_pane(target_pane_id)?;
        if let Some(explicit_sid) = params
            .space_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if explicit_sid != existing_placement.space_id {
                return Err(OrchError::InvalidParams(format!(
                    "pane {target_pane_id} belongs to space '{}', not '{explicit_sid}'",
                    existing_placement.space_id
                )));
            }
        }
        hub.read(|store| store.verify_pane_reusable_for_worker(target_pane_id))?;

        let reuse_mode = match probe.agent_state {
            Some(
                st @ (AgentState::Starting
                | AgentState::Working
                | AgentState::NeedsInput
                | AgentState::NeedsApproval),
            ) => {
                return Err(OrchError::InvalidTransition(format!(
                    "pane {target_pane_id} has a busy agent in '{}' state",
                    agent_state_label(st)
                )));
            }
            Some(AgentState::Error) => {
                return Err(OrchError::InvalidTransition(format!(
                    "pane {target_pane_id} agent is in 'error' state; inspect or stop before reusing"
                )));
            }
            Some(AgentState::Idle | AgentState::Done) => {
                validate_tui_reuse_agent(
                    params.agent.as_deref(),
                    params.command.as_deref(),
                    probe.agent_name.as_deref(),
                    |bin| host.binary_exists(bin),
                )?;
                ReuseMode::TuiPrompt
            }
            None | Some(AgentState::Exited) => ReuseMode::Shell,
        };
        Some((existing_term, existing_placement, probe, reuse_mode))
    } else {
        None
    };

    let focus = params.focus.unwrap_or(true);
    let wait_ready_ms = params
        .wait_ready_ms
        .unwrap_or(DEFAULT_WAIT_READY_MS)
        .min(MAX_WAIT_READY_MS);

    let (task, mut dispatch, approved_pre_gates): (Task, Dispatch, Vec<(String, String)>) = hub.write(|store| {
        if let Some(target_pane_id) = params.pane_id {
            store.verify_pane_reusable_for_worker(target_pane_id)?;
        }
        let run_id = resolve_run_id(store, params.run_id.as_deref(), caller_pane_id)?;
        let parent_dispatch_id = match caller_pane_id {
            Some(pane) => match store.worker_active_for_pane(pane)? {
                Some(parent) if parent.run_id == run_id => Some(parent.dispatch_id),
                _ => None,
            },
            None => None,
        };
        if parent_dispatch_id.is_none() {
            let run = store.run_get(&run_id)?;
            verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
        } else if params.task_id.is_some() {
            return Err(OrchError::WrongTerminal(
                "active worker terminals cannot dispatch existing tasks with 'taskId'; pass 'spec' for child tasks".into(),
            ));
        }
        if let Some(ref parent_id) = parent_dispatch_id {
            let parent = store.dispatch_get(parent_id)?;
            if parent.depth >= MAX_WORKER_DEPTH {
                return Err(OrchError::DepthExceeded {
                    max: MAX_WORKER_DEPTH,
                });
            }
        }

        let task = match (&params.spec, &params.task_id) {
            (Some(spec), None) => {
                let title = derive_task_title(spec, params.title.as_deref());
                store.task_create(CreateTaskInput {
                    run_id: run_id.clone(),
                    title,
                    spec: spec.clone(),
                    deps: vec![],
                })?
            }
            (None, Some(tid)) => {
                let existing = store.task_get(tid)?;
                if existing.run_id != run_id {
                    return Err(OrchError::InvalidParams(format!(
                        "task '{}' belongs to run '{}', expected '{run_id}'",
                        existing.id, existing.run_id
                    )));
                }
                existing
            }
            _ => unreachable!(),
        };

        let dispatch = store.dispatch_create(CreateDispatchInput {
            task_id: task.id.clone(),
            parent_dispatch_id,
            retry_of_dispatch_id: retry_of_owned.clone(),
            lease_ttl_ms: Some(effective_lease_ms),
        })?;
        let approved_pre_gates = store
            .gate_list(ListGatesInput {
                run_id: dispatch.run_id.clone(),
                task_id: Some(task.id.clone()),
                status: Some(GateStatus::Approved),
            })?
            .into_iter()
            .filter(|g| g.stage == GateStage::PreDispatch)
            .map(|g| (g.question, g.resolution.unwrap_or_default()))
            .collect();
        Ok((task, dispatch, approved_pre_gates))
    })?;

    let mut residual = ResidualTracker {
        dispatch_id: dispatch.id.clone(),
        task_id: task.id.clone(),
        ..Default::default()
    };

    let ctx = super::launcher::PreambleContext {
        run_id: &dispatch.run_id,
        task_id: &task.id,
        dispatch_id: &dispatch.id,
        parent_pane_id: caller_pane_id,
        task_title: &task.title,
        task_spec: &task.spec,
        decision_gates: &approved_pre_gates,
    };

    let (worker, placement, spawned, reused_pane, launch_mode) =
        if let Some((existing_term, existing_placement, probe, reuse_mode)) = reused_existing {
            residual.worktree_path = Some(existing_placement.worktree_path.clone());
            residual.space_id = Some(existing_placement.space_id.clone());
            residual.pane_id = Some(existing_term.pane_id);

            if focus
                && host.active_space_id().as_deref()
                    != Some(existing_placement.space_id.as_str())
            {
                host.focus_space(&existing_placement.space_id);
            }

            let prompts_dir = match host.prompts_dir() {
                Ok(dir) => dir,
                Err(err) => {
                    return Err(fail_worker_start(
                        hub,
                        "agent_launch",
                        err.to_string(),
                        residual,
                        false,
                    ));
                }
            };

            let (payload, agent_label, prompt_file, launch_mode) = match reuse_mode {
                ReuseMode::TuiPrompt => {
                    let plan = match build_tui_reuse_plan(
                        params.agent.as_deref(),
                        params.command.as_deref(),
                        probe.agent_name.as_deref(),
                        &ctx,
                        &prompts_dir,
                        |bin| host.binary_exists(bin),
                    ) {
                        Ok(plan) => plan,
                        Err(err) => {
                            return Err(fail_worker_start(
                                hub,
                                "agent_launch",
                                err.to_string(),
                                residual,
                                false,
                            ));
                        }
                    };
                    (
                        plan.tui_prompt,
                        plan.agent_label,
                        Some(plan.prompt_file),
                        "tui_prompt",
                    )
                }
                ReuseMode::Shell => {
                    let plan = match build_launch_plan(
                        params.agent.as_deref(),
                        params.command.as_deref(),
                        &ctx,
                        Some(&prompts_dir),
                        |bin| host.binary_exists(bin),
                    ) {
                        Ok(plan) => plan,
                        Err(err) => {
                            return Err(fail_worker_start(
                                hub,
                                "agent_launch",
                                err.to_string(),
                                residual,
                                false,
                            ));
                        }
                    };
                    (plan.shell_command, plan.agent_label, plan.prompt_file, "shell")
                }
            };

            residual.prompt_file = prompt_file.as_ref().map(|p| p.display().to_string());

            let mut has_worker_row = false;
            let (worker, refreshed_dispatch) = match hub.write(|store| {
                let worker = store.worker_register_existing_pane(RegisterWorkerInput {
                    run_id: dispatch.run_id.clone(),
                    dispatch_id: dispatch.id.clone(),
                    parent_pane_id: caller_pane_id,
                    pane_id: existing_term.pane_id,
                    tab_id: existing_term.tab_id,
                    space_id: existing_placement.space_id.clone(),
                    worktree_path: existing_placement.worktree_path.clone(),
                    worktree_name: existing_placement.worktree_name.clone(),
                    project_id: existing_placement.project_id.clone(),
                    agent: agent_label.clone(),
                })?;
                has_worker_row = true;
                let refreshed = dispatch
                    .lease_ttl_ms
                    .map(|_| {
                        store.renew_dispatch_lease(
                            &dispatch.id,
                            terax_orchestration::ids::now_ms(),
                        )
                    })
                    .transpose()?;
                Ok((worker, refreshed))
            }) {
                Ok(pair) => pair,
                Err(err) => {
                    return Err(fail_worker_start(
                        hub,
                        "agent_launch",
                        err.to_string(),
                        residual,
                        has_worker_row,
                    ));
                }
            };
            if let Some(updated) = refreshed_dispatch {
                dispatch = updated;
            }

            if let Err(reason) = host.send_command_to_pane(
                existing_term.pane_id,
                existing_term.pty_id,
                &payload,
            ) {
                return Err(fail_worker_start(
                    hub,
                    "agent_launch",
                    reason,
                    residual,
                    true,
                ));
            }

            (worker, existing_placement, existing_term, true, launch_mode)
        } else {
            let prior_space = if !focus {
                host.active_space_id()
            } else {
                None
            };

            let placement = match worktree_target {
                WorktreeTarget::Current => {
                    host.resolve_current_space(params.space_id.as_deref(), caller_pane_id)
                }
                WorktreeTarget::New { slug } => host.create_worktree_space(
                    params.project.as_deref(),
                    &slug,
                    params.base.as_deref(),
                    caller_pane_id,
                ),
            }
            .map_err(|reason| {
                fail_worker_start(
                    hub,
                    "worktree_create",
                    reason,
                    std::mem::take(&mut residual),
                    false,
                )
            })?;

            residual.worktree_path = Some(placement.worktree_path.clone());
            residual.space_id = Some(placement.space_id.clone());

            let pane_title = format!("{} ({})", task.title, dispatch.id);
            let spawned = match host.create_and_wait_terminal(
                &placement.space_id,
                &placement.worktree_path,
                &pane_title,
                focus,
                wait_ready_ms,
            ) {
                Ok((_pane_id, spawned)) => {
                    if let Some(prev) = prior_space
                        .as_deref()
                        .filter(|id| *id != placement.space_id)
                    {
                        host.focus_space(prev);
                    }
                    spawned
                }
                Err((maybe_pane, reason)) => {
                    if let Some(prev) = prior_space
                        .as_deref()
                        .filter(|id| *id != placement.space_id)
                    {
                        host.focus_space(prev);
                    }
                    residual.pane_id = maybe_pane;
                    return Err(fail_worker_start(
                        hub,
                        "terminal_create",
                        reason,
                        residual,
                        false,
                    ));
                }
            };
            residual.pane_id = Some(spawned.pane_id);

            let prompts_dir = match host.prompts_dir() {
                Ok(dir) => dir,
                Err(err) => {
                    return Err(fail_worker_start(
                        hub,
                        "agent_launch",
                        err.to_string(),
                        residual,
                        false,
                    ));
                }
            };
            let launch_plan = match build_launch_plan(
                params.agent.as_deref(),
                params.command.as_deref(),
                &ctx,
                Some(&prompts_dir),
                |bin| host.binary_exists(bin),
            ) {
                Ok(plan) => plan,
                Err(err) => {
                    return Err(fail_worker_start(
                        hub,
                        "agent_launch",
                        err.to_string(),
                        residual,
                        false,
                    ));
                }
            };
            residual.prompt_file = launch_plan
                .prompt_file
                .as_ref()
                .map(|p| p.display().to_string());

            let mut has_worker_row = false;
            let (worker, refreshed_dispatch) = match hub.write(|store| {
                let worker = store.worker_register(RegisterWorkerInput {
                    run_id: dispatch.run_id.clone(),
                    dispatch_id: dispatch.id.clone(),
                    parent_pane_id: caller_pane_id,
                    pane_id: spawned.pane_id,
                    tab_id: spawned.tab_id,
                    space_id: placement.space_id.clone(),
                    worktree_path: placement.worktree_path.clone(),
                    worktree_name: placement.worktree_name.clone(),
                    project_id: placement.project_id.clone(),
                    agent: launch_plan.agent_label.clone(),
                })?;
                has_worker_row = true;
                let refreshed = dispatch
                    .lease_ttl_ms
                    .map(|_| {
                        store.renew_dispatch_lease(
                            &dispatch.id,
                            terax_orchestration::ids::now_ms(),
                        )
                    })
                    .transpose()?;
                Ok((worker, refreshed))
            }) {
                Ok(pair) => pair,
                Err(err) => {
                    return Err(fail_worker_start(
                        hub,
                        "agent_launch",
                        err.to_string(),
                        residual,
                        has_worker_row,
                    ));
                }
            };
            if let Some(updated) = refreshed_dispatch {
                dispatch = updated;
            }

            if let Err(reason) = host.send_command_to_pane(
                spawned.pane_id,
                spawned.pty_id,
                &launch_plan.shell_command,
            ) {
                return Err(fail_worker_start(
                    hub,
                    "agent_launch",
                    reason,
                    residual,
                    true,
                ));
            }

            (worker, placement, spawned, false, "shell")
        };

    let run_id = dispatch.run_id.clone();
    Ok((
        json!({
            "worker": worker,
            "dispatch": dispatch,
            "task": task,
            "spaceId": placement.space_id,
            "paneId": spawned.pane_id,
            "tabId": spawned.tab_id,
            "ptyId": spawned.pty_id,
            "promptFile": residual.prompt_file,
            "reusedPane": reused_pane,
            "launchMode": launch_mode,
        }),
        Some(run_id),
    ))
}

fn handle_worker_list(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerListParams = parse_params(raw_params, true)?;
    let summary = hub.read(|store| {
        let run_id = resolve_run_id(store, params.run_id.as_deref(), caller_pane_id)?;
        store.run_show(&run_id)
    })?;
    let dispatch_map: HashMap<&str, &Dispatch> = summary
        .dispatches
        .iter()
        .map(|d| (d.id.as_str(), d))
        .collect();
    let task_map: HashMap<&str, &Task> =
        summary.tasks.iter().map(|t| (t.id.as_str(), t)).collect();

    let mut entries = Vec::with_capacity(summary.workers.len());
    for worker in &summary.workers {
        let dsp = dispatch_map.get(worker.dispatch_id.as_str()).copied();
        let task_title = dsp.and_then(|d| task_map.get(d.task_id.as_str()).map(|t| t.title.clone()));
        let probe = if worker.terminal_state == TerminalState::Released {
            PaneProbe::default()
        } else {
            host.probe_pane(worker.pane_id)
        };
        let dsp_status = dsp.map_or(DispatchStatus::Stopped, |d| d.status);
        let liveness = build_liveness_view(&probe, dsp_status, worker.terminal_state);
        entries.push(json!({
            "worker": worker,
            "dispatch": dsp,
            "taskTitle": task_title,
            "liveness": liveness,
        }));
    }
    Ok((json!({ "workers": entries }), None))
}

fn handle_worker_show(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    raw_params: Value,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerDispatchParams = parse_params(raw_params, false)?;
    let (worker, dispatch, task) = hub.read(|store| {
        let worker = store.worker_get_by_dispatch(&params.dispatch_id)?;
        let dispatch = store.dispatch_get(&worker.dispatch_id)?;
        let task = store.task_get(&dispatch.task_id)?;
        Ok((worker, dispatch, task))
    })?;
    let probe = if worker.terminal_state == TerminalState::Released {
        PaneProbe::default()
    } else {
        host.probe_pane(worker.pane_id)
    };
    let liveness = build_liveness_view(&probe, dispatch.status, worker.terminal_state);
    Ok((
        json!({
            "worker": worker,
            "dispatch": dispatch,
            "task": task,
            "liveness": liveness,
        }),
        None,
    ))
}

fn handle_worker_read(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    raw_params: Value,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerReadParams = parse_params(raw_params, false)?;
    let lines = match params.lines {
        Some(0) => {
            return Err(OrchError::InvalidParams(format!(
                "lines must be between 1 and {MAX_READ_LINES}"
            )));
        }
        Some(n) if n > MAX_READ_LINES => {
            return Err(OrchError::InvalidParams(format!(
                "lines must not exceed {MAX_READ_LINES}"
            )));
        }
        Some(n) => n,
        None => DEFAULT_READ_LINES,
    };
    let worker = hub.read(|store| store.worker_get_by_dispatch(&params.dispatch_id))?;
    if worker.terminal_state == TerminalState::Released {
        return Err(OrchError::InvalidTransition(format!(
            "worker for dispatch '{}' has already been released",
            worker.dispatch_id
        )));
    }
    let (pty_id, raw_text) = host.read_pane_tail(worker.pane_id, lines)?;
    let (sliced, truncated) = truncate_tail_utf8(&raw_text, MAX_READ_TAIL_BYTES);
    let line_count = if sliced.is_empty() {
        0
    } else {
        sliced.lines().count()
    };
    Ok((
        json!({
            "dispatchId": worker.dispatch_id,
            "paneId": worker.pane_id,
            "ptyId": pty_id,
            "linesRequested": lines,
            "lineCount": line_count,
            "truncated": truncated,
            "text": sliced,
        }),
        None,
    ))
}

fn verify_worker_supervisor_caller(
    store: &terax_orchestration::Store,
    worker: &Worker,
    caller_pane_id: Option<u32>,
) -> Result<(), OrchError> {
    let run = store.run_get(&worker.run_id)?;
    let child_dispatch = store.dispatch_get(&worker.dispatch_id)?;
    if let (Some(parent_dsp_id), Some(pane)) =
        (child_dispatch.parent_dispatch_id.as_deref(), caller_pane_id)
    {
        if Some(pane) == worker.parent_pane_id && run.coordinator_pane_id != Some(pane) {
            if let Some(active_on_pane) = store.worker_active_for_pane(pane)? {
                if active_on_pane.dispatch_id == parent_dsp_id {
                    store.verify_dispatch_not_fenced(parent_dsp_id)?;
                    return Ok(());
                }
            } else {
                store.verify_dispatch_not_fenced(parent_dsp_id)?;
                return Ok(());
            }
        }
    }
    verify_strict_coordinator_caller(store, &run, caller_pane_id)
}

fn handle_worker_stop(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerStopParams = parse_params(raw_params, false)?;
    let reason = params
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| "stopped by coordinator".to_owned(), str::to_owned);

    let (worker, dispatch, task) = hub.write(|store| {
        let worker = store.worker_get_by_dispatch(&params.dispatch_id)?;
        verify_worker_supervisor_caller(store, &worker, caller_pane_id)?;
        let existing_dispatch = store.dispatch_get(&worker.dispatch_id)?;
        if existing_dispatch.status != DispatchStatus::Active {
            return Err(OrchError::AlreadySettled(format!(
                "dispatch '{}' already settled with status '{}'",
                existing_dispatch.id,
                existing_dispatch.status.as_str()
            )));
        }
        let (dispatch, task) = store.dispatch_settle(
            &existing_dispatch.id,
            DispatchStatus::Stopped,
            Some(reason),
            vec![],
            None,
        )?;
        let worker = store.worker_mark_stopped(&existing_dispatch.id)?;
        Ok((worker, dispatch, task))
    })?;

    host.stop_pane(worker.pane_id)?;
    let run_id = worker.run_id.clone();
    Ok((
        json!({
            "worker": worker,
            "dispatch": dispatch,
            "task": task,
        }),
        Some(run_id),
    ))
}

fn handle_worker_release(
    hub: &OrchHub,
    host: &dyn WorkerHost,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerDispatchParams = parse_params(raw_params, false)?;
    let (worker, close_pane, did_mutate) = hub.write(|store| {
        let existing = store.worker_get_by_dispatch(&params.dispatch_id)?;
        verify_worker_supervisor_caller(store, &existing, caller_pane_id)?;
        if existing.terminal_state == TerminalState::Released {
            return Ok((existing, false, false));
        }
        let released = store.worker_mark_released(&existing.dispatch_id)?;
        let close_pane = released.owns_terminal
            && !store.pane_has_blocking_worker_for_release(
                released.pane_id,
                &released.dispatch_id,
            )?;
        Ok((released, close_pane, true))
    })?;
    if close_pane {
        host.close_pane_force(worker.pane_id)?;
    }
    let changed_run = did_mutate.then(|| worker.run_id.clone());
    let closed_pane_id = close_pane.then_some(worker.pane_id);
    Ok((
        json!({
            "released": true,
            "paneClosed": close_pane,
            "worker": worker,
            "closedPaneId": closed_pane_id,
            "worktreeRetained": true,
        }),
        changed_run,
    ))
}

fn handle_worker_heartbeat(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerHeartbeatParams = parse_params(raw_params, true)?;
    let explicit_dispatch = match params.dispatch_id {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(OrchError::InvalidParams(
                    "dispatchId must not be empty".into(),
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };

    let dispatch = hub.write(|store| {
        let dispatch_id = match explicit_dispatch {
            Some(id) => id,
            None => match caller_pane_id {
                Some(pane) => {
                    if let Some(worker) = store.worker_active_for_pane(pane)? {
                        worker.dispatch_id
                    } else {
                        store.check_caller_pane_not_fenced(pane, None)?;
                        return Err(OrchError::WrongTerminal(
                            "heartbeat requires an active worker terminal or explicit dispatchId"
                                .into(),
                        ));
                    }
                }
                None => {
                    return Err(OrchError::WrongTerminal(
                        "heartbeat requires an active worker terminal or explicit dispatchId"
                            .into(),
                    ));
                }
            },
        };
        store.worker_heartbeat(WorkerHeartbeatInput {
            dispatch_id,
            caller_pane_id,
            phase: params.phase,
        })
    })?;
    Ok((json!({ "dispatch": dispatch }), None))
}

fn handle_worker_retain(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerDispatchParams = parse_params(raw_params, false)?;
    let (worker, did_mutate) = hub.write(|store| {
        let existing = store.worker_get_by_dispatch(&params.dispatch_id)?;
        verify_worker_supervisor_caller(store, &existing, caller_pane_id)?;
        let was_retained = existing.retained;
        let retained = store.worker_retain(&existing.dispatch_id)?;
        Ok((retained, !was_retained))
    })?;
    Ok((
        json!({
            "retained": true,
            "worker": worker,
        }),
        did_mutate.then(|| worker.run_id.clone()),
    ))
}

fn handle_worker_abandon(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerStopParams = parse_params(raw_params, false)?;
    let res = hub.write(|store| {
        let existing = store.worker_get_by_dispatch(&params.dispatch_id)?;
        verify_worker_supervisor_caller(store, &existing, caller_pane_id)?;
        store.worker_abandon(AbandonWorkerInput {
            dispatch_id: existing.dispatch_id,
            reason: params.reason,
        })
    })?;
    let run_id = res.dispatch.run_id.clone();
    Ok((
        json!({
            "abandoned": true,
            "worker": res.worker,
            "dispatch": res.dispatch,
            "task": res.task,
        }),
        Some(run_id),
    ))
}
