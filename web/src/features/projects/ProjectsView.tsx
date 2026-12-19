import {
  commands,
  type ProjectView,
  type SpaceMeta_Serialize,
  type TaskBase,
  type TaskRecord_Serialize,
} from "@/core/commands";
import {
  notifyRepositoryChanged,
  onRepositoryChanged,
} from "@/core/gitChanges";
import {
  type OrchestrationAgentTree_Serialize,
  commands as projectsCommands,
  type WorktreeChangeStats_Serialize,
} from "@/core/projectsBindings";
import { summarizeRemovalBlocker } from "@/features/source-control/worktreeBlockers";
import { workspaceAction } from "@/features/tabs/workspaceAction";
import { useTerminalAgents } from "@/features/terminal/terminalAgents";
import { Button } from "@/ui/button";
import { AlertDialog } from "@/ui/dialog";
import { Icon } from "@/ui/Icon";
import { InlineRename } from "@/ui/InlineRename";
import { Input } from "@/ui/input";
import { MenuItem } from "@/ui/menu-items";
import { DropdownMenu, type MenuAnchor, MenuPopup } from "@/ui/menu-popup";
import { Spinner } from "@/ui/spinner";
import {
  ArrowDown01Icon,
  ArrowRight01Icon,
  Download01Icon,
  FolderAddIcon,
  FolderLibraryIcon,
  MoreHorizontalIcon,
  PlusSignIcon,
} from "@hugeicons/core-free-icons";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Loading,
  lazy,
  Match,
  onCleanup,
  onSettled,
  Show,
  Switch,
  untrack,
} from "solid-js";
import { AgentTreeRows } from "./AgentTreeRows";
import { type AgentSessionNode, buildWorktreeAgentTrees } from "./agentTree";
import { CloneProjectDialog } from "./CloneProjectDialog";
import {
  findWorktreeSpace,
  normalizePath,
  type WorktreeRow,
  worktreeRows,
} from "./projectModel";

const WorktreesDialog = lazy(
  () => import("@/features/source-control/WorktreesDialog"),
  { export: "WorktreesDialog" },
);

const expandedStorageKey = "terax.projects.expanded";
const statsPollMs = 15_000;
const statsBatchSize = 32;

type ProjectWorktreeState = {
  loading: boolean;
  rows: WorktreeRow[];
  archived: TaskRecord_Serialize[];
  error?: string;
};

type ForcePrompt =
  | {
      kind: "archive";
      project: ProjectView;
      row: WorktreeRow & { task: TaskRecord_Serialize };
      message: string;
    }
  | {
      kind: "remove";
      project: ProjectView;
      row: WorktreeRow;
      message: string;
    };

type SidebarContextTarget =
  | { kind: "project"; project: ProjectView }
  | { kind: "worktree"; project: ProjectView; row: WorktreeRow };

function contextMenuLabel(target: SidebarContextTarget | null): string {
  if (!target) return "Actions";
  return target.kind === "worktree"
    ? `Worktree actions for ${target.row.task?.name ?? target.row.label}`
    : `Project actions for ${target.project.name}`;
}

function ProjectMenuItems(props: {
  project: ProjectView;
  onNewWorktree(): void;
  onRename(): void;
  onReveal(): void;
  onManageWorktrees(): void;
  onRemove(): void;
}) {
  return (
    <>
      <MenuItem
        class="rounded-xl px-2.5 py-1.5 text-xs"
        disabled={!props.project.exists}
        onSelect={props.onNewWorktree}
      >
        New worktree
      </MenuItem>
      <MenuItem
        class="rounded-xl px-2.5 py-1.5 text-xs"
        onSelect={props.onRename}
      >
        Rename
      </MenuItem>
      <MenuItem
        class="rounded-xl px-2.5 py-1.5 text-xs"
        disabled={!props.project.exists}
        onSelect={props.onReveal}
      >
        Reveal in Finder
      </MenuItem>
      <MenuItem
        class="rounded-xl px-2.5 py-1.5 text-xs"
        disabled={!props.project.exists}
        onSelect={props.onManageWorktrees}
      >
        Manage worktrees
      </MenuItem>
      <MenuItem
        destructive
        class="rounded-xl px-2.5 py-1.5 text-xs"
        onSelect={props.onRemove}
      >
        Remove from Tetra
      </MenuItem>
    </>
  );
}

export type Props = {
  visible: boolean;
  spaces: readonly SpaceMeta_Serialize[];
  activeSpaceId: string | null;
  onCloseSpace: (spaceId: string) => void;
  onError?: (error: unknown) => void;
};

function readExpanded(): ReadonlySet<string> {
  try {
    const raw = localStorage.getItem(expandedStorageKey);
    if (!raw) return new Set();
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(
      parsed.filter((item): item is string => typeof item === "string"),
    );
  } catch {
    return new Set();
  }
}

function writeExpanded(ids: ReadonlySet<string>) {
  try {
    localStorage.setItem(expandedStorageKey, JSON.stringify([...ids]));
  } catch {
    /* storage may be unavailable */
  }
}

