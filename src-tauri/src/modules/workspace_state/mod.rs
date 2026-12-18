use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager, Webview};
use terax_state::settings_store::SettingsStore;
use terax_state::workspace::close::{CloseOutcome, ClosePlan, ClosePolicy, CloseTarget};
use terax_state::workspace::pane::{PaneAction, SplitDir};
use terax_state::workspace::persistence::{self, BootOptions, WORKSPACE_STORE_NAME};
use terax_state::workspace::{OpenTab, TabId, TabKind, Workspace, WorkspaceCommand, WorkspaceEnv};

use crate::modules::{fs, pty::PtyState, state_stream::StateStream, workspace};
use crate::{LaunchInbox, LaunchOwner};

const DEBOUNCE: Duration = Duration::from_secs(3);
const FIRST_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);

struct Session {
    model: Workspace,
    path: PathBuf,
    pending_plan: Option<ClosePlan>,
    generation: u64,
    saved: u64,
    deadline: Instant,
    scheduled: bool,
    published_diffs: HashSet<TabId>,
}

#[derive(Default)]
struct Inner {
    session: Mutex<Option<Session>>,
    last_write: Mutex<Option<Vec<u8>>>,
}

#[derive(Clone, Default)]
pub(crate) struct WorkspaceService(Arc<Inner>);

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

impl Session {
    fn publish(&mut self, stream: &StateStream, ids: &[String]) -> bool {
        let mut updates = vec![(
            "workspace".into(),
            Some(serde_json::json!(self.model.view())),
        )];
        updates.extend(ids.iter().map(|id| {
            (
                format!("space:{id}"),
                self.model
                    .space_view(id)
                    .map(|view| serde_json::json!(view)),
            )
        }));

        // Diff text is immutable for the lifetime of its tab ID. Keep its
        // content in a dedicated topic so metadata changes never queue it.
        let mut live_diffs = HashSet::new();
        for tab in self.model.spaces().iter().flat_map(|space| &space.tabs) {
            if let TabKind::AiDiff {
                original_content,
                proposed_content,
                ..
            } = &tab.kind
            {
                live_diffs.insert(tab.id);
                if !self.published_diffs.remove(&tab.id) {
                    updates.push((
                        format!("workspace-diff:{}", tab.id),
                        Some(serde_json::json!({
                            "originalContent": original_content,
                            "proposedContent": proposed_content,
                        })),
                    ));
                }
            }
        }
        for id in self.published_diffs.drain() {
            updates.push((format!("workspace-diff:{id}"), None));
        }
        self.published_diffs = live_diffs;
        stream.replace_topics(updates)
    }
}

