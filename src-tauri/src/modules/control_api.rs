use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};
use terax_control_protocol::{
    ControlRequest, ControlResponse, METHOD_PROJECT_LIST, METHOD_SPACE_FOCUS, METHOD_SPACE_LIST,
    METHOD_WORKTREE_ARCHIVE, METHOD_WORKTREE_CREATE, METHOD_WORKTREE_LIST, METHOD_WORKTREE_OPEN,
};

use crate::modules::fs::to_canon;
use crate::modules::git::task_worktree::{
    self, TaskBase, TaskCreateRequest, TaskRecord, TaskStatus,
};
use crate::modules::git::worktree::RemoveBlocker;
use crate::modules::projects::{ProjectView, ProjectsState, list_projects_blocking};
use crate::modules::workspace::{WorkspaceEnv, WorkspaceRegistry};
use crate::modules::workspace_state::{self, SpaceSummary};

const MAX_NAME_LEN: usize = 120;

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
struct ApiError {
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub(crate) fn dispatch(request: ControlRequest, app: &AppHandle) -> ControlResponse {
    let id = request.id.clone();
    let outcome = match request.method.as_str() {
        METHOD_PROJECT_LIST => handle_project_list(app),
        METHOD_WORKTREE_LIST => handle_worktree_list(app, request.params),
        METHOD_WORKTREE_CREATE => handle_worktree_create(app, request.params),
        METHOD_WORKTREE_OPEN => handle_worktree_open(app, request.params),
        METHOD_WORKTREE_ARCHIVE => handle_worktree_archive(app, request.params),
        METHOD_SPACE_LIST => handle_space_list(app),
        METHOD_SPACE_FOCUS => handle_space_focus(app, request.params),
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

fn projects_state(app: &AppHandle) -> Result<ProjectsState, ApiError> {
    app.try_state::<ProjectsState>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| ApiError::new("internal_error", "projects registry is unavailable"))
}

fn home_dir() -> Result<std::path::PathBuf, ApiError> {
    dirs::home_dir().ok_or_else(|| ApiError::new("internal_error", "home directory unavailable"))
}

fn handle_project_list(app: &AppHandle) -> Result<Value, ApiError> {
    let state = projects_state(app)?;
    let snapshot =
        list_projects_blocking(app, &state).map_err(|e| ApiError::new("internal_error", e))?;
    serde_json::to_value(snapshot)
        .map_err(|e| ApiError::new("internal_error", format!("serialize projects: {e}")))
}

fn canon_or_string(raw: &str) -> String {
    let trimmed = raw.trim();
    std::fs::canonicalize(trimmed)
        .map(to_canon)
        .unwrap_or_else(|_| trimmed.to_owned())
}

fn resolve_project<'a>(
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
            if !params.include_archived && record.status == TaskStatus::Archived {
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

fn parse_task_base(raw: Option<&str>) -> Result<Option<TaskBase>, ApiError> {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::modules::git::task_worktree::{TaskBase, TaskRecord, TaskStatus};
    use crate::modules::projects::ProjectView;

    use super::{parse_task_base, resolve_project, resolve_worktree};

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
            sample_project("proj-1", "terux", "/tmp/a/terux"),
            sample_project("proj-2", "terux", "/tmp/b/terux"),
            sample_project("proj-3", "orca", "/tmp/c/orca"),
        ];

        assert_eq!(resolve_project(&projects, "proj-2").unwrap().id, "proj-2");
        assert_eq!(
            resolve_project(&projects, "/tmp/a/terux").unwrap().id,
            "proj-1"
        );
        assert_eq!(resolve_project(&projects, "ORCA").unwrap().id, "proj-3");

        let ambig = resolve_project(&projects, "terux").expect_err("ambiguous name");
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
}