export function ProjectsView(props: Props) {
  let mounted = true;
  let wasVisible = props.visible;
  let statsInFlight = false;
  let statsQueued = false;
  let orchInFlight = false;
  let orchQueued = false;
  let pollTimer: ReturnType<typeof setInterval> | undefined;
  const worktreeLoadsInFlight = new Set<string>();
  const worktreeLoadsQueued = new Map<
    string,
    { project: ProjectView; withStats: boolean }
  >();
  const watchedByProject = new Map<string, { root: string; repo: string }>();
  const watchPending = new Set<string>();

  const terminalAgents = useTerminalAgents();
  const [orchTree, setOrchTree] =
    createSignal<OrchestrationAgentTree_Serialize>({
      panes: [],
      workers: [],
    });
  const [loading, setLoading] = createSignal(true);
  const [projects, setProjects] = createSignal<ProjectView[]>([]);
  const [defaultCloneDir, setDefaultCloneDir] = createSignal("");
  const [expanded, setExpanded] = createSignal<ReadonlySet<string>>(
    readExpanded(),
  );
  const [collapsedAgentPaths, setCollapsedAgentPaths] = createSignal<
    ReadonlySet<string>
  >(new Set());
  const [worktreesByProject, setWorktreesByProject] = createSignal<
    ReadonlyMap<string, ProjectWorktreeState>
  >(new Map());
  const [statsByPath, setStatsByPath] = createSignal<
    ReadonlyMap<string, WorktreeChangeStats_Serialize>
  >(new Map());
  const [renamingId, setRenamingId] = createSignal<string | null>(null);
  const [newWorktreeProjectId, setNewWorktreeProjectId] = createSignal<
    string | null
  >(null);
  const [newWorktreeName, setNewWorktreeName] = createSignal("");
  const [newWorktreeBase, setNewWorktreeBase] = createSignal("");
  const [menuAnchor, setMenuAnchor] = createSignal<MenuAnchor>();
  const [menuTarget, setMenuTarget] = createSignal<SidebarContextTarget | null>(
    null,
  );
  const [busyKey, setBusyKey] = createSignal<string | null>(null);
  const [cloneOpen, setCloneOpen] = createSignal(false);
  const [worktreesDialogProject, setWorktreesDialogProject] =
    createSignal<ProjectView | null>(null);
  const [removeConfirm, setRemoveConfirm] = createSignal<ProjectView | null>(
    null,
  );
  const [deleteWorktreeConfirm, setDeleteWorktreeConfirm] = createSignal<{
    project: ProjectView;
    row: WorktreeRow;
  } | null>(null);
  const [forcePrompt, setForcePrompt] = createSignal<ForcePrompt | null>(null);

  const activeRoot = createMemo(() => {
    const active = props.spaces.find((s) => s.id === props.activeSpaceId);
    return active?.root ? normalizePath(active.root) : null;
  });

  const liveAgentPaneKey = createMemo(() => {
    const spaceKey = props.spaces.map((s) => s.id).join(",");
    const entities = terminalAgents();
    if (!entities) return spaceKey;
    const ids: number[] = [];
    const seen = new Set<number>();
    for (const entity of Object.values(entities)) {
      const session = entity?.session;
      if (!session) continue;
      const paneId = entity.leafId ?? session.paneId;
      if (typeof paneId === "number" && !seen.has(paneId)) {
        seen.add(paneId);
        ids.push(paneId);
      }
    }
    ids.sort((a, b) => a - b);
    return `${spaceKey}|${ids.join(",")}`;
  });

  const reactiveVisibleWorktreePaths = createMemo(() => {
    const ids = expanded();
    const byProject = worktreesByProject();
    const seen = new Set<string>();
    const paths: string[] = [];
    for (const project of projects()) {
      if (!project.exists || !ids.has(project.id)) continue;
      const state = byProject.get(project.id);
      if (!state) continue;
      for (const row of state.rows) {
        const key = normalizePath(row.path);
        if (seen.has(key)) continue;
        seen.add(key);
        paths.push(row.path);
      }
    }
    return paths;
  });

  const agentTrees = createMemo(() =>
    buildWorktreeAgentTrees(
      reactiveVisibleWorktreePaths(),
      props.spaces,
      terminalAgents(),
      orchTree(),
    ),
  );

  function report(cause: unknown) {
    props.onError?.(cause);
  }

  async function refreshOrchTree() {
    if (!mounted || !props.visible) return;
    if (orchInFlight) {
      orchQueued = true;
      return;
    }
    orchInFlight = true;
    try {
      const next = await projectsCommands.orchestrationAgentTree();
      if (!mounted) return;
      setOrchTree(next);
      if (next.workers.length > 0) {
        const known = new Set(visibleWorktreePaths().map(normalizePath));
        if (
          next.workers.some(
            (w) => w.worktreePath && !known.has(normalizePath(w.worktreePath)),
          )
        ) {
          refreshExpandedWorktrees();
        }
      }
    } catch {
      /* orchestration tree refresh stays quiet when unavailable */
    } finally {
      orchInFlight = false;
      if (orchQueued && mounted && props.visible) {
        orchQueued = false;
        void refreshOrchTree();
      } else {
        orchQueued = false;
      }
    }
  }

  async function focusAgentNode(node: AgentSessionNode) {
    if (node.spaceId && node.spaceId !== props.activeSpaceId) {
      await workspaceAction({ kind: "switchSpace", spaceId: node.spaceId });
    }
    if (node.tabId !== null) {
      await workspaceAction({ kind: "focusTab", tabId: node.tabId });
      if (node.paneId !== null) {
        await commands.workspacePane(node.tabId, {
          kind: "focus",
          leafId: node.paneId,
        });
      }
    }
  }

  function updateProjectWorktrees(
    projectId: string,
    next: ProjectWorktreeState,
  ) {
    if (!mounted) return;
    setWorktreesByProject((prev) => {
      const map = new Map(prev);
      map.set(projectId, next);
      return map;
    });
  }

  function visibleWorktreePaths(): string[] {
    return untrack(reactiveVisibleWorktreePaths);
  }

  async function refreshVisibleStats() {
    if (!mounted || !props.visible) return;
    if (statsInFlight) {
      statsQueued = true;
      return;
    }
    const paths = visibleWorktreePaths();
    if (paths.length === 0) return;

    statsInFlight = true;
    statsQueued = false;
    try {
      const results: WorktreeChangeStats_Serialize[] = [];
      for (let i = 0; i < paths.length; i += statsBatchSize) {
        const batch = paths.slice(i, i + statsBatchSize);
        const batchStats = await projectsCommands.projectWorktreeStats(batch);
        results.push(...batchStats);
      }
      if (!mounted) return;
      setStatsByPath((prev) => {
        const next = new Map(prev);
        for (const stat of results) {
          next.set(normalizePath(stat.path), stat);
        }
        return next;
      });
    } catch {
      /* stats polling stays quiet on transient errors */
    } finally {
      statsInFlight = false;
      if (statsQueued && mounted && props.visible) {
        statsQueued = false;
        void refreshVisibleStats();
      } else {
        statsQueued = false;
      }
    }
  }

  function activeExpandedProjects(): ProjectView[] {
    const ids = untrack(expanded);
    return untrack(projects).filter((p) => p.exists && ids.has(p.id));
  }

  function refreshExpandedWorktrees(withStats = true) {
    for (const project of activeExpandedProjects()) {
      void loadProjectWorktrees(project, withStats);
    }
  }

  async function loadProjectWorktrees(project: ProjectView, withStats = true) {
    if (!project.exists) return;
    if (worktreeLoadsInFlight.has(project.id)) {
      const prev = worktreeLoadsQueued.get(project.id);
      worktreeLoadsQueued.set(project.id, {
        project,
        withStats: (prev?.withStats ?? false) || withStats,
      });
      return;
    }
    worktreeLoadsInFlight.add(project.id);
    const existing = untrack(() => worktreesByProject().get(project.id));
    if (!existing || existing.rows.length === 0) {
      updateProjectWorktrees(project.id, {
        loading: true,
        rows: existing?.rows ?? [],
        archived: existing?.archived ?? [],
      });
    }
    try {
      const gitList = await commands.gitWorktreeList(project.root, null);
      let taskList: TaskRecord_Serialize[] = [];
      try {
        taskList = await commands.taskWorktreeList(project.root, null);
      } catch {
        taskList = [];
      }
      if (!mounted) return;
      const { rows, archived } = worktreeRows(gitList, taskList);
      updateProjectWorktrees(project.id, { loading: false, rows, archived });
      if (withStats) void refreshVisibleStats();
    } catch (cause) {
      updateProjectWorktrees(project.id, {
        loading: false,
        rows: existing?.rows ?? [],
        archived: existing?.archived ?? [],
        error: String(cause),
      });
    } finally {
      worktreeLoadsInFlight.delete(project.id);
      const queued = worktreeLoadsQueued.get(project.id);
      if (queued && mounted) {
        worktreeLoadsQueued.delete(project.id);
        void loadProjectWorktrees(queued.project, queued.withStats);
      } else {
        worktreeLoadsQueued.delete(project.id);
      }
    }
  }

  async function loadProjects() {
    setLoading(true);
    try {
      const snapshot = await commands.projectList();
      if (!mounted) return;
      setProjects(snapshot.projects);
      setDefaultCloneDir(snapshot.cloneDir);
      const ids = untrack(expanded);
      await Promise.all(
        snapshot.projects
          .filter((project) => project.exists && ids.has(project.id))
          .map((project) => loadProjectWorktrees(project, false)),
      );
      if (mounted) void refreshVisibleStats();
    } catch (cause) {
      report(cause);
    } finally {
      if (mounted) setLoading(false);
    }
  }

  function setProjectExpanded(projectId: string, expand: boolean) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (expand) next.add(projectId);
      else next.delete(projectId);
      writeExpanded(next);
      return next;
    });
  }

  function toggleExpanded(project: ProjectView) {
    const next = !expanded().has(project.id);
    setProjectExpanded(project.id, next);
    if (next && project.exists) {
      void loadProjectWorktrees(project);
    }
  }

  function toggleWorktreeAgents(pathKey: string) {
    setCollapsedAgentPaths((prev) => {
      const next = new Set(prev);
      if (next.has(pathKey)) next.delete(pathKey);
      else next.add(pathKey);
      return next;
    });
  }

  async function openWorktreeSpace(
    projectId: string,
    label: string,
    path: string,
  ) {
    const existing = findWorktreeSpace(props.spaces, path);
    if (existing) {
      await workspaceAction({ kind: "switchSpace", spaceId: existing.id });
      return;
    }
    await workspaceAction({
      kind: "createSpace",
      name: label,
      root: path,
      env: { kind: "local" },
      projectId,
    });
  }

  async function handleAddFolder() {
    try {
      const picked = await commands.fsPickPaths("folder", null);
      if (!picked[0]) return;
      const added = await projectsCommands.projectAddLocal(picked[0]);
      if (!mounted) return;
      setProjectExpanded(added.id, true);
      await loadProjects();
    } catch (cause) {
      report(cause);
    }
  }

  function parseWorktreeBase(raw: string): TaskBase {
    const trimmed = raw.trim();
    if (!trimmed) return { kind: "current" };
    if (trimmed.startsWith("origin/") && trimmed.length > "origin/".length) {
      return { kind: "origin", branch: trimmed.slice("origin/".length) };
    }
    return { kind: "branch", name: trimmed };
  }

  function openNewWorktreeForm(project: ProjectView) {
    if (!project.exists) return;
    setProjectExpanded(project.id, true);
    if (!untrack(worktreesByProject).has(project.id)) {
      void loadProjectWorktrees(project);
    }
    setNewWorktreeName("");
    setNewWorktreeBase("");
    setNewWorktreeProjectId(project.id);
  }

  function openSidebarContextMenu(
    event: MouseEvent,
    trigger: HTMLElement,
    target: SidebarContextTarget,
  ) {
    event.preventDefault();
    event.stopPropagation();
    const bounds = trigger.getBoundingClientRect();
    const usePointer = event.clientX !== 0 || event.clientY !== 0;
    setMenuTarget(target);
    setMenuAnchor({
      x: usePointer ? event.clientX : bounds.left,
      y: usePointer ? event.clientY : bounds.bottom,
    });
  }

  async function handleCreateWorktree(project: ProjectView) {
    const trimmed = newWorktreeName().trim();
    if (!trimmed) return;
    const key = `create:${project.id}`;
    if (busyKey()) return;
    setBusyKey(key);
    try {
      const created = await commands.taskWorktreeCreate(
        project.root,
        { name: trimmed, base: parseWorktreeBase(newWorktreeBase()) },
        null,
      );
      if (!mounted) return;
      setNewWorktreeProjectId(null);
      setNewWorktreeName("");
      setNewWorktreeBase("");
      notifyRepositoryChanged(project.root, null);
      setProjectExpanded(project.id, true);
      await loadProjectWorktrees(project);
      await openWorktreeSpace(project.id, trimmed, created.task.path);
    } catch (cause) {
      report(cause);
    } finally {
      if (mounted) setBusyKey(null);
    }
  }

  async function handleArchiveTask(
    project: ProjectView,
    row: WorktreeRow & { task: TaskRecord_Serialize },
    force = false,
  ) {
    const key = `worktree:${row.path}`;
    if (busyKey()) return;
    setBusyKey(key);
    try {
      const result = await commands.taskWorktreeArchive(
        project.root,
        row.task.id,
        force,
        null,
      );
      if (!mounted) return;
      if (!result.removal.removed) {
        setForcePrompt({
          kind: "archive",
          project,
          row,
          message: summarizeRemovalBlocker(result.removal),
        });
        return;
      }
      const space = findWorktreeSpace(props.spaces, row.path);
      if (space) props.onCloseSpace(space.id);
      notifyRepositoryChanged(project.root, null);
      await loadProjectWorktrees(project);
    } catch (cause) {
      report(cause);
    } finally {
      if (mounted) setBusyKey(null);
    }
  }

  async function handleRemoveWorktree(
    project: ProjectView,
    row: WorktreeRow,
    force = false,
  ) {
    const key = `worktree:${row.path}`;
    if (busyKey()) return;
    setBusyKey(key);
    try {
      const reportResult = await commands.gitWorktreeRemove(
        project.root,
        row.path,
        force,
        null,
      );
      if (!mounted) return;
      if (!reportResult.removed) {
        setForcePrompt({
          kind: "remove",
          project,
          row,
          message: summarizeRemovalBlocker(reportResult),
        });
        return;
      }
      const space = findWorktreeSpace(props.spaces, row.path);
      if (space) props.onCloseSpace(space.id);
      notifyRepositoryChanged(project.root, null);
      await loadProjectWorktrees(project);
    } catch (cause) {
      report(cause);
    } finally {
      if (mounted) setBusyKey(null);
    }
  }

  async function handleRestoreTask(
    project: ProjectView,
    task: TaskRecord_Serialize,
  ) {
    const key = `restore:${task.id}`;
    if (busyKey()) return;
    setBusyKey(key);
    try {
      await commands.taskWorktreeRestore(project.root, task.id, null, null);
      if (!mounted) return;
      notifyRepositoryChanged(project.root, null);
      await loadProjectWorktrees(project);
    } catch (cause) {
      report(cause);
    } finally {
      if (mounted) setBusyKey(null);
    }
  }

  async function handleRenameProject(project: ProjectView, nextName: string) {
    setRenamingId(null);
    const trimmed = nextName.trim();
    if (!trimmed || trimmed === project.name) return;
    try {
      await projectsCommands.projectRename(project.id, trimmed);
      await loadProjects();
    } catch (cause) {
      report(cause);
    }
  }

  async function handleConfirmRemoveProject(project: ProjectView) {
    setRemoveConfirm(null);
    try {
      await projectsCommands.projectRemove(project.id);
      await loadProjects();
    } catch (cause) {
      report(cause);
    }
  }

  onSettled(() => {
    void loadProjects();
  });

  createEffect(
    () => props.visible,
    (visible) => {
      if (visible) {
        void refreshVisibleStats();
        if (!wasVisible) {
          refreshExpandedWorktrees();
        }
      }
      wasVisible = visible;
    },
  );

  const watchedExpandedProjects = createMemo(() => {
    if (!isTauri() || !props.visible) return [];
    const ids = expanded();
    return projects()
      .filter((project) => project.exists && ids.has(project.id))
      .map((project) => ({ id: project.id, root: project.root }));
  });

  createEffect(
    watchedExpandedProjects,
    (entries) => {
      const wanted = new Map(entries.map((e) => [e.id, e.root]));
      for (const [id, entry] of [...watchedByProject.entries()]) {
        const nextRoot = wanted.get(id);
        if (!nextRoot || normalizePath(nextRoot) !== normalizePath(entry.root)) {
          watchedByProject.delete(id);
          void commands.gitUnwatch(entry.repo).catch(() => {});
        }
      }
      for (const { id, root } of entries) {
        if (watchedByProject.has(id) || watchPending.has(id)) continue;
        watchPending.add(id);
        void commands
          .gitWatch(root, null)
          .then((info) => {
            watchPending.delete(id);
            const stillWanted =
              mounted &&
              props.visible &&
              expanded().has(id) &&
              projects().some(
                (p) =>
                  p.id === id &&
                  p.exists &&
                  normalizePath(p.root) === normalizePath(root),
              );
            if (!stillWanted || !info.watching) {
              if (info.watching) {
                void commands.gitUnwatch(info.repo).catch(() => {});
              }
              return;
            }
            watchedByProject.set(id, { root, repo: info.repo });
          })
          .catch(() => {
            watchPending.delete(id);
          });
      }
    },
  );

  createEffect(
    () => (props.visible ? liveAgentPaneKey() : null),
    (key) => {
      if (key !== null) void refreshOrchTree();
    },
  );

  const unlisteners: (() => void)[] = [];
  function listenVisible<T>(event: string, onPayload: (payload: T) => void) {
    void listen<T>(event, ({ payload }) => {
      if (mounted && props.visible) onPayload(payload);
    })
      .then((fn) => {
        if (mounted) unlisteners.push(fn);
        else fn();
      })
      .catch(() => {
        /* ignore listener setup failure */
      });
  }

  if (isTauri()) {
    listenVisible("terax:orchestration-changed", () => {
      void refreshOrchTree();
    });

    listenVisible<{ repo?: string; kinds?: string[] }>(
      "terax:git-changed",
      (payload) => {
        if (
          !payload?.kinds?.some(
            (kind) =>
              kind === "head" || kind === "refs" || kind === "worktrees",
          )
        ) {
          return;
        }
        const changedRepo = payload.repo ? normalizePath(payload.repo) : null;
        for (const project of activeExpandedProjects()) {
          const watchedRepo = watchedByProject.get(project.id)?.repo;
          if (
            (watchedRepo && payload.repo === watchedRepo) ||
            (changedRepo && normalizePath(project.root) === changedRepo)
          ) {
            void loadProjectWorktrees(project);
          }
        }
      },
    );

    listenVisible<{ repoRoot?: string }>(
      "terax:worktrees-changed",
      (payload) => {
        const target = payload?.repoRoot
          ? normalizePath(payload.repoRoot)
          : null;
        if (!target) {
          refreshExpandedWorktrees();
          return;
        }
        const byProject = untrack(worktreesByProject);
        let matched = false;
        for (const project of activeExpandedProjects()) {
          const rows = byProject.get(project.id)?.rows;
          if (
            normalizePath(project.root) === target ||
            rows?.some((r) => normalizePath(r.path) === target)
          ) {
            matched = true;
            void loadProjectWorktrees(project);
          }
        }
        if (!matched) refreshExpandedWorktrees();
      },
    );
  }

  const onWindowFocus = () => {
    if (props.visible) refreshExpandedWorktrees();
  };
  window.addEventListener("focus", onWindowFocus);

  const stopRepoListener = onRepositoryChanged((repoRoot) => {
    const normalized = normalizePath(repoRoot);
    const match = projects().find(
      (project) => normalizePath(project.root) === normalized,
    );
    if (match && expanded().has(match.id)) {
      void loadProjectWorktrees(match);
    }
  });

  pollTimer = setInterval(() => {
    if (
      props.visible &&
      document.visibilityState === "visible" &&
      document.hasFocus()
    ) {
      refreshExpandedWorktrees();
    }
  }, statsPollMs);

  onCleanup(() => {
    mounted = false;
    for (const fn of unlisteners) fn();
    for (const entry of watchedByProject.values()) {
      void commands.gitUnwatch(entry.repo).catch(() => {});
    }
    watchedByProject.clear();
    window.removeEventListener("focus", onWindowFocus);
    stopRepoListener();
    if (pollTimer !== undefined) clearInterval(pollTimer);
  });

  return (
    <div class="flex h-full min-h-0 flex-col select-none">
      <div class="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-border/60 px-2.5">
        <span class="truncate text-xs font-semibold text-foreground">
          Projects
        </span>
        <div class="flex items-center gap-0.5">
          <button
            type="button"
            aria-label="Add folder"
            title="Add folder"
            class="flex size-6 cursor-pointer items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            onClick={() => void handleAddFolder()}
          >
            <Icon icon={FolderAddIcon} size={14} strokeWidth={1.75} />
          </button>
          <button
            type="button"
            aria-label="Clone repository"
            title="Clone repository"
            class="flex size-6 cursor-pointer items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            onClick={() => setCloneOpen(true)}
          >
            <Icon icon={Download01Icon} size={14} strokeWidth={1.75} />
          </button>
        </div>
      </div>

      <Show
        when={!loading() || projects().length > 0}
        fallback={
          <div class="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground">
            <Spinner class="size-3.5" />
            <span>Loading projects...</span>
          </div>
        }
      >
        <Show
          when={projects().length > 0}
          fallback={
            <div class="flex flex-1 flex-col items-center justify-center gap-3 px-4 text-center">
              <div class="flex size-9 items-center justify-center rounded-full border border-border/60 text-muted-foreground">
                <Icon icon={FolderLibraryIcon} size={16} strokeWidth={1.6} />
              </div>
              <div class="flex flex-col gap-1">
                <span class="text-xs font-medium text-foreground">
                  No projects yet
                </span>
                <span class="text-[11px] text-muted-foreground">
                  Open a local Git repository or clone one.
                </span>
              </div>
              <div class="flex items-center gap-2">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => void handleAddFolder()}
                >
                  Add folder
                </Button>
                <Button
                  type="button"
                  size="sm"
                  onClick={() => setCloneOpen(true)}
                >
                  Clone repository
                </Button>
              </div>
            </div>
          }
        >
          <div class="min-h-0 flex-1 overflow-y-auto px-1.5 py-1.5">
            <div class="flex flex-col gap-1">
              <For each={projects()} keyed={(project) => project.id}>
                {(project) => {
                  const isExpanded = () => expanded().has(project().id);
                  const isRenaming = () => renamingId() === project().id;
                  const worktreeState = () =>
                    worktreesByProject().get(project().id);

                  return (
                    <div class="flex flex-col gap-0.5">
                      {/* biome-ignore lint/a11y/noStaticElementInteractions: Context menu covers the full project header row without nesting interactive controls. */}
                      <div
                        title={project().root}
                        onContextMenu={(event) =>
                          openSidebarContextMenu(event, event.currentTarget, {
                            kind: "project",
                            project: project(),
                          })
                        }
                        class={[
                          "group flex h-7 items-center gap-1 rounded-md px-1 text-xs transition-colors hover:bg-foreground/[0.045]",
                          !project().exists && "opacity-60",
                        ]}
                      >
                        <button
                          type="button"
                          aria-label={
                            isExpanded()
                              ? `Collapse ${project().name}`
                              : `Expand ${project().name}`
                          }
                          aria-expanded={isExpanded() ? "true" : "false"}
                          onClick={() => toggleExpanded(project())}
                          class="flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-muted-foreground hover:text-foreground"
                        >
                          <Icon
                            icon={
                              isExpanded() ? ArrowDown01Icon : ArrowRight01Icon
                            }
                            size={12}
                            strokeWidth={1.75}
                          />
                        </button>

                        <Show
                          when={!isRenaming()}
                          fallback={
                            <div class="min-w-0 flex-1 pr-1">
                              <InlineRename
                                initial={project().name}
                                label="Rename project"
                                class="w-full"
                                onCommit={(next) =>
                                  void handleRenameProject(project(), next)
                                }
                                onCancel={() => setRenamingId(null)}
                              />
                            </div>
                          }
                        >
                          <button
                            type="button"
                            onClick={() => toggleExpanded(project())}
                            class="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
                          >
                            <Icon
                              icon={FolderLibraryIcon}
                              size={13}
                              strokeWidth={1.75}
                              class="shrink-0 text-muted-foreground"
                            />
                            <span class="truncate text-[12px] font-semibold text-foreground">
                              {project().name}
                            </span>
                            <Show when={!project().exists}>
                              <span class="shrink-0 text-[10px] text-muted-foreground">
                                Folder not found
                              </span>
                            </Show>
                          </button>
                        </Show>

                        <div class="flex shrink-0 items-center gap-0.5">
                          <Show when={project().exists}>
                            <button
                              type="button"
                              aria-label={`New worktree in ${project().name}`}
                              title="New worktree"
                              onClick={() => {
                                if (newWorktreeProjectId() === project().id) {
                                  setNewWorktreeProjectId(null);
                                } else {
                                  openNewWorktreeForm(project());
                                }
                              }}
                              class="flex size-5 cursor-pointer items-center justify-center rounded text-muted-foreground opacity-70 transition-opacity hover:bg-accent hover:text-foreground hover:opacity-100 group-hover:opacity-100"
                            >
                              <Icon
                                icon={PlusSignIcon}
                                size={12}
                                strokeWidth={1.75}
                              />
                            </button>
                          </Show>

                          <DropdownMenu
                            label={`Project actions for ${project().name}`}
                            align="end"
                            class="[--menu-content-min-width:11rem] rounded-2xl p-1"
                            trigger={(triggerProps) => (
                              <button
                                type="button"
                                aria-label={`More actions for ${project().name}`}
                                aria-haspopup="menu"
                                aria-expanded={
                                  triggerProps.open() ? "true" : "false"
                                }
                                aria-controls={
                                  triggerProps.open()
                                    ? triggerProps.id
                                    : undefined
                                }
                                onClick={triggerProps.toggle}
                                onKeyDown={triggerProps.onKeyDown}
                                class="flex size-5 cursor-pointer items-center justify-center rounded text-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 aria-expanded:opacity-100"
                              >
                                <Icon
                                  icon={MoreHorizontalIcon}
                                  size={12}
                                  strokeWidth={1.75}
                                />
                              </button>
                            )}
                          >
                            {() => (
                              <ProjectMenuItems
                                project={project()}
                                onNewWorktree={() =>
                                  openNewWorktreeForm(project())
                                }
                                onRename={() => setRenamingId(project().id)}
                                onReveal={() =>
                                  void revealItemInDir(project().root).catch(
                                    report,
                                  )
                                }
                                onManageWorktrees={() =>
                                  setWorktreesDialogProject(project())
                                }
                                onRemove={() => setRemoveConfirm(project())}
                              />
                            )}
                          </DropdownMenu>
                        </div>
                      </div>

                      <Show when={isExpanded() && project().exists}>
                        <div class="ml-1.5 flex flex-col gap-1.5 pl-1.5 pt-0.5">
                          <Show when={newWorktreeProjectId() === project().id}>
                            <form
                              class="flex flex-col gap-1.5 rounded-xl border border-border/75 bg-foreground/[0.03] p-2"
                              onSubmit={(event) => {
                                event.preventDefault();
                                void handleCreateWorktree(project());
                              }}
                            >
                              <Input
                                type="text"
                                value={newWorktreeName()}
                                placeholder="worktree-name"
                                aria-label="New worktree name"
                                autofocus
                                onInput={(e) =>
                                  setNewWorktreeName(e.currentTarget.value)
                                }
                                onKeyDown={(e) => {
                                  if (e.key === "Escape") {
                                    e.preventDefault();
                                    setNewWorktreeProjectId(null);
                                  }
                                }}
                                class="h-6.5 w-full rounded-md px-2 text-xs"
                              />
                              <Input
                                type="text"
                                value={newWorktreeBase()}
                                placeholder="Base branch (optional, default: current)"
                                aria-label="Base branch (optional)"
                                onInput={(e) =>
                                  setNewWorktreeBase(e.currentTarget.value)
                                }
                                onKeyDown={(e) => {
                                  if (e.key === "Escape") {
                                    e.preventDefault();
                                    setNewWorktreeProjectId(null);
                                  }
                                }}
                                class="h-6.5 w-full rounded-md px-2 text-[11px]"
                              />
                              <div class="flex items-center justify-end gap-1.5">
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="outline"
                                  onClick={() => setNewWorktreeProjectId(null)}
                                  class="h-6 px-2 text-[11px]"
                                >
                                  Cancel
                                </Button>
                                <Button
                                  type="submit"
                                  size="sm"
                                  disabled={
                                    !newWorktreeName().trim() ||
                                    busyKey() === `create:${project().id}`
                                  }
                                  class="h-6 px-2 text-[11px]"
                                >
                                  Create
                                </Button>
                              </div>
                            </form>
                          </Show>

                          <Show when={worktreeState()?.error}>
                            {(err) => (
                              <span class="px-1.5 py-1 text-[11px] text-destructive">
                                {err()}
                              </span>
                            )}
                          </Show>

                          <Show
                            when={
                              !worktreeState()?.loading ||
                              (worktreeState()?.rows.length ?? 0) > 0
                            }
                            fallback={
                              <div class="flex items-center gap-1.5 px-1.5 py-1 text-[11px] text-muted-foreground">
                                <Spinner class="size-3" />
                                <span>Loading worktrees...</span>
                              </div>
                            }
                          >
                            <For
                              each={worktreeState()?.rows ?? []}
                              keyed={(row) => row.path}
                            >
                              {(row) => {
                                const pathKey = () => normalizePath(row().path);
                                const stat = () => statsByPath().get(pathKey());
                                const isActive = () =>
                                  activeRoot() === pathKey();
                                const openSpace = () =>
                                  findWorktreeSpace(props.spaces, row().path);
                                const rowBusy = () =>
                                  busyKey() === `worktree:${row().path}`;
                                const dirty = () => (stat()?.files ?? 0) > 0;
                                const added = () => stat()?.added ?? 0;
                                const removed = () => stat()?.removed ?? 0;
                                const agentNodes = () =>
                                  agentTrees().byWorktreePath.get(pathKey()) ??
                                  [];
                                const isOnline = () =>
                                  isActive() ||
                                  openSpace() !== undefined ||
                                  agentNodes().length > 0;
                                const agentsCollapsed = () =>
                                  collapsedAgentPaths().has(pathKey());
                                const worktreeTitle = () =>
                                  row().task?.name ?? row().label;

                                return (
                                  /* biome-ignore lint/a11y/noStaticElementInteractions: Context menu covers the full worktree card alongside its child buttons. */
                                  <div
                                    onContextMenu={(event) =>
                                      openSidebarContextMenu(
                                        event,
                                        event.currentTarget,
                                        {
                                          kind: "worktree",
                                          project: project(),
                                          row: row(),
                                        },
                                      )
                                    }
                                    class={[
                                      "group/wt flex flex-col gap-1 rounded-xl border px-2.5 py-2 transition-colors",
                                      isActive()
                                        ? "border-border/80 bg-foreground/[0.04]"
                                        : "border-transparent hover:bg-foreground/[0.03]",
                                    ]}
                                  >
                                    <div class="flex items-start gap-1">
                                      <button
                                        type="button"
                                        onClick={() =>
                                          void openWorktreeSpace(
                                            project().id,
                                            worktreeTitle(),
                                            row().path,
                                          ).catch(report)
                                        }
                                        title={row().path}
                                        class="flex min-w-0 flex-1 cursor-pointer flex-col gap-0.5 text-left"
                                      >
                                        <div class="flex min-w-0 items-center gap-1.5">
                                          <span
                                            aria-hidden="true"
                                            class={`size-2 shrink-0 rounded-full ${
                                              isOnline()
                                                ? "bg-emerald-400"
                                                : "bg-muted-foreground/45"
                                            }`}
                                          />
                                          <span class="min-w-0 truncate text-[12px] font-medium text-foreground">
                                            {worktreeTitle()}
                                          </span>
                                          <Show when={row().isMain}>
                                            <span class="shrink-0 rounded-md border border-border/75 bg-foreground/[0.03] px-1.5 py-px text-[10px] font-normal leading-tight text-muted-foreground">
                                              primary
                                            </span>
                                          </Show>
                                          <Show when={dirty()}>
                                            <span
                                              role="img"
                                              aria-label="Uncommitted changes"
                                              class="size-1.5 shrink-0 rounded-full bg-amber-400"
                                            />
                                          </Show>
                                          <Show
                                            when={added() > 0 || removed() > 0}
                                          >
                                            <span class="ml-auto flex shrink-0 items-center gap-1 text-[10.5px] tabular-nums">
                                              <Show when={added() > 0}>
                                                <span class="text-[#73C991]/90">
                                                  +{added()}
                                                </span>
                                              </Show>
                                              <Show when={removed() > 0}>
                                                <span class="text-rose-300/85">
                                                  -{removed()}
                                                </span>
                                              </Show>
                                            </span>
                                          </Show>
                                        </div>

                                        <div class="flex w-full items-center justify-between gap-1.5 pl-3.5 text-[11px] text-muted-foreground">
                                          <span class="min-w-0 truncate">
                                            {row().branch ?? "detached"}
                                          </span>
                                          <Show
                                            when={openSpace() !== undefined}
                                          >
                                            <svg
                                              aria-hidden="true"
                                              width="12"
                                              height="12"
                                              viewBox="0 0 16 16"
                                              fill="none"
                                              class="shrink-0 text-muted-foreground/75"
                                            >
                                              <path
                                                d="M6 2.5V5M10 2.5V5M4.5 5H11.5V7.5C11.5 9.4 9.9 11 8 11C6.1 11 4.5 9.4 4.5 7.5V5ZM8 11V13.8"
                                                stroke="currentColor"
                                                stroke-width="1.35"
                                                stroke-linecap="round"
                                                stroke-linejoin="round"
                                              />
                                            </svg>
                                          </Show>
                                        </div>
                                      </button>

                                      <Show when={!row().isMain}>
                                        <button
                                          type="button"
                                          disabled={rowBusy()}
                                          onClick={() => {
                                            const currentRow = row();
                                            if (currentRow.task) {
                                              void handleArchiveTask(
                                                project(),
                                                {
                                                  ...currentRow,
                                                  task: currentRow.task,
                                                },
                                                false,
                                              );
                                            } else {
                                              void handleRemoveWorktree(
                                                project(),
                                                currentRow,
                                                false,
                                              );
                                            }
                                          }}
                                          class="shrink-0 cursor-pointer rounded px-1 py-0.5 text-[10px] text-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover/wt:opacity-100 group-focus-within/wt:opacity-100 focus-visible:opacity-100 disabled:opacity-50"
                                        >
                                          {rowBusy()
                                            ? "..."
                                            : row().task
                                              ? "Archive"
                                              : "Remove"}
                                        </button>
                                      </Show>
                                    </div>

                                    <Show when={agentNodes().length > 0}>
                                      <button
                                        type="button"
                                        aria-expanded={
                                          agentsCollapsed() ? "false" : "true"
                                        }
                                        onClick={() =>
                                          toggleWorktreeAgents(pathKey())
                                        }
                                        class="flex h-5 w-full cursor-pointer items-center justify-between rounded pl-3.5 pr-0.5 text-[11px] font-medium text-muted-foreground transition-colors hover:text-foreground"
                                      >
                                        <span>
                                          {agentNodes().length}{" "}
                                          {agentNodes().length === 1
                                            ? "agent"
                                            : "agents"}
                                        </span>
                                        <Icon
                                          icon={
                                            agentsCollapsed()
                                              ? ArrowRight01Icon
                                              : ArrowDown01Icon
                                          }
                                          size={12}
                                          strokeWidth={1.75}
                                        />
                                      </button>
                                      <Show when={!agentsCollapsed()}>
                                        <div class="pl-2 pt-0.5">
                                          <AgentTreeRows
                                            nodes={agentNodes()}
                                            onSelect={(node) =>
                                              void focusAgentNode(node).catch(
                                                report,
                                              )
                                            }
                                          />
                                        </div>
                                      </Show>
                                    </Show>
                                  </div>
                                );
                              }}
                            </For>

                            <Show
                              when={newWorktreeProjectId() !== project().id}
                            >
                              <button
                                type="button"
                                onClick={() => openNewWorktreeForm(project())}
                                class="flex h-6.5 w-full cursor-pointer items-center gap-1.5 rounded-lg px-2.5 text-[11px] text-muted-foreground transition-colors hover:bg-foreground/[0.04] hover:text-foreground"
                              >
                                <Icon
                                  icon={PlusSignIcon}
                                  size={12}
                                  strokeWidth={1.75}
                                />
                                <span>New worktree</span>
                              </button>
                            </Show>

                            <Show
                              when={(worktreeState()?.archived.length ?? 0) > 0}
                            >
                              <div class="mt-1 flex flex-col gap-0.5 pt-1">
                                <span class="px-1.5 text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
                                  Archived
                                </span>
                                <For
                                  each={worktreeState()?.archived ?? []}
                                  keyed={(task) => task.id}
                                >
                                  {(task) => {
                                    const restoring = () =>
                                      busyKey() === `restore:${task().id}`;
                                    return (
                                      <div class="flex h-6 items-center justify-between gap-1.5 rounded-md px-1.5 text-[11px] text-muted-foreground">
                                        <span class="truncate">
                                          {task().name}
                                        </span>
                                        <button
                                          type="button"
                                          disabled={restoring()}
                                          onClick={() =>
                                            void handleRestoreTask(
                                              project(),
                                              task(),
                                            )
                                          }
                                          class="shrink-0 cursor-pointer rounded px-1.5 py-0.5 text-[10px] text-foreground/85 hover:bg-accent hover:text-foreground disabled:opacity-50"
                                        >
                                          {restoring() ? "..." : "Restore"}
                                        </button>
                                      </div>
                                    );
                                  }}
                                </For>
                              </div>
                            </Show>
                          </Show>
                        </div>
                      </Show>
                    </div>
                  );
                }}
              </For>
            </div>
            <Show when={agentTrees().anyHooksMissing}>
              <p class="mt-2 px-1.5 text-[10.5px] leading-snug text-muted-foreground">
                Install agent hooks for live questions and subagents
              </p>
            </Show>
          </div>
        </Show>
      </Show>

      <MenuPopup
        anchor={menuAnchor()}
        label={contextMenuLabel(menuTarget())}
        class="[--menu-content-min-width:11.5rem] rounded-2xl p-1"
        onClose={() => setMenuAnchor(undefined)}
        onExit={() => setMenuTarget(null)}
      >
        {() => (
          <Switch>
            <Match
              when={(() => {
                const target = menuTarget();
                return target?.kind === "project" ? target : null;
              })()}
            >
              {(target) => (
                <ProjectMenuItems
                  project={target().project}
                  onNewWorktree={() => openNewWorktreeForm(target().project)}
                  onRename={() => setRenamingId(target().project.id)}
                  onReveal={() =>
                    void revealItemInDir(target().project.root).catch(report)
                  }
                  onManageWorktrees={() =>
                    setWorktreesDialogProject(target().project)
                  }
                  onRemove={() => setRemoveConfirm(target().project)}
                />
              )}
            </Match>
            <Match
              when={(() => {
                const target = menuTarget();
                return target?.kind === "worktree" ? target : null;
              })()}
            >
              {(target) => {
                const title = () =>
                  target().row.task?.name ?? target().row.label;
                return (
                  <>
                    <MenuItem
                      class="rounded-xl px-2.5 py-1.5 text-xs"
                      onSelect={() =>
                        void openWorktreeSpace(
                          target().project.id,
                          title(),
                          target().row.path,
                        ).catch(report)
                      }
                    >
                      Open
                    </MenuItem>
                    <Show when={target().row.isMain}>
                      <MenuItem
                        class="rounded-xl px-2.5 py-1.5 text-xs"
                        onSelect={() => openNewWorktreeForm(target().project)}
                      >
                        New worktree
                      </MenuItem>
                    </Show>
                    <MenuItem
                      class="rounded-xl px-2.5 py-1.5 text-xs"
                      onSelect={() =>
                        void revealItemInDir(target().row.path).catch(report)
                      }
                    >
                      Reveal in Finder
                    </MenuItem>
                    <Show when={!target().row.isMain && target().row.task}>
                      {(task) => (
                        <MenuItem
                          class="rounded-xl px-2.5 py-1.5 text-xs"
                          onSelect={() =>
                            void handleArchiveTask(
                              target().project,
                              { ...target().row, task: task() },
                              false,
                            )
                          }
                        >
                          Archive worktree
                        </MenuItem>
                      )}
                    </Show>
                    <Show when={!target().row.isMain}>
                      <MenuItem
                        destructive
                        class="rounded-xl px-2.5 py-1.5 text-xs"
                        onSelect={() =>
                          setDeleteWorktreeConfirm({
                            project: target().project,
                            row: target().row,
                          })
                        }
                      >
                        Delete worktree
                      </MenuItem>
                    </Show>
                  </>
                );
              }}
            </Match>
          </Switch>
        )}
      </MenuPopup>

      <Show when={deleteWorktreeConfirm()}>
        {(target) => {
          const title = () => target().row.task?.name ?? target().row.label;
          return (
            <AlertDialog
              title={`Delete worktree ${title()}?`}
              description="Removes the worktree directory from disk. Branch history is kept in Git."
              onDismiss={() => setDeleteWorktreeConfirm(null)}
            >
              <div class="flex justify-end gap-2">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  data-dialog-initial-focus
                  onClick={() => setDeleteWorktreeConfirm(null)}
                >
                  Cancel
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="destructive"
                  onClick={() => {
                    const current = target();
                    setDeleteWorktreeConfirm(null);
                    void handleRemoveWorktree(
                      current.project,
                      current.row,
                      false,
                    );
                  }}
                >
                  Delete worktree
                </Button>
              </div>
            </AlertDialog>
          );
        }}
      </Show>

      <Show when={cloneOpen()}>
        <CloneProjectDialog
          defaultCloneDir={defaultCloneDir()}
          onCloned={async (project) => {
            setProjectExpanded(project.id, true);
            await loadProjects();
          }}
          onDismiss={() => setCloneOpen(false)}
        />
      </Show>

      <Show when={worktreesDialogProject()}>
        {(project) => (
          <Loading>
            <WorktreesDialog
              repoRoot={project().root}
              workspace={null}
              onOpenTerminal={(path) => {
                const projectId = project().id;
                const label =
                  path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
                setWorktreesDialogProject(null);
                void openWorktreeSpace(projectId, label, path).catch(report);
              }}
              onDismiss={() => {
                const current = worktreesDialogProject();
                setWorktreesDialogProject(null);
                if (current) void loadProjectWorktrees(current);
              }}
            />
          </Loading>
        )}
      </Show>

      <Show when={removeConfirm()}>
        {(project) => (
          <AlertDialog
            title={`Remove ${project().name}?`}
            description="Files on disk are not deleted."
            onDismiss={() => setRemoveConfirm(null)}
          >
            <div class="flex justify-end gap-2">
              <Button
                type="button"
                size="sm"
                variant="outline"
                data-dialog-initial-focus
                onClick={() => setRemoveConfirm(null)}
              >
                Cancel
              </Button>
              <Button
                type="button"
                size="sm"
                variant="destructive"
                onClick={() => void handleConfirmRemoveProject(project())}
              >
                Remove
              </Button>
            </div>
          </AlertDialog>
        )}
      </Show>

      <Show when={forcePrompt()}>
        {(prompt) => (
          <AlertDialog
            title={
              prompt().kind === "archive"
                ? `Force archive ${prompt().row.label}?`
                : `Force remove ${prompt().row.label}?`
            }
            description={prompt().message}
            onDismiss={() => setForcePrompt(null)}
          >
            <div class="flex justify-end gap-2">
              <Button
                type="button"
                size="sm"
                variant="outline"
                data-dialog-initial-focus
                onClick={() => setForcePrompt(null)}
              >
                Cancel
              </Button>
              <Button
                type="button"
                size="sm"
                variant="destructive"
                onClick={() => {
                  const current = prompt();
                  setForcePrompt(null);
                  if (current.kind === "archive") {
                    void handleArchiveTask(current.project, current.row, true);
                  } else {
                    void handleRemoveWorktree(
                      current.project,
                      current.row,
                      true,
                    );
                  }
                }}
              >
                {prompt().kind === "archive" ? "Force archive" : "Force remove"}
              </Button>
            </div>
          </AlertDialog>
        )}
      </Show>
    </div>
  );
}
