use std::collections::{HashMap, HashSet};

use serde::Serialize;
use tauri::{AppHandle, Manager};
use terax_orchestration::{OrchError, OrchHub, RunStatus};

use crate::modules::{fs, workspace_state};

use super::OrchestrationService;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationPaneNode {
    pub pane_id: u32,
    pub tab_id: u32,
    pub space_id: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationWorkerNode {
    pub worker_id: String,
    pub run_id: String,
    pub dispatch_id: String,
    pub pane_id: u32,
    pub parent_pane_id: Option<u32>,
    pub tab_id: u32,
    pub space_id: String,
    pub worktree_path: String,
    pub agent: String,
    pub task_id: String,
    pub task_title: String,
    pub status: String,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationAgentTree {
    pub panes: Vec<OrchestrationPaneNode>,
    pub workers: Vec<OrchestrationWorkerNode>,
}

pub(crate) fn collect_worker_nodes(
    hub: &OrchHub,
    open_pane_ids: &HashSet<u32>,
) -> Result<Vec<OrchestrationWorkerNode>, OrchError> {
    hub.read(|store| {
        let raw_workers = store.worker_list_non_released()?;
        if raw_workers.is_empty() {
            return Ok(Vec::new());
        }

        let mut run_statuses: HashMap<String, RunStatus> = HashMap::new();
        let mut nodes = Vec::with_capacity(raw_workers.len());
        for worker in raw_workers {
            let run_status = if let Some(&cached) = run_statuses.get(&worker.run_id) {
                cached
            } else {
                let run = store.run_get(&worker.run_id)?;
                run_statuses.insert(worker.run_id.clone(), run.status);
                run.status
            };

            if run_status != RunStatus::Open && !open_pane_ids.contains(&worker.pane_id) {
                continue;
            }

            let dispatch = store.dispatch_get(&worker.dispatch_id)?;
            let task = store.task_get(&dispatch.task_id)?;
            nodes.push(OrchestrationWorkerNode {
                worker_id: worker.id,
                run_id: worker.run_id,
                dispatch_id: worker.dispatch_id,
                pane_id: worker.pane_id,
                parent_pane_id: worker.parent_pane_id,
                tab_id: worker.tab_id,
                space_id: worker.space_id,
                worktree_path: worker.worktree_path,
                agent: worker.agent,
                task_id: task.id,
                task_title: task.title,
                status: dispatch.status.as_str().to_owned(),
                updated_at_ms: dispatch.settled_at_ms.unwrap_or(worker.created_at_ms),
            });
        }
        Ok(nodes)
    })
}

fn build_agent_tree_for_app(app: &AppHandle) -> Result<OrchestrationAgentTree, String> {
    let records = workspace_state::list_terminal_panes(app, None)?;
    let mut panes = Vec::with_capacity(records.len());
    let mut open_pane_ids = HashSet::with_capacity(records.len());
    for record in records {
        open_pane_ids.insert(record.pane_id);
        panes.push(OrchestrationPaneNode {
            pane_id: record.pane_id,
            tab_id: record.tab_id,
            space_id: record.space_id,
            title: (!record.private).then_some(record.title),
        });
    }

    let Some(service) = app.try_state::<OrchestrationService>() else {
        return Ok(OrchestrationAgentTree {
            panes,
            workers: Vec::new(),
        });
    };

    let maybe_hub = if let Some(existing) = service.hub_if_initialized() {
        Some(existing)
    } else if OrchestrationService::db_path(app).is_ok_and(|path| path.exists()) {
        Some(service.hub(app).map_err(|err| err.to_string())?)
    } else {
        None
    };

    let workers = match maybe_hub {
        Some(hub) => collect_worker_nodes(&hub, &open_pane_ids).map_err(|err| err.to_string())?,
        None => Vec::new(),
    };

    Ok(OrchestrationAgentTree { panes, workers })
}

#[tauri::command]
#[specta::specta]
pub async fn orchestration_agent_tree(app: AppHandle) -> Result<OrchestrationAgentTree, String> {
    fs::blocking(move || build_agent_tree_for_app(&app)).await
}
