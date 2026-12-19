use std::collections::{HashMap, HashSet};

use serde::Serialize;
use tauri::{AppHandle, Manager};
use terax_orchestration::{DispatchStatus, OrchError, OrchHub, RunStatus};

use crate::modules::{fs, pty::PtyState, workspace_state};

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

pub(super) fn worker_node_rank(
    run_status: RunStatus,
    dispatch_status: DispatchStatus,
    created_at_ms: i64,
    seq_idx: usize,
) -> (bool, bool, i64, usize) {
    (
        run_status == RunStatus::Open,
        dispatch_status == DispatchStatus::Active,
        created_at_ms,
        seq_idx,
    )
}

pub(crate) fn collect_worker_nodes(
    hub: &OrchHub,
    live_pane_ids: &HashSet<u32>,
) -> Result<Vec<OrchestrationWorkerNode>, OrchError> {
    hub.read(|store| {
        let raw_workers = store.worker_list_non_released()?;
        if raw_workers.is_empty() {
            return Ok(Vec::new());
        }

        let mut winners: Vec<((bool, bool, i64, usize), OrchestrationWorkerNode)> =
            Vec::with_capacity(raw_workers.len());
        let mut index_by_pane: HashMap<u32, usize> = HashMap::with_capacity(raw_workers.len());
        for (seq_idx, worker) in raw_workers.into_iter().enumerate() {
            if !live_pane_ids.contains(&worker.pane_id) {
                continue;
            }

            let run = store.run_get(&worker.run_id)?;
            let dispatch = store.dispatch_get(&worker.dispatch_id)?;
            let task = store.task_get(&dispatch.task_id)?;
            let parent_pane_id = worker
                .parent_pane_id
                .filter(|parent| live_pane_ids.contains(parent));
            let rank = worker_node_rank(run.status, dispatch.status, worker.created_at_ms, seq_idx);
            let node = OrchestrationWorkerNode {
                worker_id: worker.id,
                run_id: worker.run_id,
                dispatch_id: worker.dispatch_id,
                pane_id: worker.pane_id,
                parent_pane_id,
                tab_id: worker.tab_id,
                space_id: worker.space_id,
                worktree_path: worker.worktree_path,
                agent: worker.agent,
                task_id: task.id,
                task_title: task.title,
                status: dispatch.status.as_str().to_owned(),
                updated_at_ms: dispatch.settled_at_ms.unwrap_or(worker.created_at_ms),
            };
            if let Some(&existing_idx) = index_by_pane.get(&node.pane_id) {
                if rank > winners[existing_idx].0 {
                    winners[existing_idx] = (rank, node);
                }
            } else {
                let idx = winners.len();
                index_by_pane.insert(node.pane_id, idx);
                winners.push((rank, node));
            }
        }
        Ok(winners.into_iter().map(|(_, node)| node).collect())
    })
}

fn build_agent_tree_for_app(app: &AppHandle) -> Result<OrchestrationAgentTree, String> {
    let records = workspace_state::list_terminal_panes(app, None)?;
    let pty_state = app.try_state::<PtyState>();
    let mut panes = Vec::with_capacity(records.len());
    let mut live_pane_ids = HashSet::with_capacity(records.len());
    for record in records {
        if pty_state
            .as_ref()
            .and_then(|ptys| ptys.pane_meta("main", record.pane_id))
            .is_some_and(|meta| meta.alive)
        {
            live_pane_ids.insert(record.pane_id);
        }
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
        Some(hub) => collect_worker_nodes(&hub, &live_pane_ids).map_err(|err| err.to_string())?,
        None => Vec::new(),
    };

    Ok(OrchestrationAgentTree { panes, workers })
}

#[tauri::command]
#[specta::specta]
pub async fn orchestration_agent_tree(app: AppHandle) -> Result<OrchestrationAgentTree, String> {
    fs::blocking(move || build_agent_tree_for_app(&app)).await
}
