pub mod close;
pub mod group;
pub mod pane;
pub mod persistence;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use specta::Type;

pub use group::{MAX_TAB_GROUP_SIZE, TAB_GROUP_COLORS, TabGroup, TabGroupId, row_counts};
pub use pane::{PaneNode, TerminalTab};

pub type SpaceId = String;
pub type TabId = u32;
pub type LeafId = u32;
pub const DEFAULT_SPACE_ID: &str = "default";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WorkspaceEnv {
    #[default]
    Local,
    Wsl {
        distro: String,
    },
    Ssh {
        host: String,
        user: String,
        port: u16,
    },
}

impl WorkspaceEnv {
    pub fn is_ssh(&self) -> bool {
        matches!(self, Self::Ssh { .. })
    }

    pub fn ssh_label(&self) -> Option<String> {
        let Self::Ssh { host, user, port } = self else {
            return None;
        };
        let mut label = String::new();
        if !user.is_empty() {
            label.push_str(user);
            label.push('@');
        }
        label.push_str(host);
        if *port != 0 && *port != 22 {
            label.push(':');
            label.push_str(&port.to_string());
        }
        Some(label)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SpaceMeta {
    pub id: SpaceId,
    pub name: String,
    pub root: Option<String>,
    #[serde(default)]
    pub env: WorkspaceEnv,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub cold: bool,
    #[serde(flatten)]
    pub kind: TabKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum TabKind {
    Terminal(TerminalTab),
    Editor {
        path: String,
        dirty: bool,
        preview: bool,
        override_language: Option<String>,
    },
    Browser {
        url: String,
    },
    Markdown {
        path: String,
        override_language: Option<String>,
    },
    AiDiff {
        path: String,
        #[serde(skip_serializing, default)]
        original_content: String,
        #[serde(skip_serializing, default)]
        proposed_content: String,
        approval_id: String,
        status: AiDiffStatus,
        is_new_file: bool,
    },
    GitDiff {
        path: String,
        repo_root: String,
        mode: GitDiffMode,
        original_path: Option<String>,
        preview: bool,
    },
    GitHistory {
        repo_root: String,
    },
    GitCommitFile {
        repo_root: String,
        sha: String,
        short_sha: String,
        subject: String,
        path: String,
        original_path: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AiDiffStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum GitDiffMode {
    #[serde(rename = "-")]
    Worktree,
    #[serde(rename = "+")]
    Staged,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum OpenTab {
    Terminal {
        cwd: Option<String>,
        blocks: bool,
        private: bool,
    },
    AgentGroup {
        cwd: Option<String>,
        title: String,
        instances: u8,
    },
    Editor {
        path: String,
        pin: bool,
    },
    Markdown {
        path: String,
    },
    Browser {
        url: String,
    },
    AiDiff {
        path: String,
        original_content: String,
        proposed_content: String,
        approval_id: String,
        is_new_file: bool,
    },
    GitDiff {
        path: String,
        repo_root: String,
        mode: GitDiffMode,
        original_path: Option<String>,
        title: Option<String>,
        pin: bool,
    },
    GitHistory {
        repo_root: String,
        branch: Option<String>,
    },
    GitCommitFile {
        repo_root: String,
        sha: String,
        short_sha: String,
        subject: String,
        path: String,
        original_path: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TabEdge {
    Before,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    Previous,
    Next,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WorkspaceCommand {
    CreateSpace {
        name: String,
        root: Option<String>,
        env: WorkspaceEnv,
        #[serde(default)]
        project_id: Option<String>,
    },
    RenameSpace {
        space_id: SpaceId,
        name: String,
    },
    SetSpaceColor {
        space_id: SpaceId,
        color: Option<u8>,
    },
    ReorderSpaces {
        ordered_ids: Vec<SpaceId>,
    },
    SwitchSpace {
        space_id: SpaceId,
    },
    CycleSpace {
        step: Step,
    },
    OpenTab {
        space_id: SpaceId,
        tab: OpenTab,
        activate: bool,
    },
    FocusTab {
        tab_id: TabId,
    },
    FocusTabByIndex {
        space_id: SpaceId,
        index: u32,
    },
    ReorderTabByGap {
        tab_id: TabId,
        gap: i32,
    },
    MoveTab {
        tab_id: TabId,
        target_space_id: SpaceId,
    },
    PlaceTab {
        tab_id: TabId,
        target_tab_id: TabId,
        edge: TabEdge,
    },
    RenameTab {
        tab_id: TabId,
        title: String,
    },
    GroupTabs {
        tab_id: TabId,
        target_tab_id: TabId,
    },
    AddTabToGroup {
        tab_id: TabId,
        group_id: TabGroupId,
    },
    UngroupTab {
        tab_id: TabId,
    },
    UngroupAll {
        group_id: TabGroupId,
    },
    RenameTabGroup {
        group_id: TabGroupId,
        name: String,
    },
    SetTabGroupColor {
        group_id: TabGroupId,
        color: Option<u8>,
    },
    ToggleTabGroupCollapsed {
        group_id: TabGroupId,
    },
    ResizeTabGroup {
        group_id: TabGroupId,
        row_ratios: Vec<f64>,
        col_ratios: Vec<Vec<f64>>,
    },
    ResetTabGroupLayout {
        group_id: TabGroupId,
    },
    PinTab {
        tab_id: TabId,
    },
    SetEditorDirty {
        tab_id: TabId,
        dirty: bool,
    },
    SetOverrideLanguage {
        tab_id: TabId,
        language: Option<String>,
    },
    SetMarkdownView {
        tab_id: TabId,
        rendered: bool,
    },
    SetBrowserState {
        tab_id: TabId,
        url: String,
        #[serde(default)]
        title: Option<String>,
    },
    SetAiDiffStatus {
        approval_id: String,
        status: AiDiffStatus,
    },
    RetargetPath {
        #[serde(default)]
        env: WorkspaceEnv,
        from: String,
        to: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceError {
    UnknownSpace,
    UnknownTab,
    WrongTabKind,
    InvalidValue,
    IdExhausted,
    LastTab,
    LastSpace,
    StaleClosePlan,
    DirtyEditors,
    GroupFull,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Workspace {
    pub(crate) spaces: Vec<Space>,
    pub(crate) active_id: Option<SpaceId>,
    pub(crate) space_mru: Vec<SpaceId>,
    // A drop onto a space keeps the tab's position in the combined strip.
    tab_order: Vec<TabId>,
    next_id: u32,
    next_space_id: u32,
    pub(crate) next_group_id: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Space {
    pub meta: SpaceMeta,
    pub tabs: Vec<Tab>,
    pub active_tab_id: Option<TabId>,
    pub tab_mru: Vec<TabId>,
    pub(crate) persisted_active_tab_id: Option<TabId>,
    pub groups: Vec<TabGroup>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceView {
    /// Warm editors remain mounted across space switches so their buffers and undo history survive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_editors: Vec<OpenEditorView>,
    pub spaces: Vec<SpaceMeta>,
    pub active_id: Option<SpaceId>,
    pub space_mru: Vec<SpaceId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OpenEditorView {
    pub space_id: SpaceId,
    pub tab: Tab,
}

#[derive(Clone, Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SpaceView<'a> {
    pub tabs: &'a [Tab],
    pub active_tab_id: Option<TabId>,
    pub tab_mru: Vec<TabId>,
    #[specta(optional)]
    #[serde(default, skip_serializing_if = "<[TabGroup]>::is_empty")]
    pub groups: &'a [TabGroup],
}

impl Space {
    pub fn tab_at_index(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    pub fn tab_switcher_order(&self) -> Vec<TabId> {
        let mut ids = self.tab_mru.clone();
        for tab in &self.tabs {
            if !ids.contains(&tab.id) {
                ids.push(tab.id);
            }
        }
        ids
    }

    pub(crate) fn neighbor_tab(&self, index: usize) -> Option<TabId> {
        index
            .checked_sub(1)
            .and_then(|prev| self.tabs.get(prev))
            .or_else(|| self.tabs.get(index + 1))
            .map(|tab| tab.id)
    }

    pub(crate) fn remember_tab(&mut self, id: TabId) {
        self.active_tab_id = Some(id);
        touch(&mut self.tab_mru, id);
    }

    pub fn group_for_tab(&self, tab_id: TabId) -> Option<&TabGroup> {
        self.groups
            .iter()
            .find(|group| group.tab_ids.contains(&tab_id))
    }

    pub(crate) fn wake_group_members(&mut self, group_id: &str) {
        let Some(member_ids) = self
            .groups
            .iter()
            .find(|group| group.id == group_id && !group.collapsed)
            .map(|group| group.tab_ids.clone())
        else {
            return;
        };
        for tab in &mut self.tabs {
            if member_ids.contains(&tab.id) {
                tab.cold = false;
            }
        }
    }

    pub(crate) fn prune_groups(&mut self) {
        let live: HashSet<TabId> = self.tabs.iter().map(|tab| tab.id).collect();
        let mut idx = 0;
        while idx < self.groups.len() {
            let prev_len = self.groups[idx].tab_ids.len();
            let mut seen = HashSet::new();
            self.groups[idx]
                .tab_ids
                .retain(|id| live.contains(id) && seen.insert(*id));
            if self.groups[idx].tab_ids.len() < 2 {
                self.groups.remove(idx);
                continue;
            }
            if self.groups[idx].tab_ids.len() != prev_len {
                self.groups[idx].reset_ratios();
            } else {
                self.groups[idx].normalize_ratios();
            }
            idx += 1;
        }
    }

    pub(crate) fn select_tab(&mut self, id: TabId) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.cold = false;
            self.remember_tab(id);
        }
        if let Some(group_id) = self.group_for_tab(id).map(|group| group.id.clone()) {
            self.wake_group_members(&group_id);
        }
    }
}

fn touch<T: PartialEq>(ids: &mut Vec<T>, id: T) {
    if ids.first() != Some(&id) {
        ids.retain(|entry| *entry != id);
        ids.insert(0, id);
    }
}

impl Workspace {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spaces(&self) -> &[Space] {
        &self.spaces
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active_id.as_deref()
    }

    pub fn space_for_tab(&self, id: TabId) -> Option<&Space> {
        self.tab_location(id)
            .ok()
            .map(|(space, _)| &self.spaces[space])
    }

    /// Marks an existing tab as warm so background PTYs can mount before first focus.
    pub fn warm_tab(&mut self, id: TabId) -> bool {
        let Ok((space, index)) = self.tab_location(id) else {
            return false;
        };
        let tab = &mut self.spaces[space].tabs[index];
        if !tab.cold {
            return false;
        }
        tab.cold = false;
        true
    }

    pub fn view(&self) -> WorkspaceView {
        WorkspaceView {
            open_editors: self
                .spaces
                .iter()
                .flat_map(|space| {
                    space
                        .tabs
                        .iter()
                        .filter(|tab| !tab.cold && matches!(tab.kind, TabKind::Editor { .. }))
                        .map(|tab| OpenEditorView {
                            space_id: space.meta.id.clone(),
                            tab: tab.clone(),
                        })
                })
                .collect(),
            spaces: self.spaces.iter().map(|space| space.meta.clone()).collect(),
            active_id: self.active_id.clone(),
            space_mru: self.space_mru.clone(),
        }
    }

    pub fn space_view(&self, id: &str) -> Option<SpaceView<'_>> {
        let space = self.spaces.iter().find(|space| space.meta.id == id)?;
        Some(SpaceView {
            tabs: &space.tabs,
            active_tab_id: space.active_tab_id,
            tab_mru: space.tab_switcher_order(),
            groups: &space.groups,
        })
    }

    pub(crate) fn space_index(&self, id: &str) -> Result<usize, WorkspaceError> {
        self.spaces
            .iter()
            .position(|space| space.meta.id == id)
            .ok_or(WorkspaceError::UnknownSpace)
    }

    pub(crate) fn tab_location(&self, id: TabId) -> Result<(usize, usize), WorkspaceError> {
        self.spaces
            .iter()
            .enumerate()
            .find_map(|(space_index, space)| {
                space
                    .tabs
                    .iter()
                    .position(|tab| tab.id == id)
                    .map(|tab_index| (space_index, tab_index))
            })
            .ok_or(WorkspaceError::UnknownTab)
    }

    pub(crate) fn select_space(&mut self, id: &str) -> Result<(), WorkspaceError> {
        let index = self.space_index(id)?;
        let space = &mut self.spaces[index];
        if let Some(tab_id) = space.active_tab_id {
            space.select_tab(tab_id);
        }
        self.active_id = Some(id.to_owned());
        touch(&mut self.space_mru, id.to_owned());
        Ok(())
    }

    fn switch_space(&mut self, id: &str) -> Result<(), WorkspaceError> {
        let index = self.space_index(id)?;
        if self.active_id() != Some(id) {
            let space = &mut self.spaces[index];
            if let Some(last) = space.tabs.last() {
                space.remember_tab(last.id);
            }
        }
        self.select_space(id)
    }

    pub fn environment_change_needed(
        &self,
        space_id: &str,
        env: &WorkspaceEnv,
    ) -> Result<bool, WorkspaceError> {
        let space = &self.spaces[self.space_index(space_id)?];
        if self.active_id() != Some(space_id) {
            return Err(WorkspaceError::InvalidValue);
        }
        validate_env(env)?;
        if &space.meta.env == env {
            return Ok(false);
        }
        if self
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .any(|tab| matches!(tab.kind, TabKind::Editor { dirty: true, .. }))
        {
            return Err(WorkspaceError::DirtyEditors);
        }
        Ok(true)
    }

    pub fn switch_environment(
        &mut self,
        space_id: &str,
        env: WorkspaceEnv,
        resolved_home: String,
        now: f64,
    ) -> Result<Vec<LeafId>, WorkspaceError> {
        if !self.environment_change_needed(space_id, &env)? {
            return Ok(Vec::new());
        }
        validate_name(&resolved_home)?;
        validate_time(now)?;
        let active = self.space_index(space_id)?;
        let terminal = self.fresh_terminal(Some(resolved_home), false, false, false)?;
        let id = terminal.id;
        let mut disposed = Vec::new();
        for tab in self.spaces.iter_mut().flat_map(|space| &mut space.tabs) {
            if !tab.cold {
                if let TabKind::Terminal(terminal) = &tab.kind {
                    disposed.extend(terminal.tree.leaf_ids());
                }
                tab.cold = true;
            }
        }
        let space = &mut self.spaces[active];
        space.meta.env = env;
        space.meta.updated_at = now;
        space.tabs = vec![terminal];
        space.groups.clear();
        space.active_tab_id = Some(id);
        space.tab_mru = vec![id];
        space.persisted_active_tab_id = Some(id);
        self.prune_tab_order();
        Ok(disposed)
    }

    fn alloc_id(&mut self) -> Result<u32, WorkspaceError> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(WorkspaceError::IdExhausted)?;
        Ok(self.next_id)
    }

    pub(crate) fn alloc_tab_id(&mut self) -> Result<TabId, WorkspaceError> {
        let id = self.alloc_id()?;
        self.tab_order.push(id);
        Ok(id)
    }

    pub(crate) fn alloc_leaf_id(&mut self) -> Result<LeafId, WorkspaceError> {
        self.alloc_id()
    }

    pub(crate) fn prune_tab_order(&mut self) {
        let live: HashSet<_> = self
            .spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .map(|tab| tab.id)
            .collect();
        self.tab_order.retain(|id| live.contains(id));
    }

    pub(crate) fn replace_tab_order(&mut self, old_id: TabId, new_id: TabId) {
        self.tab_order.retain(|id| *id != new_id);
        if let Some(slot) = self.tab_order.iter_mut().find(|id| **id == old_id) {
            *slot = new_id;
        }
    }

    fn place_tab_order(&mut self, id: TabId, anchor: TabId, edge: TabEdge) {
        self.tab_order.retain(|entry| *entry != id);
        if let Some(slot) = self.tab_order.iter().position(|entry| *entry == anchor) {
            self.tab_order
                .insert(slot + usize::from(edge == TabEdge::After), id);
        }
    }

    fn move_tab_index(&self, tab_id: TabId, target: usize) -> usize {
        let mut members = self.spaces[target].tabs.iter();
        let mut next = members.next();
        let mut index = 0;
        for id in &self.tab_order {
            if *id == tab_id {
                break;
            }
            if next.is_some_and(|tab| tab.id == *id) {
                index += 1;
                next = members.next();
            }
        }
        index
    }

    pub(crate) fn fresh_terminal(
        &mut self,
        cwd: Option<String>,
        blocks: bool,
        private: bool,
        cold: bool,
    ) -> Result<Tab, WorkspaceError> {
        if cwd.as_deref().is_some_and(|path| path.contains('\0')) {
            return Err(WorkspaceError::InvalidValue);
        }
        let id = self.alloc_tab_id()?;
        let leaf_id = self.alloc_leaf_id()?;
        let title = match (blocks, private, cold) {
            (true, _, _) => "blocks",
            (_, true, _) => "private",
            (_, _, true) => cwd
                .as_deref()
                .filter(|cwd| !cwd.is_empty())
                .map_or("shell", basename),
            _ => "shell",
        }
        .to_owned();
        Ok(Tab {
            id,
            title,
            cold,
            kind: TabKind::Terminal(TerminalTab {
                tree: PaneNode::leaf(leaf_id, cwd.clone()),
                active_leaf_id: leaf_id,
                cwd,
                blocks,
                private,
                custom_title: None,
            }),
        })
    }

    fn create_space(
        &mut self,
        name: String,
        root: Option<String>,
        env: WorkspaceEnv,
        project_id: Option<String>,
        now: f64,
    ) -> Result<TabId, WorkspaceError> {
        validate_name(&name)?;
        validate_env(&env)?;
        if let Some(root) = &root {
            validate_name(root)?;
        }
        if let Some(project_id) = &project_id {
            validate_project_id(project_id)?;
        }
        let id = loop {
            self.next_space_id = self
                .next_space_id
                .checked_add(1)
                .ok_or(WorkspaceError::IdExhausted)?;
            let id = format!("sp-{}", self.next_space_id);
            if self.space_index(&id).is_err() {
                break id;
            }
        };
        let terminal = self.fresh_terminal(root.clone(), false, false, false)?;
        let tab_id = terminal.id;
        self.spaces.push(Space {
            meta: SpaceMeta {
                id: id.clone(),
                name,
                root,
                env,
                color: None,
                project_id,
                created_at: now,
                updated_at: now,
            },
            tabs: vec![terminal],
            active_tab_id: Some(tab_id),
            tab_mru: vec![tab_id],
            persisted_active_tab_id: Some(tab_id),
            groups: Vec::new(),
        });
        self.select_space(&id)?;
        Ok(tab_id)
    }

    fn focus_tab(&mut self, space_index: usize, tab_id: TabId) -> Result<(), WorkspaceError> {
        let space = &mut self.spaces[space_index];
        space.select_tab(tab_id);
        let space_id = space.meta.id.clone();
        self.select_space(&space_id)
    }

    fn reorder_spaces(&mut self, ordered_ids: &[SpaceId]) -> Result<(), WorkspaceError> {
        let mut seen = HashSet::new();
        for id in ordered_ids {
            self.space_index(id)?;
            if !seen.insert(id) {
                return Err(WorkspaceError::InvalidValue);
            }
        }
        self.spaces.sort_by_key(|space| {
            ordered_ids
                .iter()
                .position(|id| *id == space.meta.id)
                .unwrap_or(usize::MAX)
        });
        Ok(())
    }

    fn move_tab(
        &mut self,
        from_space: usize,
        from: usize,
        to_space: usize,
        mut insert_at: usize,
    ) -> Result<(), WorkspaceError> {
        if from_space == to_space {
            let tabs = &mut self.spaces[from_space].tabs;
            if insert_at > from {
                insert_at -= 1;
            }
            if insert_at != from {
                let moved = tabs.remove(from);
                tabs.insert(insert_at, moved);
            }
            return Ok(());
        }

        let source = &self.spaces[from_space];
        let tab = &source.tabs[from];
        if source.meta.env != self.spaces[to_space].meta.env
            && !tab.cold
            && matches!(
                tab.kind,
                TabKind::Terminal(_) | TabKind::Editor { dirty: true, .. }
            )
        {
            return Err(WorkspaceError::InvalidValue);
        }

        let source = &mut self.spaces[from_space];
        let fallback = source.neighbor_tab(from);
        let moved = source.tabs.remove(from);
        source.prune_groups();
        let id = moved.id;
        let was_selected = source.active_tab_id == Some(id);
        let source_visible = self.active_id.as_deref() == Some(&source.meta.id);
        source.tab_mru.retain(|entry| *entry != id);
        if was_selected {
            source.active_tab_id = fallback;
            if let Some(fallback) = fallback {
                if source_visible {
                    source.select_tab(fallback);
                } else {
                    source.remember_tab(fallback);
                }
            }
        }
        let target = &mut self.spaces[to_space];
        target.tabs.insert(insert_at, moved);
        let follow = source_visible && was_selected && fallback.is_none();
        if follow {
            self.focus_tab(to_space, id)?;
        } else if target.active_tab_id.is_none() {
            if self.active_id.as_deref() == Some(&target.meta.id) {
                target.select_tab(id);
            } else {
                target.remember_tab(id);
            }
        }
        Ok(())
    }

    fn open_tab(
        &mut self,
        mut space_index: usize,
        input: OpenTab,
        activate: bool,
    ) -> Result<TabId, WorkspaceError> {
        let mut existing = None;
        let mut replace = None;
        let tabs = &self.spaces[space_index].tabs;
        let tab = match input {
            OpenTab::Terminal {
                cwd,
                blocks,
                private,
            } => {
                if blocks && private {
                    return Err(WorkspaceError::InvalidValue);
                }
                self.fresh_terminal(cwd, blocks, private, !activate)?
            }
            OpenTab::AgentGroup {
                cwd,
                title,
                instances,
            } => {
                validate_name(&title)?;
                if cwd.as_deref().is_some_and(|path| path.contains('\0')) {
                    return Err(WorkspaceError::InvalidValue);
                }
                if !(1..=pane::MAX_PANES_PER_TAB as u8).contains(&instances) {
                    return Err(WorkspaceError::InvalidValue);
                }
                let id = self.alloc_tab_id()?;
                let tree =
                    pane::create_agent_pane_plan(instances, || self.alloc_leaf_id(), cwd.clone())?;
                let active_leaf_id = tree.leaf_ids()[0];
                Tab {
                    id,
                    title: title.clone(),
                    cold: !activate,
                    kind: TabKind::Terminal(TerminalTab {
                        tree,
                        active_leaf_id,
                        cwd,
                        blocks: false,
                        private: false,
                        custom_title: Some(title),
                    }),
                }
            }
            OpenTab::Editor { path, pin } => {
                validate_name(&path)?;
                let matches = tabs.iter().enumerate().filter(|(_, tab)| {
                    matches!(&tab.kind, TabKind::Editor { path: candidate, .. } if *candidate == path)
                });
                let existing = if pin {
                    matches.map(|(index, _)| index).next()
                } else {
                    preferred_match(matches)
                };
                if let Some(index) = existing {
                    let tab = &mut self.spaces[space_index].tabs[index];
                    if pin {
                        tab.pin();
                    }
                    let id = tab.id;
                    if activate {
                        self.focus_tab(space_index, id)?;
                    }
                    return Ok(id);
                }
                if !pin {
                    replace = tabs
                        .iter()
                        .position(|tab| matches!(tab.kind, TabKind::Editor { preview: true, .. }));
                }
                self.make_tab(
                    basename(&path).to_owned(),
                    TabKind::Editor {
                        path,
                        dirty: false,
                        preview: !pin,
                        override_language: None,
                    },
                )?
            }
            OpenTab::Markdown { path } => {
                validate_name(&path)?;
                let key = normalize_path(&path);
                if let Some(tab) = tabs.iter().find(|tab| {
                    matches!(&tab.kind, TabKind::Markdown { path: candidate, .. } if normalize_path(candidate) == key)
                }) {
                    let id = tab.id;
                    if activate {
                        self.focus_tab(space_index, id)?;
                    }
                    return Ok(id);
                }
                self.make_tab(
                    basename(&path).to_owned(),
                    TabKind::Markdown {
                        path,
                        override_language: None,
                    },
                )?
            }
            OpenTab::Browser { url } => {
                self.make_tab(title_from_url(&url), TabKind::Browser { url })?
            }
            OpenTab::AiDiff {
                path,
                original_content,
                proposed_content,
                approval_id,
                is_new_file,
            } => {
                validate_name(&path)?;
                validate_name(&approval_id)?;
                if let Some((space, index)) = self.find_tab(|kind| {
                    matches!(kind, TabKind::AiDiff { approval_id: candidate, .. } if *candidate == approval_id)
                }) {
                    let id = self.spaces[space].tabs[index].id;
                    if activate {
                        self.focus_tab(space, id)?;
                    }
                    return Ok(id);
                }
                self.make_tab(
                    format!("{} (AI diff)", basename(&path)),
                    TabKind::AiDiff {
                        path,
                        original_content,
                        proposed_content,
                        approval_id,
                        status: AiDiffStatus::Pending,
                        is_new_file,
                    },
                )?
            }
            OpenTab::GitDiff {
                path,
                repo_root,
                mode,
                original_path,
                title,
                pin,
            } => {
                validate_name(&path)?;
                validate_name(&repo_root)?;
                let title = title.unwrap_or_else(|| {
                    let sign = match mode {
                        GitDiffMode::Worktree => '-',
                        GitDiffMode::Staged => '+',
                    };
                    format!("{} ({sign})", basename(&path))
                });
                existing = preferred_match(tabs.iter().enumerate().filter(|(_, tab)| {
                    matches!(&tab.kind, TabKind::GitDiff { path: candidate, repo_root: repo, mode: kind, .. }
                        if *candidate == path && *repo == repo_root && *kind == mode)
                }));
                let preview = !pin && existing.is_none_or(|index| tabs[index].is_preview());
                if !pin && existing.is_none() {
                    replace = tabs
                        .iter()
                        .position(|tab| matches!(tab.kind, TabKind::GitDiff { preview: true, .. }));
                }
                self.make_or_update_tab(
                    space_index,
                    existing,
                    title,
                    TabKind::GitDiff {
                        path,
                        repo_root,
                        mode,
                        original_path,
                        preview,
                    },
                )?
            }
            OpenTab::GitHistory { repo_root, branch } => {
                validate_name(&repo_root)?;
                let title = branch.filter(|branch| !branch.is_empty()).map_or_else(
                    || "Git History".to_owned(),
                    |branch| format!("History · {branch}"),
                );
                existing = tabs.iter().position(|tab| {
                    matches!(&tab.kind, TabKind::GitHistory { repo_root: candidate } if *candidate == repo_root)
                });
                self.make_or_update_tab(
                    space_index,
                    existing,
                    title,
                    TabKind::GitHistory { repo_root },
                )?
            }
            OpenTab::GitCommitFile {
                repo_root,
                sha,
                short_sha,
                subject,
                path,
                original_path,
            } => {
                validate_name(&repo_root)?;
                validate_name(&path)?;
                validate_name(&sha)?;
                if let Some((space, index)) = self.find_tab(|kind| {
                    matches!(kind, TabKind::GitCommitFile { repo_root: repo, sha: commit, path: candidate, .. }
                        if *repo == repo_root && *commit == sha && *candidate == path)
                }) {
                    space_index = space;
                    existing = Some(index);
                }
                self.make_or_update_tab(
                    space_index,
                    existing,
                    format!("{} @ {short_sha}", basename(&path)),
                    TabKind::GitCommitFile {
                        repo_root,
                        sha,
                        short_sha,
                        subject,
                        path,
                        original_path,
                    },
                )?
            }
        };

        let id = tab.id;
        if let Some(index) = replace {
            self.replace_tab_order(self.spaces[space_index].tabs[index].id, id);
        }
        let space = &mut self.spaces[space_index];
        if let Some(index) = existing {
            space.tabs[index] = tab;
        } else if let Some(index) = replace {
            let old_id = std::mem::replace(&mut space.tabs[index], tab).id;
            space.tab_mru.retain(|entry| *entry != old_id);
            if space.active_tab_id == Some(old_id) {
                space.remember_tab(id);
            }
        } else {
            space.tabs.push(tab);
            if space.active_tab_id.is_none() {
                space.remember_tab(id);
            }
        }
        if activate {
            self.focus_tab(space_index, id)?;
        }
        Ok(id)
    }

    fn make_tab(&mut self, title: String, kind: TabKind) -> Result<Tab, WorkspaceError> {
        Ok(Tab {
            id: self.alloc_tab_id()?,
            title,
            cold: false,
            kind,
        })
    }

    fn make_or_update_tab(
        &mut self,
        space: usize,
        existing: Option<usize>,
        title: String,
        kind: TabKind,
    ) -> Result<Tab, WorkspaceError> {
        if let Some(index) = existing {
            let tab = &self.spaces[space].tabs[index];
            Ok(Tab {
                id: tab.id,
                title,
                cold: tab.cold,
                kind,
            })
        } else {
            self.make_tab(title, kind)
        }
    }

    fn find_tab(&self, mut matches: impl FnMut(&TabKind) -> bool) -> Option<(usize, usize)> {
        self.spaces.iter().enumerate().find_map(|(space, item)| {
            item.tabs
                .iter()
                .position(|tab| matches(&tab.kind))
                .map(|tab| (space, tab))
        })
    }

    fn tab_mut(&mut self, tab_id: TabId) -> Result<&mut Tab, WorkspaceError> {
        let (space, tab) = self.tab_location(tab_id)?;
        Ok(&mut self.spaces[space].tabs[tab])
    }

    fn alloc_group_id(&mut self) -> Result<(u32, TabGroupId), WorkspaceError> {
        loop {
            self.next_group_id = self
                .next_group_id
                .checked_add(1)
                .ok_or(WorkspaceError::IdExhausted)?;
            let id = format!("grp-{}", self.next_group_id);
            if self.group_location(&id).is_err() {
                return Ok((self.next_group_id, id));
            }
        }
    }

    fn group_location(&self, group_id: &str) -> Result<(usize, usize), WorkspaceError> {
        self.spaces
            .iter()
            .enumerate()
            .find_map(|(space_idx, space)| {
                space
                    .groups
                    .iter()
                    .position(|group| group.id == group_id)
                    .map(|group_idx| (space_idx, group_idx))
            })
            .ok_or(WorkspaceError::InvalidValue)
    }

    fn add_tab_into_group(
        &mut self,
        space_index: usize,
        group_id: &str,
        tab_id: TabId,
    ) -> Result<(), WorkspaceError> {
        let group_idx = self.spaces[space_index]
            .groups
            .iter()
            .position(|group| group.id == group_id)
            .ok_or(WorkspaceError::InvalidValue)?;
        if self.spaces[space_index].groups[group_idx]
            .tab_ids
            .contains(&tab_id)
        {
            self.spaces[space_index].groups[group_idx].collapsed = false;
            return self.focus_tab(space_index, tab_id);
        }
        if self.spaces[space_index].groups[group_idx].tab_ids.len() >= MAX_TAB_GROUP_SIZE {
            return Err(WorkspaceError::GroupFull);
        }

        let anchor_id = self.spaces[space_index].groups[group_idx]
            .tab_ids
            .last()
            .copied();

        for group in &mut self.spaces[space_index].groups {
            group.tab_ids.retain(|id| *id != tab_id);
        }

        let group_idx = self.spaces[space_index]
            .groups
            .iter()
            .position(|group| group.id == group_id)
            .expect("target group remains present");
        self.spaces[space_index].groups[group_idx].collapsed = false;
        self.spaces[space_index].groups[group_idx]
            .tab_ids
            .push(tab_id);
        self.spaces[space_index].groups[group_idx].reset_ratios();

        if let Some(anchor_id) = anchor_id {
            let from_idx = self.spaces[space_index]
                .tabs
                .iter()
                .position(|tab| tab.id == tab_id);
            let anchor_idx = self.spaces[space_index]
                .tabs
                .iter()
                .position(|tab| tab.id == anchor_id);
            if let (Some(from), Some(anchor)) = (from_idx, anchor_idx) {
                self.move_tab(space_index, from, space_index, anchor + 1)?;
                self.place_tab_order(tab_id, anchor_id, TabEdge::After);
            }
        }

        self.spaces[space_index].prune_groups();
        self.focus_tab(space_index, tab_id)
    }

    fn group_tabs(&mut self, tab_id: TabId, target_tab_id: TabId) -> Result<(), WorkspaceError> {
        let (space_index, _) = self.tab_location(tab_id)?;
        let (target_space, _) = self.tab_location(target_tab_id)?;
        if space_index != target_space || tab_id == target_tab_id {
            return Err(WorkspaceError::InvalidValue);
        }

        if let Some(target_group_id) = self.spaces[space_index]
            .group_for_tab(target_tab_id)
            .map(|group| group.id.clone())
        {
            return self.add_tab_into_group(space_index, &target_group_id, tab_id);
        }

        for group in &mut self.spaces[space_index].groups {
            group.tab_ids.retain(|id| *id != tab_id);
        }

        let (seq, group_id) = self.alloc_group_id()?;
        let color = Some(((seq.saturating_sub(1)) % u32::from(TAB_GROUP_COLORS)) as u8);
        let group = TabGroup::new(
            group_id,
            format!("Group {seq}"),
            color,
            vec![target_tab_id, tab_id],
        );
        self.spaces[space_index].groups.push(group);

        let from_idx = self.spaces[space_index]
            .tabs
            .iter()
            .position(|tab| tab.id == tab_id);
        let anchor_idx = self.spaces[space_index]
            .tabs
            .iter()
            .position(|tab| tab.id == target_tab_id);
        if let (Some(from), Some(anchor)) = (from_idx, anchor_idx) {
            self.move_tab(space_index, from, space_index, anchor + 1)?;
            self.place_tab_order(tab_id, target_tab_id, TabEdge::After);
        }

        self.spaces[space_index].prune_groups();
        self.focus_tab(space_index, tab_id)
    }

    fn meta_mut(&mut self, id: &str) -> Result<&mut SpaceMeta, WorkspaceError> {
        let index = self.space_index(id)?;
        Ok(&mut self.spaces[index].meta)
    }

    fn cycle_target(&self, step: Step) -> Option<&str> {
        let len = self.spaces.len();
        if len < 2 {
            return self.active_id();
        }
        let active = self.active_id().and_then(|id| self.space_index(id).ok());
        let next = match (active, step) {
            (Some(index), Step::Previous) => (index + len - 1) % len,
            (Some(index), Step::Next) => (index + 1) % len,
            (None, Step::Previous) => len - 1,
            (None, Step::Next) => 0,
        };
        Some(&self.spaces[next].meta.id)
    }

    pub fn affected_spaces(&self, command: &WorkspaceCommand) -> Vec<SpaceId> {
        use WorkspaceCommand::*;
        let id_of = |(space, _): (usize, usize)| self.spaces[space].meta.id.clone();
        match command {
            OpenTab { space_id, tab, .. } => {
                let existing = match tab {
                    self::OpenTab::AiDiff { approval_id, .. } => self.find_tab(|kind| {
                        matches!(kind, TabKind::AiDiff { approval_id: candidate, .. } if candidate == approval_id)
                    }),
                    self::OpenTab::GitCommitFile { repo_root, sha, path, .. } => self.find_tab(|kind| {
                        matches!(kind, TabKind::GitCommitFile { repo_root: repo, sha: commit, path: candidate, .. }
                            if repo == repo_root && commit == sha && candidate == path)
                    }),
                    _ => None,
                };
                vec![existing.map_or_else(|| space_id.clone(), id_of)]
            }
            SwitchSpace { space_id } | FocusTabByIndex { space_id, .. } => vec![space_id.clone()],
            RetargetPath { from, env, .. } => {
                let from = normalize_path(from);
                self.spaces.iter().filter(|space| {
                    space.meta.env == *env && space.tabs.iter().any(|tab| {
                        matches!(&tab.kind, TabKind::Editor { path, .. } | TabKind::Markdown { path, .. }
                            if suffix_under(&normalize_path(path), &from).is_some())
                    })
                }).map(|space| space.meta.id.clone()).collect()
            }
            CycleSpace { step } => self.cycle_target(*step).map(str::to_owned).into_iter().collect(),
            MoveTab { tab_id, target_space_id } => {
                let mut affected = vec![target_space_id.clone()];
                if let Ok(source) = self.tab_location(*tab_id) {
                    let source = id_of(source);
                    if source != *target_space_id {
                        affected.push(source);
                    }
                }
                affected
            }
            PlaceTab { tab_id, target_tab_id, .. } => {
                let mut affected: Vec<_> = self.tab_location(*tab_id).map(id_of).into_iter().collect();
                if let Ok(target) = self.tab_location(*target_tab_id) {
                    let target = id_of(target);
                    if !affected.contains(&target) {
                        affected.push(target);
                    }
                }
                affected
            }
            FocusTab { tab_id } | ReorderTabByGap { tab_id, .. } | RenameTab { tab_id, .. } |
            PinTab { tab_id } | SetEditorDirty { tab_id, .. } | SetOverrideLanguage { tab_id, .. } |
            SetMarkdownView { tab_id, .. } | SetBrowserState { tab_id, .. } | UngroupTab { tab_id } =>
                self.tab_location(*tab_id).map(id_of).into_iter().collect(),
            GroupTabs { tab_id, target_tab_id } => {
                let mut affected: Vec<_> = self.tab_location(*tab_id).map(id_of).into_iter().collect();
                if let Ok(target) = self.tab_location(*target_tab_id) {
                    let target = id_of(target);
                    if !affected.contains(&target) {
                        affected.push(target);
                    }
                }
                affected
            }
            AddTabToGroup { tab_id, group_id } => {
                let mut affected: Vec<_> = self.tab_location(*tab_id).map(id_of).into_iter().collect();
                if let Ok((space, _)) = self.group_location(group_id) {
                    let target = self.spaces[space].meta.id.clone();
                    if !affected.contains(&target) {
                        affected.push(target);
                    }
                }
                affected
            }
            UngroupAll { group_id }
            | RenameTabGroup { group_id, .. }
            | SetTabGroupColor { group_id, .. }
            | ToggleTabGroupCollapsed { group_id }
            | ResizeTabGroup { group_id, .. }
            | ResetTabGroupLayout { group_id } => self
                .group_location(group_id)
                .map(|(space, _)| self.spaces[space].meta.id.clone())
                .into_iter()
                .collect(),
            SetAiDiffStatus { approval_id, .. } => self.find_tab(|kind| {
                matches!(kind, TabKind::AiDiff { approval_id: candidate, .. } if candidate == approval_id)
            }).map(id_of).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    pub fn apply(
        &mut self,
        command: WorkspaceCommand,
        now: f64,
    ) -> Result<Option<TabId>, WorkspaceError> {
        use WorkspaceCommand::*;
        match command {
            CreateSpace {
                name,
                root,
                env,
                project_id,
            } => {
                validate_time(now)?;
                return self.create_space(name, root, env, project_id, now).map(Some);
            }
            RenameSpace { space_id, name } => {
                validate_name(&name)?;
                validate_time(now)?;
                let meta = self.meta_mut(&space_id)?;
                if meta.name != name {
                    meta.name = name;
                    meta.updated_at = now;
                }
            }
            SetSpaceColor { space_id, color } => {
                validate_time(now)?;
                if color.is_some_and(|color| color >= 8) {
                    return Err(WorkspaceError::InvalidValue);
                }
                let meta = self.meta_mut(&space_id)?;
                if meta.color != color {
                    meta.color = color;
                    meta.updated_at = now;
                }
            }
            ReorderSpaces { ordered_ids } => self.reorder_spaces(&ordered_ids)?,
            SwitchSpace { space_id } => self.switch_space(&space_id)?,
            CycleSpace { step } => {
                if let Some(id) = self.cycle_target(step).map(str::to_owned) {
                    self.switch_space(&id)?;
                }
            }
            OpenTab {
                space_id,
                tab,
                activate,
            } => {
                let space = self.space_index(&space_id)?;
                return self.open_tab(space, tab, activate).map(Some);
            }
            FocusTab { tab_id } => {
                let (space, _) = self.tab_location(tab_id)?;
                self.focus_tab(space, tab_id)?;
            }
            FocusTabByIndex { space_id, index } => {
                let space = self.space_index(&space_id)?;
                let tab = self.spaces[space]
                    .tab_at_index(index as usize)
                    .ok_or(WorkspaceError::UnknownTab)?;
                self.focus_tab(space, tab.id)?;
            }
            ReorderTabByGap { tab_id, gap } => {
                let (space, from) = self.tab_location(tab_id)?;
                let gap = usize::try_from(gap)
                    .unwrap_or(0)
                    .min(self.spaces[space].tabs.len());
                let target = gap - usize::from(gap > from);
                if target != from {
                    let anchor = self.spaces[space].tabs[target].id;
                    let edge = if target > from {
                        TabEdge::After
                    } else {
                        TabEdge::Before
                    };
                    self.place_tab_order(tab_id, anchor, edge);
                }
                self.move_tab(space, from, space, gap)?;
            }
            MoveTab {
                tab_id,
                target_space_id,
            } => {
                let (source, tab) = self.tab_location(tab_id)?;
                let target = self.space_index(&target_space_id)?;
                if source != target {
                    let insert_at = self.move_tab_index(tab_id, target);
                    self.move_tab(source, tab, target, insert_at)?;
                }
            }
            PlaceTab {
                tab_id,
                target_tab_id,
                edge,
            } => {
                let (source, tab) = self.tab_location(tab_id)?;
                let (target, anchor) = self.tab_location(target_tab_id)?;
                if tab_id != target_tab_id {
                    self.move_tab(
                        source,
                        tab,
                        target,
                        anchor + usize::from(edge == TabEdge::After),
                    )?;
                    self.place_tab_order(tab_id, target_tab_id, edge);
                }
            }
            RenameTab { tab_id, title } => {
                let tab = self.tab_mut(tab_id)?;
                if let TabKind::Terminal(terminal) = &mut tab.kind {
                    let title = title.trim();
                    if title.contains('\0') {
                        return Err(WorkspaceError::InvalidValue);
                    }
                    terminal.custom_title = (!title.is_empty()).then(|| title.to_owned());
                    tab.title = terminal
                        .custom_title
                        .clone()
                        .unwrap_or_else(|| terminal_title(terminal));
                } else {
                    validate_name(&title)?;
                    tab.title = title;
                }
            }
            GroupTabs {
                tab_id,
                target_tab_id,
            } => self.group_tabs(tab_id, target_tab_id)?,
            AddTabToGroup { tab_id, group_id } => {
                let (space_index, _) = self.tab_location(tab_id)?;
                let (group_space, _) = self.group_location(&group_id)?;
                if space_index != group_space {
                    return Err(WorkspaceError::InvalidValue);
                }
                self.add_tab_into_group(space_index, &group_id, tab_id)?;
            }
            UngroupTab { tab_id } => {
                let (space_index, _) = self.tab_location(tab_id)?;
                for group in &mut self.spaces[space_index].groups {
                    group.tab_ids.retain(|id| *id != tab_id);
                }
                self.spaces[space_index].prune_groups();
            }
            UngroupAll { group_id } => {
                let (space_index, group_index) = self.group_location(&group_id)?;
                self.spaces[space_index].groups.remove(group_index);
            }
            RenameTabGroup { group_id, name } => {
                let trimmed = name.trim();
                validate_name(trimmed)?;
                let (space_index, group_index) = self.group_location(&group_id)?;
                self.spaces[space_index].groups[group_index].name = trimmed.to_owned();
            }
            SetTabGroupColor { group_id, color } => {
                if color.is_some_and(|value| value >= TAB_GROUP_COLORS) {
                    return Err(WorkspaceError::InvalidValue);
                }
                let (space_index, group_index) = self.group_location(&group_id)?;
                self.spaces[space_index].groups[group_index].color = color;
            }
            ToggleTabGroupCollapsed { group_id } => {
                let (space_index, group_index) = self.group_location(&group_id)?;
                let collapsed = !self.spaces[space_index].groups[group_index].collapsed;
                self.spaces[space_index].groups[group_index].collapsed = collapsed;
                if !collapsed {
                    let active_in_group =
                        self.spaces[space_index]
                            .active_tab_id
                            .is_some_and(|active| {
                                self.spaces[space_index].groups[group_index]
                                    .tab_ids
                                    .contains(&active)
                            });
                    if active_in_group {
                        self.spaces[space_index].wake_group_members(&group_id);
                    }
                }
            }
            ResizeTabGroup {
                group_id,
                row_ratios,
                col_ratios,
            } => {
                let (space_index, group_index) = self.group_location(&group_id)?;
                self.spaces[space_index].groups[group_index]
                    .set_ratios(&row_ratios, &col_ratios)?;
            }
            ResetTabGroupLayout { group_id } => {
                let (space_index, group_index) = self.group_location(&group_id)?;
                self.spaces[space_index].groups[group_index].reset_ratios();
            }
            PinTab { tab_id } => self.tab_mut(tab_id)?.pin(),
            SetEditorDirty { tab_id, dirty } => {
                let tab = self.tab_mut(tab_id)?;
                let TabKind::Editor {
                    dirty: current,
                    preview,
                    ..
                } = &mut tab.kind
                else {
                    return Err(WorkspaceError::WrongTabKind);
                };
                *current = dirty;
                if dirty {
                    *preview = false;
                }
            }
            SetOverrideLanguage { tab_id, language } => {
                let tab = self.tab_mut(tab_id)?;
                let TabKind::Editor {
                    override_language, ..
                } = &mut tab.kind
                else {
                    return Err(WorkspaceError::WrongTabKind);
                };
                *override_language = language;
            }
            SetMarkdownView { tab_id, rendered } => {
                self.tab_mut(tab_id)?.set_markdown_view(rendered)?
            }
            SetBrowserState { tab_id, url, title } => {
                let tab = self.tab_mut(tab_id)?;
                let TabKind::Browser { url: current } = &mut tab.kind else {
                    return Err(WorkspaceError::WrongTabKind);
                };
                let next_title = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| title_from_url(&url));
                tab.title = next_title;
                *current = url;
            }
            SetAiDiffStatus {
                approval_id,
                status,
            } => {
                let (space, index) = self.find_tab(|kind| {
                    matches!(kind, TabKind::AiDiff { approval_id: candidate, .. } if *candidate == approval_id)
                }).ok_or(WorkspaceError::UnknownTab)?;
                if let TabKind::AiDiff {
                    status: current, ..
                } = &mut self.spaces[space].tabs[index].kind
                {
                    *current = status;
                }
            }
            RetargetPath { from, to, env } => {
                validate_name(&from)?;
                validate_name(&to)?;
                let from = normalize_path(&from);
                let to = normalize_path(&to);
                for tab in self
                    .spaces
                    .iter_mut()
                    .filter(|space| space.meta.env == env)
                    .flat_map(|space| &mut space.tabs)
                {
                    if let TabKind::Editor { path, .. } | TabKind::Markdown { path, .. } =
                        &mut tab.kind
                    {
                        let normalized = normalize_path(path);
                        if let Some(suffix) = suffix_under(&normalized, &from) {
                            *path = format!("{to}{suffix}");
                            tab.title = path.rsplit('/').next().unwrap_or(path).to_owned();
                        }
                    }
                }
            }
        }
        Ok(None)
    }
}

impl WorkspaceEnv {
    pub fn from_option(env: Option<Self>) -> Self {
        env.unwrap_or_default()
    }

    pub fn is_wsl(&self) -> bool {
        matches!(self, Self::Wsl { .. })
    }
}

impl Tab {
    pub fn label(&self) -> &str {
        let TabKind::Terminal(terminal) = &self.kind else {
            return &self.title;
        };
        if let Some(custom_title) = terminal
            .custom_title
            .as_deref()
            .filter(|title| !title.is_empty())
        {
            return custom_title;
        }
        terminal
            .cwd
            .as_deref()
            .filter(|cwd| !cwd.is_empty())
            .map_or(self.title.as_str(), |cwd| {
                cwd.rsplit(['/', '\\'])
                    .find(|part| !part.is_empty())
                    .unwrap_or("/")
            })
    }

    fn is_preview(&self) -> bool {
        matches!(
            self.kind,
            TabKind::Editor { preview: true, .. } | TabKind::GitDiff { preview: true, .. }
        )
    }

    fn pin(&mut self) {
        if let TabKind::Editor { preview, .. } | TabKind::GitDiff { preview, .. } = &mut self.kind {
            *preview = false;
        }
    }

    fn set_markdown_view(&mut self, rendered: bool) -> Result<(), WorkspaceError> {
        match &self.kind {
            TabKind::Markdown {
                path,
                override_language,
            } if !rendered && is_markdown(path) => {
                self.kind = TabKind::Editor {
                    path: path.clone(),
                    dirty: false,
                    preview: false,
                    override_language: override_language.clone(),
                };
            }
            TabKind::Editor {
                path,
                dirty: false,
                override_language,
                ..
            } if rendered && is_markdown(path) => {
                self.kind = TabKind::Markdown {
                    path: path.clone(),
                    override_language: override_language.clone(),
                };
            }
            TabKind::Markdown { .. } | TabKind::Editor { .. } => {}
            _ => return Err(WorkspaceError::WrongTabKind),
        }
        Ok(())
    }
}

fn preferred_match<'a>(matches: impl Iterator<Item = (usize, &'a Tab)>) -> Option<usize> {
    let mut preview = None;
    for (index, tab) in matches {
        if !tab.is_preview() {
            return Some(index);
        }
        preview.get_or_insert(index);
    }
    preview
}

fn validate_name(value: &str) -> Result<(), WorkspaceError> {
    if value.is_empty() || value.contains('\0') {
        return Err(WorkspaceError::InvalidValue);
    }
    Ok(())
}

fn validate_project_id(value: &str) -> Result<(), WorkspaceError> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(WorkspaceError::InvalidValue);
    }
    Ok(())
}

fn validate_time(value: f64) -> Result<(), WorkspaceError> {
    if !value.is_finite() || value < 0.0 {
        return Err(WorkspaceError::InvalidValue);
    }
    Ok(())
}

fn validate_env(env: &WorkspaceEnv) -> Result<(), WorkspaceError> {
    match env {
        WorkspaceEnv::Local => Ok(()),
        WorkspaceEnv::Wsl { distro } => validate_name(distro),
        WorkspaceEnv::Ssh { host, user, .. } => {
            validate_name(host)?;
            if user.contains('\0') {
                return Err(WorkspaceError::InvalidValue);
            }
            Ok(())
        }
    }
}

fn normalize_path(path: &str) -> std::borrow::Cow<'_, str> {
    // Windows paths can arrive with either separator. In a POSIX absolute
    // path a backslash belongs to the filename.
    if (path.starts_with('/') && !path.starts_with("//")) || !path.contains('\\') {
        path.into()
    } else {
        path.replace('\\', "/").into()
    }
}

fn suffix_under<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    path.strip_prefix(root)
        .filter(|suffix| suffix.is_empty() || suffix.starts_with('/'))
}

impl OpenTab {
    pub fn launch_file(path: String) -> Self {
        if is_markdown(&path) {
            Self::Markdown { path }
        } else {
            Self::Editor { path, pin: true }
        }
    }
}

fn is_markdown(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        ["md", "markdown", "mdx"]
            .iter()
            .any(|kind| extension.eq_ignore_ascii_case(kind))
    })
}

pub(crate) fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

pub(crate) fn title_from_url(url: &str) -> String {
    if url.is_empty() {
        return "Browser".to_owned();
    }
    if let Ok(parsed) = url::Url::parse(url) {
        if parsed.scheme() == "file" {
            let name = parsed
                .to_file_path()
                .ok()
                .and_then(|path| {
                    path.file_name()
                        .map(|part| part.to_string_lossy().into_owned())
                })
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| basename(parsed.path()).to_owned());
            if !name.is_empty() {
                return name;
            }
            return "File".to_owned();
        }
        if let Some(host) = parsed.host_str().filter(|host| !host.is_empty()) {
            return match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            };
        }
    }
    url.to_owned()
}

pub(crate) fn terminal_title(terminal: &TerminalTab) -> String {
    if terminal.private {
        return "private".to_owned();
    }
    if terminal.blocks {
        return "blocks".to_owned();
    }
    terminal
        .cwd
        .as_deref()
        .filter(|cwd| !cwd.is_empty())
        .map_or("shell", basename)
        .to_owned()
}

#[cfg(test)]
#[path = "tests/group.rs"]
mod group_tests;
#[cfg(test)]
#[path = "tests/model.rs"]
mod model_tests;
