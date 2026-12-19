pub mod model;
pub mod store;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager, State};

use crate::modules::fs::{blocking, to_canon};
use crate::modules::git::clone::{
    CloneProgress, clone_repo, validate_clone_url, validate_folder_name,
};
use crate::modules::git::operations::resolve_repo;
use crate::modules::git::review::change_totals;
use crate::modules::workspace::{WorkspaceEnv, WorkspaceRegistry};

const MAX_ACTIVE_CLONES: usize = 4;
const MAX_STATS_PATHS: usize = 32;

#[derive(Clone, Default)]
pub struct ProjectsState(Arc<ProjectsInner>);

#[derive(Default)]
struct ProjectsInner {
    lock: Mutex<()>,
    clones: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub root: String,
    pub added_at: f64,
    pub exists: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsSnapshot {
    pub projects: Vec<ProjectView>,
    pub clone_dir: String,
}

#[derive(Clone, Debug, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCloneRequest {
    pub clone_id: String,
    pub url: String,
    pub parent_dir: String,
    pub folder_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeChangeStats {
    pub path: String,
    pub files: u32,
    pub added: u32,
    pub removed: u32,
    pub error: Option<String>,
}

struct CloneGuard {
    state: ProjectsState,
    id: String,
}

impl Drop for CloneGuard {
    fn drop(&mut self) {
        if let Ok(mut clones) = self.state.0.clones.lock() {
            clones.remove(&self.id);
        }
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

fn store_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("projects.json"))
        .map_err(|e| e.to_string())
}

fn default_clone_dir() -> Result<String, String> {
    dirs::home_dir()
        .map(|home| to_canon(home.join("Tetra").join("Projects")))
        .ok_or_else(|| "could not resolve home directory".to_owned())
}

fn snapshot_clone_dir(file: &model::ProjectsFile) -> Result<String, String> {
    match &file.clone_dir {
        Some(dir) if !dir.trim().is_empty() => Ok(dir.clone()),
        _ => default_clone_dir(),
    }
}

fn to_view(project: model::Project, exists: bool) -> ProjectView {
    ProjectView {
        id: project.id,
        name: project.name,
        root: project.root,
        added_at: project.added_at,
        exists,
    }
}

fn validate_clone_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err("invalid clone id".to_owned());
    }
    Ok(())
}

fn expand_parent_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("clone location is required".to_owned());
    }
    let expanded = if trimmed == "~" {
        dirs::home_dir().ok_or_else(|| "could not resolve home directory".to_owned())?
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let home =
            dirs::home_dir().ok_or_else(|| "could not resolve home directory".to_owned())?;
        home.join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    if !expanded.is_absolute() {
        return Err("clone location must be an absolute path".to_owned());
    }
    Ok(expanded)
}