fn write_workspace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("missing workspace directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    fs::file::write_atomic(path, bytes).map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    {
        // The store's app-data directory may itself have just been created.
        // Sync both entries on every write so failed syncs remain retryable.
        sync_directory(parent).map_err(|e| e.to_string())?;
        if let Some(ancestor) = parent.parent() {
            sync_directory(ancestor).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn sync_directory(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

impl WorkspaceService {
    fn with_session<T>(
        &self,
        action: impl FnOnce(&mut Session) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut slot = self.0.session.lock().unwrap();
        action(slot.as_mut().ok_or("workspace has not booted")?)
    }

    fn changed(&self, session: &mut Session) {
        session.generation += 1;
        session.deadline = Instant::now() + DEBOUNCE;
        if session.scheduled {
            return;
        }
        session.scheduled = true;
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut retry = FIRST_RETRY;
            loop {
                let session_service = service.clone();
                let delay = fs::blocking(move || {
                    session_service.with_session(|session| {
                        if session.saved == session.generation {
                            session.scheduled = false;
                            return Ok(None);
                        }
                        Ok(Some(
                            session.deadline.saturating_duration_since(Instant::now()),
                        ))
                    })
                })
                .await;
                match delay {
                    Ok(None) => return,
                    Ok(Some(delay)) if delay.is_zero() => {
                        let writer = service.clone();
                        match fs::blocking(move || writer.flush()).await {
                            Ok(()) => retry = FIRST_RETRY,
                            Err(e) => {
                                log::error!("Could not save workspace: {e}");
                                tokio::time::sleep(retry).await;
                                retry = (retry * 2).min(MAX_RETRY);
                            }
                        }
                    }
                    Ok(Some(delay)) => tokio::time::sleep(delay).await,
                    Err(e) => {
                        log::error!("Could not check workspace autosave: {e}");
                        tokio::time::sleep(retry).await;
                        retry = (retry * 2).min(MAX_RETRY);
                    }
                }
            }
        });
    }

    pub(crate) fn flush(&self) -> Result<(), String> {
        let mut last_write = self.0.last_write.lock().unwrap();
        let (path, generation, bytes, active_tabs) = {
            let slot = self.0.session.lock().unwrap();
            let Some(session) = slot.as_ref() else {
                return Ok(());
            };
            if session.saved == session.generation {
                return Ok(());
            }
            (
                session.path.clone(),
                session.generation,
                persistence::save_workspace(&session.model).map_err(|e| e.to_string())?,
                persistence::active_tab_ids(&session.model),
            )
        };
        if last_write.as_ref() != Some(&bytes) {
            write_workspace(&path, &bytes)?;
            *last_write = Some(bytes);
        }
        self.with_session(|session| {
            session.saved = generation;
            persistence::record_saved_active_tab_ids(&mut session.model, active_tabs);
            Ok(())
        })
    }
}

fn terminal_leaf(
    model: &Workspace,
    tab: TabId,
    leaf: u32,
) -> Option<(
    &terax_state::workspace::TerminalTab,
    &terax_state::workspace::SpaceMeta,
)> {
    let space = model.space_for_tab(tab)?;
    let tab = space.tabs.iter().find(|candidate| candidate.id == tab)?;
    match &tab.kind {
        TabKind::Terminal(terminal) if terminal.tree.has_leaf(leaf) => {
            Some((terminal, &space.meta))
        }
        _ => None,
    }
}

pub(crate) fn with_terminal_leaf<T>(
    app: &AppHandle,
    tab: TabId,
    leaf: u32,
    action: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    app.state::<WorkspaceService>().with_session(|session| {
        terminal_leaf(&session.model, tab, leaf)
            .ok_or("workspace terminal is no longer available")?;
        action()
    })
}

#[derive(Clone, serde::Serialize)]
pub(crate) struct ControlContext {
    window_id: &'static str,
    space_id: String,
    tab_id: Option<TabId>,
    pane_id: Option<u32>,
    source: &'static str,
}

fn resolve_control_context(model: &Workspace, caller: Option<u32>) -> Option<ControlContext> {
    if let Some(leaf) = caller {
        for space in model.spaces() {
            if let Some(tab) = space.tabs.iter().find(|tab| {
                matches!(&tab.kind, TabKind::Terminal(terminal) if terminal.tree.has_leaf(leaf))
            }) {
                return Some(ControlContext {
                    window_id: "main",
                    space_id: space.meta.id.clone(),
                    tab_id: Some(tab.id),
                    pane_id: Some(leaf),
                    source: "caller",
                });
            }
        }
    }

    let id = model.active_id()?;
    let space = model.spaces().iter().find(|space| space.meta.id == id)?;
    let tab = space
        .tabs
        .iter()
        .find(|tab| Some(tab.id) == space.active_tab_id);
    Some(ControlContext {
        window_id: "main",
        space_id: id.to_owned(),
        tab_id: tab.map(|tab| tab.id),
        pane_id: tab.and_then(|tab| match &tab.kind {
            TabKind::Terminal(terminal) => Some(terminal.active_leaf_id),
            _ => None,
        }),
        source: "active",
    })
}

pub(crate) fn control_context(
    app: &AppHandle,
    caller: Option<u32>,
) -> Result<ControlContext, String> {
    app.state::<WorkspaceService>().with_session(|session| {
        resolve_control_context(&session.model, caller)
            .ok_or_else(|| "workspace has no active space".to_owned())
    })
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpaceSummary {
    pub id: String,
    pub name: String,
    pub root: Option<String>,
    pub project_id: Option<String>,
    pub active: bool,
    pub tab_count: usize,
    pub active_tab_id: Option<TabId>,
    pub env: WorkspaceEnv,
}

fn summarize_space(space: &terax_state::workspace::Space, active_id: Option<&str>) -> SpaceSummary {
    SpaceSummary {
        id: space.meta.id.clone(),
        name: space.meta.name.clone(),
        root: space.meta.root.clone(),
        project_id: space.meta.project_id.clone(),
        active: active_id == Some(space.meta.id.as_str()),
        tab_count: space.tabs.len(),
        active_tab_id: space.active_tab_id,
        env: space.meta.env.clone(),
    }
}

pub(crate) fn list_spaces(app: &AppHandle) -> Result<Vec<SpaceSummary>, String> {
    app.state::<WorkspaceService>().with_session(|session| {
        let active_id = session.model.active_id();
        Ok(session
            .model
            .spaces()
            .iter()
            .map(|space| summarize_space(space, active_id))
            .collect())
    })
}

pub(crate) fn focus_space(app: &AppHandle, space_id: &str) -> Result<SpaceSummary, String> {
    let service = app.state::<WorkspaceService>();
    service.with_session(|s| {
        let command = WorkspaceCommand::SwitchSpace {
            space_id: space_id.to_owned(),
        };
        let affected = s.model.affected_spaces(&command);
        s.model
            .apply(command, now())
            .map_err(|e| format!("{e:?}"))?;
        if s.publish(&app.state::<StateStream>(), &affected) {
            service.changed(s);
        }
        let active_id = s.model.active_id();
        s.model
            .spaces()
            .iter()
            .find(|space| space.meta.id == space_id)
            .map(|space| summarize_space(space, active_id))
            .ok_or_else(|| "UnknownSpace".to_owned())
    })
}

pub(crate) fn active_space_id(app: &AppHandle) -> Result<Option<String>, String> {
    app.state::<WorkspaceService>()
        .with_session(|s| Ok(s.model.active_id().map(str::to_owned)))
}

pub(crate) fn open_worktree_space(
    app: &AppHandle,
    project_id: Option<String>,
    name: String,
    path: String,
) -> Result<(SpaceSummary, bool), String> {
    let canonical = std::fs::canonicalize(&path)
        .map_err(|e| format!("could not resolve worktree path {path}: {e}"))?;
    if !canonical.is_dir() {
        return Err(format!(
            "worktree path is not a directory: {}",
            fs::to_canon(&canonical)
        ));
    }
    let registry = app.state::<workspace::WorkspaceRegistry>();
    let authorized = registry.authorize(&canonical).map_err(|e| e.to_string())?;
    let canon_str = fs::to_canon(&authorized);

    let service = app.state::<WorkspaceService>();
    service.with_session(|s| {
        let existing_id = s
            .model
            .spaces()
            .iter()
            .find(|space| {
                space.meta.root.as_deref().is_some_and(|root| {
                    root == canon_str
                        || std::fs::canonicalize(root)
                            .ok()
                            .map(fs::to_canon)
                            .as_deref()
                            == Some(canon_str.as_str())
                })
            })
            .map(|space| space.meta.id.clone());

        let created = existing_id.is_none();
        let command = match existing_id {
            Some(space_id) => WorkspaceCommand::SwitchSpace { space_id },
            None => WorkspaceCommand::CreateSpace {
                name,
                root: Some(canon_str.clone()),
                env: WorkspaceEnv::Local,
                project_id,
            },
        };
        let mut affected = s.model.affected_spaces(&command);
        let is_create = matches!(command, WorkspaceCommand::CreateSpace { .. });
        s.model
            .apply(command, now())
            .map_err(|e| format!("{e:?}"))?;
        if is_create {
            affected.extend(s.model.active_id().map(str::to_owned));
        }
        if s.publish(&app.state::<StateStream>(), &affected) {
            service.changed(s);
        }
        let active_id = s.model.active_id();
        let target_id = active_id.ok_or_else(|| "UnknownSpace".to_owned())?;
        let summary = s
            .model
            .spaces()
            .iter()
            .find(|space| space.meta.id == target_id)
            .map(|space| summarize_space(space, active_id))
            .ok_or_else(|| "UnknownSpace".to_owned())?;
        Ok((summary, created))
    })
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalPaneRecord {
    pub space_id: String,
    pub space_name: String,
    pub tab_id: TabId,
    pub pane_id: u32,
    pub title: String,
    pub cwd: Option<String>,
    pub active_space: bool,
    pub active_tab: bool,
    pub active_pane: bool,
    pub private: bool,
    pub blocks: bool,
}

fn collect_terminal_panes(
    model: &Workspace,
    space_filter: Option<&str>,
) -> Result<Vec<TerminalPaneRecord>, String> {
    if let Some(filter) = space_filter {
        if !model.spaces().iter().any(|space| space.meta.id == filter) {
            return Err("UnknownSpace".to_owned());
        }
    }
    let active_space_id = model.active_id();
    let mut records = Vec::new();
    for space in model.spaces() {
        if space_filter.is_some_and(|filter| space.meta.id != filter) {
            continue;
        }
        let active_space = active_space_id == Some(space.meta.id.as_str());
        for tab in &space.tabs {
            let TabKind::Terminal(terminal) = &tab.kind else {
                continue;
            };
            let active_tab = space.active_tab_id == Some(tab.id);
            let title = terminal
                .custom_title
                .clone()
                .unwrap_or_else(|| tab.title.clone());
            for leaf_id in terminal.tree.leaf_ids() {
                let cwd = terminal
                    .tree
                    .leaf_cwd(leaf_id)
                    .map(str::to_owned)
                    .or_else(|| terminal.cwd.clone())
                    .or_else(|| space.meta.root.clone());
                records.push(TerminalPaneRecord {
                    space_id: space.meta.id.clone(),
                    space_name: space.meta.name.clone(),
                    tab_id: tab.id,
                    pane_id: leaf_id,
                    title: title.clone(),
                    cwd,
                    active_space,
                    active_tab,
                    active_pane: terminal.active_leaf_id == leaf_id,
                    private: terminal.private,
                    blocks: terminal.blocks,
                });
            }
        }
    }
    Ok(records)
}

pub(crate) fn list_terminal_panes(
    app: &AppHandle,
    space_filter: Option<&str>,
) -> Result<Vec<TerminalPaneRecord>, String> {
    app.state::<WorkspaceService>()
        .with_session(|s| collect_terminal_panes(&s.model, space_filter))
}

pub(crate) fn find_terminal_pane(
    app: &AppHandle,
    pane_id: u32,
) -> Result<Option<TerminalPaneRecord>, String> {
    app.state::<WorkspaceService>().with_session(|s| {
        Ok(collect_terminal_panes(&s.model, None)?
            .into_iter()
            .find(|record| record.pane_id == pane_id))
    })
}

pub(crate) fn active_terminal_pane_id(app: &AppHandle) -> Result<Option<u32>, String> {
    app.state::<WorkspaceService>().with_session(|s| {
        Ok(collect_terminal_panes(&s.model, None)?
            .into_iter()
            .find(|record| record.active_space && record.active_tab && record.active_pane)
            .map(|record| record.pane_id))
    })
}

pub(crate) fn read_terminal_pane_tail(
    app: &AppHandle,
    pane_id: u32,
    lines: u32,
) -> Result<(TerminalPaneRecord, Option<u32>, Option<String>), String> {
    let ptys = app.state::<PtyState>();
    app.state::<WorkspaceService>().with_session(|s| {
        let record = collect_terminal_panes(&s.model, None)?
            .into_iter()
            .find(|record| record.pane_id == pane_id)
            .ok_or_else(|| "UnknownPane".to_owned())?;
        if record.private {
            return Err("PrivateTerminal".to_owned());
        }
        let pty_id = ptys.pane_pty("main", pane_id);
        let text = match pty_id {
            Some(id) => ptys.owned_tail_lines("main", pane_id, Some(id), lines)?,
            None => None,
        };
        Ok((record, pty_id, text))
    })
}

pub(crate) fn create_terminal_tab(
    app: &AppHandle,
    space_id: Option<&str>,
    cwd: Option<String>,
    title: Option<String>,
    activate: bool,
) -> Result<TerminalPaneRecord, String> {
    let authorized_cwd = if let Some(raw) = cwd {
        let canonical = std::fs::canonicalize(&raw)
            .map_err(|e| format!("could not resolve cwd {raw}: {e}"))?;
        if !canonical.is_dir() {
            return Err(format!(
                "cwd is not a directory: {}",
                fs::to_canon(&canonical)
            ));
        }
        let authorized = app
            .state::<workspace::WorkspaceRegistry>()
            .authorize(&canonical)
            .map_err(|e| e.to_string())?;
        Some(fs::to_canon(&authorized))
    } else {
        None
    };

    let service = app.state::<WorkspaceService>();
    service.with_session(|s| {
        let target_space = match space_id {
            Some(id) => {
                if !s.model.spaces().iter().any(|space| space.meta.id == id) {
                    return Err("UnknownSpace".to_owned());
                }
                id.to_owned()
            }
            None => s
                .model
                .active_id()
                .ok_or_else(|| "workspace has no active space".to_owned())?
                .to_owned(),
        };
        let space_root = s
            .model
            .spaces()
            .iter()
            .find(|space| space.meta.id == target_space)
            .and_then(|space| space.meta.root.clone());
        let resolved_cwd = authorized_cwd.or(space_root);
        let tab_id = s
            .model
            .apply(
                WorkspaceCommand::OpenTab {
                    space_id: target_space.clone(),
                    tab: OpenTab::Terminal {
                        cwd: resolved_cwd,
                        blocks: false,
                        private: false,
                    },
                    activate,
                },
                now(),
            )
            .map_err(|e| format!("{e:?}"))?
            .ok_or_else(|| "could not create terminal tab".to_owned())?;
        if !activate {
            s.model.warm_tab(tab_id);
        }
        if let Some(clean_title) = title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
            let _ = s.model.apply(
                WorkspaceCommand::RenameTab {
                    tab_id,
                    title: clean_title,
                },
                now(),
            );
        }
        if s.publish(&app.state::<StateStream>(), &[target_space]) {
            service.changed(s);
        }
        collect_terminal_panes(&s.model, None)?
            .into_iter()
            .find(|record| record.tab_id == tab_id)
            .ok_or_else(|| "created terminal pane not found".to_owned())
    })
}

pub(crate) fn split_terminal_pane(
    app: &AppHandle,
    pane_id: u32,
    direction: SplitDir,
) -> Result<TerminalPaneRecord, String> {
    let service = app.state::<WorkspaceService>();
    service.with_session(|s| {
        let target = collect_terminal_panes(&s.model, None)?
            .into_iter()
            .find(|record| record.pane_id == pane_id)
            .ok_or_else(|| "UnknownPane".to_owned())?;
        s.model
            .apply_pane(target.tab_id, PaneAction::Focus { leaf_id: pane_id })
            .map_err(|e| format!("{e:?}"))?;
        let new_leaf_id = s
            .model
            .apply_pane(target.tab_id, PaneAction::Split { direction })
            .map_err(|err| {
                let code = format!("{err:?}");
                if code == "InvalidValue" {
                    "SplitNotAllowed".to_owned()
                } else {
                    code
                }
            })?
            .ok_or_else(|| "SplitNotAllowed".to_owned())?;
        if s.publish(&app.state::<StateStream>(), &[target.space_id]) {
            service.changed(s);
        }
        collect_terminal_panes(&s.model, None)?
            .into_iter()
            .find(|record| record.pane_id == new_leaf_id)
            .ok_or_else(|| "split terminal pane not found".to_owned())
    })
}

pub(crate) fn close_terminal_pane(
    app: &AppHandle,
    pane_id: u32,
    force: bool,
) -> Result<TerminalPaneRecord, String> {
    let service = app.state::<WorkspaceService>();
    let ptys = app.state::<PtyState>();
    let record = service.with_session(|s| {
        let record = collect_terminal_panes(&s.model, None)?
            .into_iter()
            .find(|record| record.pane_id == pane_id)
            .ok_or_else(|| "UnknownPane".to_owned())?;
        let policy = ClosePolicy {
            confirm_running_terminal: !force,
        };
        let plan = s
            .model
            .close_plan(CloseTarget::Leaf { leaf_id: pane_id }, policy, |leaf| {
                ptys.pane_has_process("main", leaf)
            })
            .map_err(|e| format!("{e:?}"))?;
        if plan.close_window {
            return Err("LastTab".to_owned());
        }
        if plan.requires_confirmation() && !force {
            return Err("RunningProcess".to_owned());
        }
        let outcome = s
            .model
            .apply_close(plan, policy, |leaf| ptys.pane_has_process("main", leaf))
            .map_err(|e| format!("{e:?}"))?;
        if s.publish(&app.state::<StateStream>(), &outcome.affected_space_ids) {
            service.changed(s);
        }
        Ok(record)
    })?;
    ptys.close_owned_pane("main", pane_id);
    Ok(record)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserTabRecord {
    pub space_id: String,
    pub space_name: String,
    pub tab_id: TabId,
    pub title: String,
    pub url: String,
    pub active_space: bool,
    pub active_tab: bool,
}

fn collect_browser_tabs(
    model: &Workspace,
    space_filter: Option<&str>,
) -> Result<Vec<BrowserTabRecord>, String> {
    if let Some(filter) = space_filter {
        if !model.spaces().iter().any(|space| space.meta.id == filter) {
            return Err("UnknownSpace".to_owned());
        }
    }
    let active_space_id = model.active_id();
    let mut records = Vec::new();
    for space in model.spaces() {
        if space_filter.is_some_and(|filter| space.meta.id != filter) {
            continue;
        }
        let active_space = active_space_id == Some(space.meta.id.as_str());
        for tab in &space.tabs {
            let TabKind::Browser { url } = &tab.kind else {
                continue;
            };
            records.push(BrowserTabRecord {
                space_id: space.meta.id.clone(),
                space_name: space.meta.name.clone(),
                tab_id: tab.id,
                title: tab.title.clone(),
                url: url.clone(),
                active_space,
                active_tab: space.active_tab_id == Some(tab.id),
            });
        }
    }
    Ok(records)
}

pub(crate) fn list_browser_tabs(
    app: &AppHandle,
    space_filter: Option<&str>,
) -> Result<Vec<BrowserTabRecord>, String> {
    app.state::<WorkspaceService>()
        .with_session(|s| collect_browser_tabs(&s.model, space_filter))
}

pub(crate) fn active_browser_tab_id(app: &AppHandle) -> Result<Option<TabId>, String> {
    app.state::<WorkspaceService>().with_session(|s| {
        Ok(collect_browser_tabs(&s.model, None)?
            .into_iter()
            .find(|record| record.active_space && record.active_tab)
            .map(|record| record.tab_id))
    })
}

pub(crate) fn create_browser_tab(
    app: &AppHandle,
    space_id: Option<&str>,
    url: String,
    activate: bool,
) -> Result<BrowserTabRecord, String> {
    let service = app.state::<WorkspaceService>();
    service.with_session(|s| {
        let target_space = match space_id {
            Some(id) => {
                if !s.model.spaces().iter().any(|space| space.meta.id == id) {
                    return Err("UnknownSpace".to_owned());
                }
                id.to_owned()
            }
            None => s
                .model
                .active_id()
                .ok_or_else(|| "workspace has no active space".to_owned())?
                .to_owned(),
        };
        let tab_id = s
            .model
            .apply(
                WorkspaceCommand::OpenTab {
                    space_id: target_space.clone(),
                    tab: OpenTab::Browser { url },
                    activate,
                },
                now(),
            )
            .map_err(|e| format!("{e:?}"))?
            .ok_or_else(|| "could not create browser tab".to_owned())?;
        if s.publish(&app.state::<StateStream>(), &[target_space]) {
            service.changed(s);
        }
        collect_browser_tabs(&s.model, None)?
            .into_iter()
            .find(|record| record.tab_id == tab_id)
            .ok_or_else(|| "created browser tab not found".to_owned())
    })
}

pub(crate) fn close_browser_tab(app: &AppHandle, tab_id: TabId) -> Result<BrowserTabRecord, String> {
    let service = app.state::<WorkspaceService>();
    let record = service.with_session(|s| {
        let record = collect_browser_tabs(&s.model, None)?
            .into_iter()
            .find(|record| record.tab_id == tab_id)
            .ok_or_else(|| "UnknownTab".to_owned())?;
        let policy = ClosePolicy {
            confirm_running_terminal: false,
        };
        let plan = s
            .model
            .close_plan(CloseTarget::Tab { tab_id }, policy, |_| false)
            .map_err(|e| format!("{e:?}"))?;
        if plan.close_window {
            return Err("LastTab".to_owned());
        }
        let outcome = s
            .model
            .apply_close(plan, policy, |_| false)
            .map_err(|e| format!("{e:?}"))?;
        if s.publish(&app.state::<StateStream>(), &outcome.affected_space_ids) {
            service.changed(s);
        }
        Ok(record)
    })?;
    app.state::<crate::modules::browser::BrowserState>()
        .close_tab(app, tab_id);
    Ok(record)
}

fn close_policy(app: &AppHandle) -> ClosePolicy {
    app.state::<SettingsStore>()
        .read_settings(|settings| ClosePolicy {
            confirm_running_terminal: settings.confirm_close_running_terminal,
        })
}

fn main_app(webview: &Webview) -> Result<AppHandle, String> {
    if webview.label() != "main" {
        return Err("workspace actions belong to the main window".into());
    }
    Ok(webview.app_handle().clone())
}

fn open_files(model: &mut Workspace, files: &[String]) -> Result<(), String> {
    let space_id = model
        .active_id()
        .ok_or("workspace has no active space")?
        .to_string();
    for path in files {
        model
            .apply(
                WorkspaceCommand::OpenTab {
                    space_id: space_id.clone(),
                    activate: true,
                    tab: OpenTab::launch_file(path.clone()),
                },
                now(),
            )
            .map_err(|e| format!("{e:?}"))?;
    }
    Ok(())
}

fn boot(app: &AppHandle) -> Result<(), String> {
    let service = app.state::<WorkspaceService>();
    let mut slot = service.0.session.lock().unwrap();
    if slot.is_some() {
        return Ok(());
    }
    let path = tauri_plugin_store::resolve_store_path(app, WORKSPACE_STORE_NAME)
        .map_err(|e| e.to_string())?;
    let mut model = match std::fs::read(&path) {
        Ok(bytes) => persistence::load_workspace(&bytes).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == ErrorKind::NotFound => Workspace::default(),
        Err(e) => return Err(e.to_string()),
    };
    let default_env = app.state::<SettingsStore>().read_settings(|settings| {
        settings
            .default_workspace_env
            .strip_prefix("wsl:")
            .filter(|distro| !distro.is_empty())
            .map(|distro| WorkspaceEnv::Wsl {
                distro: distro.to_owned(),
            })
            .unwrap_or_default()
    });
    let env = model
        .spaces()
        .iter()
        .find(|s| Some(s.meta.id.as_str()) == model.active_id())
        .map_or(&default_env, |s| &s.meta.env);
    let home = dirs::home_dir().as_deref().map(fs::to_canon);
    let restored_home = match env {
        WorkspaceEnv::Local => home.clone(),
        WorkspaceEnv::Wsl { distro } => workspace::wsl_home(distro.clone()).ok(),
        WorkspaceEnv::Ssh { .. } => None,
    };
    let registry = app.state::<workspace::WorkspaceRegistry>();
    if let Some(restored_home) = &restored_home {
        let _ = registry.authorize(workspace::resolve_path(restored_home, env));
    }
    let launch_dir = Some(fs::to_canon(workspace::resolve_launch_dir()));
    {
        let inbox = app.state::<Mutex<LaunchInbox>>();
        let mut inbox = inbox.lock().unwrap();
        persistence::boot_workspace(
            &mut model,
            BootOptions {
                explicit_launch_dir: inbox.pending.dir.clone(),
                launch_dir,
                home,
                restored_home,
                default_env,
                now: now(),
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        open_files(&mut model, &inbox.pending.files)?;
        inbox.owner = LaunchOwner::Native;
        inbox.pending = Default::default();
    }
    for (env, cwd) in persistence::restored_cwds(&model) {
        let _ = registry.authorize(workspace::resolve_path(&cwd, &env));
    }
    let ids = model
        .spaces()
        .iter()
        .map(|s| s.meta.id.clone())
        .collect::<Vec<_>>();
    let session = slot.insert(Session {
        model,
        path,
        generation: 0,
        saved: 0,
        pending_plan: None,
        deadline: Instant::now(),
        scheduled: false,
        published_diffs: HashSet::new(),
    });
    session.publish(&app.state::<StateStream>(), &ids);
    service.changed(session);
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn open_pending(app: &AppHandle) -> Result<(), String> {
    let service = app.state::<WorkspaceService>();
    service.with_session(|s| {
        let state = app.state::<Mutex<LaunchInbox>>();
        let mut inbox = state.lock().unwrap();
        if inbox.pending.files.is_empty() {
            return Ok(());
        }
        open_files(&mut s.model, &inbox.pending.files)?;
        inbox.pending = Default::default();
        let id = s
            .model
            .active_id()
            .expect("boot selected a space")
            .to_string();
        s.publish(&app.state::<StateStream>(), &[id]);
        service.changed(s);
        Ok(())
    })
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn workspace_boot(webview: Webview) -> Result<(), String> {
    let app = main_app(&webview)?;
    fs::blocking(move || boot(&app)).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn workspace_command(
    webview: Webview,
    command: WorkspaceCommand,
) -> Result<Option<TabId>, String> {
    let app = main_app(&webview)?;
    fs::blocking(move || {
        let service = app.state::<WorkspaceService>();
        service.with_session(|s| {
            let mut affected = s.model.affected_spaces(&command);
            let create = matches!(command, WorkspaceCommand::CreateSpace { .. });
            let result = s
                .model
                .apply(command, now())
                .map_err(|e| format!("{e:?}"))?;
            if create {
                affected.extend(s.model.active_id().map(str::to_owned));
            }
            if s.publish(&app.state::<StateStream>(), &affected) {
                service.changed(s);
            }
            Ok(result)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn workspace_switch_environment(
    webview: Webview,
    space_id: String,
    env: WorkspaceEnv,
) -> Result<Vec<u32>, String> {
    let app = main_app(&webview)?;
    fs::blocking(move || {
        let service = app.state::<WorkspaceService>();
        let changing = service.with_session(|s| {
            s.model
                .environment_change_needed(&space_id, &env)
                .map_err(|e| format!("{e:?}"))
        })?;
        if !changing {
            return Ok(Vec::new());
        }
        let home = match &env {
            WorkspaceEnv::Local => dirs::home_dir()
                .as_deref()
                .map(fs::to_canon)
                .ok_or("could not resolve home directory")?,
            WorkspaceEnv::Wsl { distro } => workspace::wsl_home(distro.clone())?,
            WorkspaceEnv::Ssh { .. } => "~".into(),
        };
        service.with_session(|s| {
            let disposed = s
                .model
                .switch_environment(&space_id, env.clone(), home.clone(), now())
                .map_err(|e| format!("{e:?}"))?;
            if !env.is_ssh() {
                let _ = app
                    .state::<workspace::WorkspaceRegistry>()
                    .authorize(workspace::resolve_path(&home, &env));
            }
            let live_tabs: std::collections::HashSet<TabId> = s
                .model
                .spaces()
                .iter()
                .flat_map(|space| space.tabs.iter().map(|tab| tab.id))
                .collect();
            app.state::<crate::modules::browser::BrowserState>()
                .retain_tabs(&app, &live_tabs);
            let ids = s
                .model
                .spaces()
                .iter()
                .map(|space| space.meta.id.clone())
                .collect::<Vec<_>>();
            if s.publish(&app.state::<StateStream>(), &ids) {
                service.changed(s);
            }
            Ok(disposed)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn workspace_pane(
    webview: Webview,
    tab_id: TabId,
    action: PaneAction,
) -> Result<Option<u32>, String> {
    let app = main_app(&webview)?;
    fs::blocking(move || {
        let service = app.state::<WorkspaceService>();
        service.with_session(|s| {
            if let PaneAction::SetCwd { leaf_id, cwd } = &action {
                if s.model.pane_cwd_matches(tab_id, *leaf_id, cwd) {
                    return Ok(None);
                }
            }
            let space = s
                .model
                .space_for_tab(tab_id)
                .ok_or("UnknownTab")?
                .meta
                .id
                .clone();
            let result = s
                .model
                .apply_pane(tab_id, action)
                .map_err(|e| format!("{e:?}"))?;
            if s.publish(&app.state::<StateStream>(), &[space]) {
                service.changed(s);
            }
            Ok(result)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn workspace_close_plan(
    webview: Webview,
    target: CloseTarget,
) -> Result<ClosePlan, String> {
    let app = main_app(&webview)?;
    fs::blocking(move || {
        let policy = close_policy(&app);
        let ptys = app.state::<PtyState>();
        app.state::<WorkspaceService>().with_session(|s| {
            let plan = s
                .model
                .close_plan(target, policy, |leaf| ptys.pane_has_process("main", leaf))
                .map_err(|e| format!("{e:?}"))?;
            s.pending_plan = Some(plan.clone());
            Ok(plan)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn workspace_close(
    webview: Webview,
    confirmed: ClosePlan,
) -> Result<CloseOutcome, String> {
    let app = main_app(&webview)?;
    fs::blocking(move || {
        let policy = close_policy(&app);
        let ptys = app.state::<PtyState>();
        let service = app.state::<WorkspaceService>();
        service.with_session(|s| {
            if s.pending_plan.as_ref() != Some(&confirmed) {
                return Err("StaleClosePlan".into());
            }
            s.pending_plan = None;
            let result = s
                .model
                .apply_close(confirmed, policy, |leaf| {
                    ptys.pane_has_process("main", leaf)
                })
                .map_err(|e| format!("{e:?}"))?;
            if result.close_window {
                app.state::<crate::modules::browser::BrowserState>()
                    .close_all(&app);
            } else {
                let live_tabs: std::collections::HashSet<TabId> = s
                    .model
                    .spaces()
                    .iter()
                    .flat_map(|space| space.tabs.iter().map(|tab| tab.id))
                    .collect();
                app.state::<crate::modules::browser::BrowserState>()
                    .retain_tabs(&app, &live_tabs);
                s.publish(&app.state::<StateStream>(), &result.affected_space_ids);
                service.changed(s);
            }
            Ok(result)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn workspace_flush(webview: Webview) -> Result<(), String> {
    let app = main_app(&webview)?;
    fs::blocking(move || app.state::<WorkspaceService>().flush()).await
}

#[cfg(test)]
#[path = "tests/service.rs"]
mod tests;

pub(crate) mod assistant;