pub(crate) fn list_projects_blocking(
    app: &AppHandle,
    state: &ProjectsState,
) -> Result<ProjectsSnapshot, String> {
    let store = store_path(app)?;
    let _guard = state.0.lock.lock().expect("projects lock poisoned");
    let file = store::load(&store)?;
    let registry = app.state::<WorkspaceRegistry>();
    let projects = file
        .projects
        .iter()
        .map(|project| {
            let exists = Path::new(&project.root).is_dir();
            if exists {
                let _ = registry.authorize(&project.root);
            }
            to_view(project.clone(), exists)
        })
        .collect();
    let clone_dir = snapshot_clone_dir(&file)?;
    Ok(ProjectsSnapshot {
        projects,
        clone_dir,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn project_list(
    app: AppHandle,
    state: State<'_, ProjectsState>,
) -> Result<ProjectsSnapshot, String> {
    let state = state.inner().clone();
    blocking(move || list_projects_blocking(&app, &state)).await
}

#[tauri::command]
#[specta::specta]
pub async fn project_add_local(
    app: AppHandle,
    state: State<'_, ProjectsState>,
    path: String,
) -> Result<ProjectView, String> {
    let store = store_path(&app)?;
    let state = state.inner().clone();
    blocking(move || {
        let trimmed = path.trim();
        let canonical = std::fs::canonicalize(trimmed)
            .map_err(|e| format!("Could not open folder {trimmed}: {e}"))?;
        if !canonical.is_dir() {
            return Err(format!("Not a directory: {}", to_canon(&canonical)));
        }
        let registry = app.state::<WorkspaceRegistry>();
        let authorized = registry.authorize(&canonical).map_err(|e| e.to_string())?;
        let authorized_str = to_canon(&authorized);
        let repo = resolve_repo(&registry, &authorized_str, &WorkspaceEnv::Local)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Not a Git repository: {authorized_str}"))?;
        let repo_root = registry
            .authorize(&repo.repo_root)
            .map_err(|e| e.to_string())?;
        let repo_str = to_canon(&repo_root);

        let _guard = state.0.lock.lock().expect("projects lock poisoned");
        let mut file = store::load(&store)?;
        let (project, existed) = model::add(&mut file, &repo_str, now_ms())?;
        if !existed {
            store::save(&store, &file)?;
        }
        Ok(to_view(project, true))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn project_clone(
    app: AppHandle,
    state: State<'_, ProjectsState>,
    request: ProjectCloneRequest,
    on_progress: tauri::ipc::Channel<CloneProgress>,
) -> Result<ProjectView, String> {
    validate_clone_id(&request.clone_id)?;
    let url = validate_clone_url(&request.url).map_err(|e| e.to_string())?;
    let folder = validate_folder_name(&request.folder_name).map_err(|e| e.to_string())?;
    let parent_dir = expand_parent_dir(&request.parent_dir)?;
    let target = parent_dir.join(&folder);
    let store = store_path(&app)?;

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut clones = state.0.clones.lock().expect("clones lock poisoned");
        if clones.len() >= MAX_ACTIVE_CLONES {
            return Err("Too many clones in progress".to_owned());
        }
        if clones.contains_key(&request.clone_id) {
            return Err("Clone already in progress".to_owned());
        }
        clones.insert(request.clone_id.clone(), Arc::clone(&cancel));
    }
    let _slot = CloneGuard {
        state: state.inner().clone(),
        id: request.clone_id,
    };
    let state_for_work = state.inner().clone();

    blocking(move || {
        clone_repo(&url, &target, false, &cancel, |progress| {
            let _ = on_progress.send(progress);
        })
        .map_err(|e| e.to_string())?;

        let registry = app.state::<WorkspaceRegistry>();
        let canonical = registry.authorize(&target).map_err(|e| e.to_string())?;
        let root_str = to_canon(&canonical);
        let parent_str = std::fs::canonicalize(&parent_dir)
            .map(to_canon)
            .unwrap_or_else(|_| to_canon(&parent_dir));

        let _guard = state_for_work.0.lock.lock().expect("projects lock poisoned");
        let mut file = store::load(&store)?;
        let (project, existed) = model::add(&mut file, &root_str, now_ms())?;
        let dir_changed = file.clone_dir.as_deref() != Some(parent_str.as_str());
        if dir_changed {
            file.clone_dir = Some(parent_str);
        }
        if !existed || dir_changed {
            store::save(&store, &file)?;
        }
        Ok(to_view(project, true))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn project_clone_cancel(
    state: State<'_, ProjectsState>,
    clone_id: String,
) -> Result<bool, String> {
    validate_clone_id(&clone_id)?;
    let clones = state.0.clones.lock().expect("clones lock poisoned");
    let Some(flag) = clones.get(&clone_id) else {
        return Ok(false);
    };
    flag.store(true, Ordering::Relaxed);
    Ok(true)
}

#[tauri::command]
#[specta::specta]
pub async fn project_rename(
    app: AppHandle,
    state: State<'_, ProjectsState>,
    id: String,
    name: String,
) -> Result<ProjectView, String> {
    let store = store_path(&app)?;
    let state = state.inner().clone();
    blocking(move || {
        let _guard = state.0.lock.lock().expect("projects lock poisoned");
        let mut file = store::load(&store)?;
        let project = model::rename(&mut file, &id, &name)?;
        store::save(&store, &file)?;
        let exists = Path::new(&project.root).is_dir();
        Ok(to_view(project, exists))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn project_remove(
    app: AppHandle,
    state: State<'_, ProjectsState>,
    id: String,
) -> Result<bool, String> {
    let store = store_path(&app)?;
    let state = state.inner().clone();
    blocking(move || {
        let _guard = state.0.lock.lock().expect("projects lock poisoned");
        let mut file = store::load(&store)?;
        let removed = model::remove(&mut file, &id);
        if removed {
            store::save(&store, &file)?;
        }
        Ok(removed)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn project_worktree_stats(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<Vec<WorktreeChangeStats>, String> {
    if paths.len() > MAX_STATS_PATHS {
        return Err(format!("too many worktrees requested (max {MAX_STATS_PATHS})"));
    }
    blocking(move || {
        let registry = app.state::<WorkspaceRegistry>();
        Ok(paths
            .into_iter()
            .map(|path| match change_totals(&registry, &path) {
                Ok(totals) => WorktreeChangeStats {
                    path,
                    files: totals.files,
                    added: totals.added,
                    removed: totals.removed,
                    error: None,
                },
                Err(err) => WorktreeChangeStats {
                    path,
                    files: 0,
                    added: 0,
                    removed: 0,
                    error: Some(err.to_string()),
                },
            })
            .collect())
    })
    .await
}
