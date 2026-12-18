import { reportError } from "@/app/close";
import { providerAvailability } from "@/app/providerAvailability";
import { repositorySummary } from "@/app/repositorySummary";
import {
  AfterFirstShow,
  FileExplorer,
  GitDiffPane,
  GitHistoryPane,
  ProjectsView,
  SourceControlPanel,
} from "@/app/repositoryViews";
import { createTabSwitcher, TabSwitcherHud } from "@/app/TabSwitcher";
import { installThemeEditing } from "@/app/theme-editing/themeEditBridge";
import { createWindowLifecycle } from "@/app/windowLifecycle";
import {
  type AgentEntity_Serialize,
  type AgentsSummary_Serialize,
  type Attachment,
  commands,
  type GitChangedFile_Serialize,
  type GitCode,
  type OpenTab_Deserialize,
  type PaneAction_Deserialize,
  type Settings_Serialize,
  type Tab_Serialize,
  type WorkspaceCommand_Deserialize,
  type WorkspaceEnv,
} from "@/core/commands";
import { IS_MAC, KEY_SEP } from "@/core/platform";
import { useStateStreamToken, useTopic } from "@/core/state";
import { workspaceTopics } from "@/core/workspace";
import { createAgentDecisionReadiness } from "@/features/agents";
import { loadBenchBridge } from "@/features/bench";
import { loadChatIntegrations, loadChatSurface } from "@/features/chat";
import { installControlBridge } from "@/features/control";
import { pathToFileUrl } from "@/features/browser/lib/artifact";
import type { InlineCompletionProvider } from "@/features/editor";
import { editorRegistry } from "@/features/editor";
import type { FileExplorerHandle } from "@/features/explorer";
import {
  Header,
  type HeaderDropSlot,
  type HeaderDropTarget,
} from "@/features/header";
import {
  activeTerminalCwd,
  type InputMode,
  WorkspaceInputBar,
} from "@/features/input-bar";
import { LspProvider, loadLspStatusPill } from "@/features/lsp";
import { loadWorkspacePalette } from "@/features/palette";
import {
  capturePaneBounds,
  createEditorOpener,
  createPaneRuntime,
  PaneContent,
  type PaneContentData,
  type PaneContentRegistry,
  paneLeafIds,
  PaneTree,
} from "@/features/panes";
import { previewRegistry } from "@/features/preview";
import {
  installShortcuts,
  type ShortcutHandlers,
  shellShortcutDisabled,
  shortcutLabel,
  tabDigit,
} from "@/features/shortcuts";
import { createSidebar, Sidebar } from "@/features/sidebar";
import { SpaceSwitcher } from "@/features/spaces";
import { StatusBar } from "@/features/statusbar";
import { loadAgentLauncher, TabBar } from "@/features/tabs";
import {
  buildTabGitStatus,
  normalizeGitPath,
} from "@/features/tabs/tabGitStatus";
import { groupRingClass } from "@/features/tabs/tabGroupColors";
import type { computeGroupLayout } from "@/features/tabs/tabGroupLayout";
import type { createTerminalFeature } from "@/features/terminal";
import {
  loadTerminalDiagnostics,
  terminalDiagnosticsEnabled,
} from "@/features/terminal";
import { UpdaterNotice } from "@/features/updater";
import { Button } from "@/ui/button";
import { Dialog } from "@/ui/dialog";
import { Icon } from "@/ui/Icon";
import {
  AlertCircleIcon,
  Loading03Icon,
  Message01Icon,
} from "@hugeicons/core-free-icons";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { homeDir } from "@tauri-apps/api/path";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Loading,
  lazy,
  onSettled,
  Show,
} from "solid-js";

const LspStatusPill = lazy(loadLspStatusPill, {
  export: "LspStatusPill",
});

const AgentLauncher = lazy(loadAgentLauncher, { export: "AgentLauncher" });
const AgentLauncherPopover = lazy(() => import("@/ui/AnchoredPopover"));
const ChatSurface = lazy(loadChatSurface);
const WorkspacePalette = lazy(loadWorkspacePalette);
const ReplaceDialog = lazy(() => import("@/features/palette/ReplaceDialog"), {
  export: "ReplaceDialog",
});
const SshConnectDialog = lazy(
  () => import("@/features/spaces/SshConnectDialog"),
  { export: "SshConnectDialog" },
);
const CloseDialog = lazy(() => import("@/app/CloseDialog"), {
  export: "CloseDialog",
});
const NewFileDialog = lazy(() => import("@/app/NewFileDialog"), {
  export: "NewFileDialog",
});
const loadTabGroupOverlay = () => import("@/features/tabs/TabGroupOverlay");
const TabGroupOverlay = lazy(loadTabGroupOverlay);
const TabGroupTileBar = lazy(loadTabGroupOverlay, {
  export: "TabGroupTileBar",
});
const BenchBridge = __TERAX_BENCH__ ? lazy(loadBenchBridge) : null;

function filePath(tab?: Tab_Serialize) {
  if (tab?.kind === "editor" || tab?.kind === "markdown") return tab.path;
  if (tab?.kind !== "git-diff" && tab?.kind !== "git-commit-file") return null;
  return /^([A-Za-z]:|\/|\\)/.test(tab.path)
    ? tab.path
    : `${tab.repoRoot.replace(/[\\/]+$/, "")}/${tab.path}`;
}

async function runPaneAction(action: () => void | Promise<void>) {
  try {
    await action();
  } catch (error) {
    reportError(error);
  }
}

export function App(props: {
  registry?: PaneContentRegistry;
  terminals?: typeof createTerminalFeature;
  completeInline?: InlineCompletionProvider;
  reviewWrite?: (approvalId: string, approved: boolean) => Promise<void>;
}) {
  const native = isTauri();
  const { workspace, space } = workspaceTopics(native);
  installThemeEditing({ native, workspace, space, reportError });
  const prefs = native
    ? (useTopic("settings") as { value?: Settings_Serialize })
    : undefined;
  if (native && terminalDiagnosticsEnabled()) {
    void loadTerminalDiagnostics()
      .then(({ installTerminalDiagnostics }) =>
        installTerminalDiagnostics(
          () => prefs?.value?.terminalRenderer ?? "auto",
        ),
      )
      .catch(reportError);
  }
  const entities = native
    ? (useTopic("agents") as { value?: Record<string, AgentEntity_Serialize> })
    : undefined;
  const summary = native
    ? (useTopic("agents:summary") as { value?: AgentsSummary_Serialize })
    : undefined;
  const meta = createMemo(() =>
    workspace()?.spaces.find((s) => s.id === workspace()?.activeId),
  );
  const environmentKey = createMemo(() => {
    const env = meta()?.env;
    return env?.kind === "wsl" ? `wsl:${env.distro}` : env?.kind;
  });
  const environment = createMemo<WorkspaceEnv | undefined>(() => {
    const key = environmentKey();
    return key === "local"
      ? { kind: "local" }
      : key
        ? { kind: "wsl", distro: key.slice(4) }
        : undefined;
  });
  const active = createMemo(() =>
    space()?.tabs.find((tab) => tab.id === space()?.activeTabId),
  );
  const paneRuntime = createPaneRuntime(active, () => meta()?.id);
  if (native) {
    installControlBridge({
      ready: () => workspace()?.activeId != null,
      navigate: paneRuntime.navigateEditor,
    });
  }
  const cwd = createMemo(() => activeTerminalCwd(active()));
  const activeTerminal = () => {
    const tab = active();
    return tab?.kind === "terminal" ? tab : undefined;
  };
  const blockTab = () => !!activeTerminal()?.blocks;
  const [home, setHome] = createSignal<string | null>(null);
  const [zen, setZen] = createSignal(false);
  const streamToken = native ? useStateStreamToken() : undefined;
  createAgentDecisionReadiness(
    () => !!streamToken?.() && !!entities?.value && !!summary?.value && !zen(),
  );
  const [overview, setOverview] = createSignal(false);
  const [palette, setPalette] = createSignal<
    "commands" | "files" | "content" | null
  >(null);
  const [dialog, setDialog] = createSignal<
    | { kind: "editor" }
    | { kind: "replace" }
    | { kind: "ssh" }
    | { kind: "agents"; back?: () => void; anchor?: HTMLButtonElement }
    | null
  >(null);
  const [broadcastTabId, setBroadcastTabId] = createSignal<number | null>(null);
  const agentLaunchDialog = () => {
    const current = dialog();
    return current?.kind === "agents" ? current : null;
  };
  function launchAgents(back?: () => void, anchor?: HTMLButtonElement) {
    setDialog({ kind: "agents", back, anchor });
  }
  const [assistantVisible, setAssistantVisible] = createSignal(false);
  const [mini, setMini] = createSignal(false);
  const [selection, setSelection] =
    createSignal<Extract<Attachment, { kind: "selection" }>>();
  const providers = providerAvailability(
    native,
    () => prefs?.value,
    reportError,
  );
  const [agentStatus, setAgentStatus] = createSignal<{
    label: string;
    error?: boolean;
  }>();
  const controlsHost = document.createElement("div");
  controlsHost.className = "flex items-center gap-1";
  const [awaitingProvider, setAwaitingProvider] = createSignal(false);
  createEffect(
    () =>
      awaitingProvider() && providers.ready()
        ? providers.configured()
        : undefined,
    (configured) => {
      if (configured === undefined) return;
      setAwaitingProvider(false);
      if (!configured) {
        setAssistantVisible(true);
        setMini(false);
        setSelection(undefined);
        setAttachment(undefined);
        settings("models");
      }
    },
  );
  function canOpenAssistant() {
    if (providers.configured()) return true;
    if (!providers.ready()) {
      setAwaitingProvider(true);
      return true;
    }
    setAssistantVisible(true);
    settings("models");
    return false;
  }
  const openAssistant = () => {
    if (canOpenAssistant()) setAssistantVisible(true);
  };
  const openConversation = () => setMini(true);
  const toggleMini = () => {
    if (mini()) setMini(false);
    else if (canOpenAssistant()) openConversation();
  };
  function privateTerminal() {
    const tab = active();
    return tab?.kind === "terminal" && tab.private;
  }

  const toggleAssistant = () => {
    if (assistantVisible() && providers.configured())
      setAssistantVisible(false);
    else openAssistant();
  };
  const setInputMode = (mode: InputMode) => {
    if (mode === "ai") openAssistant();
    else setAssistantVisible(false);
  };
  const [visibleLeaves, setVisibleLeaves] = createSignal<
    Record<number, readonly number[]>
  >({});
  const [maximizedGroupTabId, setMaximizedGroupTabId] = createSignal<
    number | null
  >(null);
  const [liveGroupLayout, setLiveGroupLayout] = createSignal<{
    groupId: string;
    rowRatios: number[];
    colRatios: number[][];
  } | null>(null);
  const [groupCompute, setGroupCompute] =
    createSignal<typeof computeGroupLayout>();

  const activeGroup = createMemo(() => {
    const id = space()?.activeTabId;
    if (id == null) return undefined;
    const group = (space()?.groups ?? []).find((item) =>
      item.tabIds.includes(id),
    );
    return group && group.tabIds.length >= 2 ? group : undefined;
  });

  let groupComputeRequested = false;
  createEffect(
    () => !!activeGroup(),
    (active) => {
      if (active && !groupComputeRequested) {
        groupComputeRequested = true;
        void loadTabGroupOverlay()
          .then((mod) => setGroupCompute(() => mod.computeGroupLayout))
          .catch((error) => {
            groupComputeRequested = false;
            reportError(error);
          });
      }
    },
  );

  createEffect(
    () => ({
      id: activeGroup()?.id,
      rows: activeGroup()?.rowRatios,
      cols: activeGroup()?.colRatios,
      count: activeGroup()?.tabIds.length,
    }),
    (next, prev) => {
      if (next.id !== prev?.id) setMaximizedGroupTabId(null);
      setLiveGroupLayout(null);
    },
  );

  const visibleTabIds = createMemo(() => {
    const activeId = space()?.activeTabId;
    if (activeId == null) return new Set<number>();
    const group = activeGroup();
    const maxId = maximizedGroupTabId();
    if (group && (maxId == null || !group.tabIds.includes(maxId))) {
      return new Set<number>(group.tabIds);
    }
    return new Set<number>([activeId]);
  });

  const groupLayout = createMemo(() => {
    const group = activeGroup();
    const compute = groupCompute();
    const maxId = maximizedGroupTabId();
    if (!group || !compute || (maxId != null && group.tabIds.includes(maxId))) {
      return undefined;
    }
    const live = liveGroupLayout();
    const rowRatios =
      live && live.groupId === group.id ? live.rowRatios : group.rowRatios;
    const colRatios =
      live && live.groupId === group.id ? live.colRatios : group.colRatios;
    return compute(group.tabIds, rowRatios, colRatios);
  });
  const [attachment, setAttachment] = createSignal<string>();
  function attachFile(path: string) {
    if (privateTerminal() || !canOpenAssistant()) return;
    setAttachment(path);
    setAssistantVisible(true);
  }
  let explorer: FileExplorerHandle | undefined;
  let pendingSearch = false;
  let explorerSearch: (() => void) | undefined;
  function registerExplorerSearch(focus: () => void) {
    explorerSearch = focus;
    if (pendingSearch) {
      pendingSearch = false;
      focus();
    }
    return () => {
      if (explorerSearch === focus) explorerSearch = undefined;
    };
  }
  let pendingFocus = false;
  let surface!: HTMLDivElement;
  let focusSearch: (() => void) | undefined;
  const sidebar = createSidebar(() => ({
    isFocused: () => explorer?.isFocused() ?? false,
    focus: () => {
      if (explorer) explorer.focus();
      else pendingFocus = true;
    },
  }));
  const lastTerminal = createMemo(() => {
    const view = space();
    if (!view) return null;
    for (const id of view.tabMru) {
      const tab = view.tabs.find((tab) => tab.id === id);
      if (tab?.kind === "terminal" && tab.cwd) return tab.cwd;
    }
    return null;
  });
  const root = createMemo(
    () => cwd() ?? lastTerminal() ?? meta()?.root ?? home(),
  );
  const explorerActiveFile = createMemo(() => {
    const tab = active();
    return tab?.kind === "editor" || tab?.kind === "markdown" ? tab.path : null;
  });
  const hasGitTab = createMemo(
    () => !!space()?.tabs.some((tab) => "repoRoot" in tab && !!tab.repoRoot),
  );
  const hasFileTab = createMemo(
    () =>
      !!space()?.tabs.some(
        (tab) => tab.kind === "editor" || tab.kind === "markdown",
      ),
  );
  const repository = repositorySummary({
    native,
    spaceId: () => meta()?.id,
    env: environment,
    root,
    cwd,
    tab: active,
    hasGitTab,
    sidebar: () => {
      const view = sidebar.view();
      return view === "projects" ? "other" : view;
    },
    collapsed: sidebar.collapsed,
    decorations: () => prefs?.value?.explorerGitDecorations ?? true,
    showBranch: () => !!cwd() && (blockTab() || assistantVisible()),
  });
  const repo = repository.summary;
  const repoFilesStore = createMemo(() => {
    if (!hasFileTab()) return undefined;
    const topics = repository.topics();
    return topics
      ? (useTopic(topics.filesTopic) as {
          value?: Record<string, GitChangedFile_Serialize>;
        })
      : undefined;
  });
  const tabGitStatuses = createMemo<ReadonlyMap<string, GitCode>>(() => {
    const topics = repository.topics();
    const files = repoFilesStore()?.value;
    if (!topics?.repoRoot || !files) return new Map();
    return buildTabGitStatus(topics.repoRoot, Object.values(files));
  });
  createEffect(environment, (env) => {
    let current = true;
    setHome(null);
    if (native && env) {
      const read =
        env.kind === "wsl" ? commands.wslHome(env.distro) : homeDir();
      void read
        .then((path) => {
          if (current) setHome(path.replaceAll("\\", "/"));
        })
        .catch(reportError);
    }
    return () => {
      current = false;
    };
  });
  const act = (command: WorkspaceCommand_Deserialize) => {
    void commands.workspaceCommand(command).catch(reportError);
  };
  let pendingTabFocus: { tabId: number } | undefined;
  function focusGroupedTab(tabId: number) {
    if (
      pendingTabFocus?.tabId === tabId ||
      (!pendingTabFocus && space()?.activeTabId === tabId)
    )
      return;
    const pending = { tabId };
    pendingTabFocus = pending;
    void commands
      .workspaceCommand({ kind: "focusTab", tabId })
      .catch(reportError)
      .finally(() => {
        if (pendingTabFocus === pending) pendingTabFocus = undefined;
      });
  }
  const pane = (action: PaneAction_Deserialize) => {
    const tab = active();
    if (tab?.kind === "terminal")
      void commands.workspacePane(tab.id, action).catch(reportError);
  };
  function open(tab: OpenTab_Deserialize) {
    const id = meta()?.id;
    if (id) act({ kind: "openTab", spaceId: id, tab, activate: true });
  }
  function terminal(blocks = false, privateTab = false) {
    open({ kind: "terminal", cwd: root(), blocks, private: privateTab });
  }
  function activateAgent(tabId: number, leafId: number) {
    void commands
      .workspaceCommand({ kind: "focusTab", tabId })
      .then(() => commands.workspacePane(tabId, { kind: "focus", leafId }))
      .catch(reportError);
  }
  const { close } = createWindowLifecycle({
    disposeLeaves: (ids) => terminalFeature?.dispose(ids),
    activeTab: active,
    root,
    agents: () => entities?.value,
    assistantVisible: () => assistantVisible() || mini(),
    visiblePaneIds: () => {
      const leavesByTab = visibleLeaves();
      const ids = Array.from(visibleTabIds()).flatMap(
        (id) => leavesByTab[id] ?? [],
      );
      return ids.length > 0 ? ids : undefined;
    },
    activateAgent: (notification) => {
      if (notification.source === "local") openConversation();
      else if (notification.tabId != null)
        activateAgent(notification.tabId, notification.leafId);
    },
  });
  const editorSpaces = createMemo(
    () =>
      new Map(
        (workspace()?.openEditors ?? []).map(
          ({ spaceId, tab }) => [tab.id, spaceId] as const,
        ),
      ),
  );
  const panels = createMemo(() => {
    const tabs = space()?.tabs ?? [];
    const currentIds = new Set(tabs.map((tab) => tab.id));
    return [
      ...tabs,
      ...(workspace()?.openEditors ?? [])
        .filter(({ tab }) => !currentIds.has(tab.id))
        .map(({ tab }) => tab),
    ];
  });
  const hasVisibleTerminal = createMemo(() => {
    const ids = visibleTabIds();
    return panels().some((tab) => tab.kind === "terminal" && ids.has(tab.id));
  });
  const openEditor = createEditorOpener({
    spaceId: () => meta()?.id,
    root,
    env: environment,
    active,
    editor: paneRuntime.editor,
  });
  const previews = previewRegistry({
    spaceId: () => meta()?.id,
    workspace: environment,
    root: () => {
      const terminal = space()?.tabs.find(
        (tab) => tab.kind === "terminal" && tab.cwd,
      );
      return cwd() ?? (terminal?.kind === "terminal" ? terminal.cwd : null);
    },
  });
  async function openPaletteFile(path: string, line?: number, column?: number) {
    if (line !== undefined) return openEditor(path, line, column);
    const paletteRoot = root();
    const env = environment();
    const tabId = await previews.openFile(path);
    if (tabId != null && paletteRoot && env)
      await commands.paletteRecordRecentFile(paletteRoot, path, env);
  }
  const terminalFeature = props.terminals?.({
    space,
    spaceId: () => meta()?.id,
    environment,
    close: close.request,
    beginEditorNavigation: paneRuntime.beginEditorNavigation,
    toggleAssistant,
    attach: (text) => {
      if (privateTerminal() || !canOpenAssistant()) return;
      setSelection({ kind: "selection", source: "terminal", text });
      setAssistantVisible(true);
    },
  });
  const review = async () => {
    const { nativeAiIntegrations } = await loadChatIntegrations();
    return nativeAiIntegrations.reviewedWrites(
      (id) => workspace()?.spaces.find((space) => space.id === id)?.env,
    );
  };
  const editorViews = editorRegistry({
    spaceFor: (tabId) => {
      const id = editorSpaces().get(tabId);
      return id ? workspace()?.spaces.find((space) => space.id === id) : meta();
    },
    open: openEditor,
    close: (tabId) => void close.request({ kind: "tab", tabId }),
    review:
      props.reviewWrite ??
      (async (id, approved) => (await review()).decide(id, approved)),
    completeInline: props.completeInline,
    nativeCompletion: native
      ? async (request, signal, workspace) => {
          const { nativeAiIntegrations } = await loadChatIntegrations();
          return nativeAiIntegrations.inlineCompletion(workspace)(
            request,
            signal,
          );
        }
      : undefined,
  });
  const switcher = createTabSwitcher(space, (tabId) =>
    act({ kind: "focusTab", tabId }),
  );
  const activeSurface = () =>
    surface.querySelector<HTMLElement>('[data-active-panel="true"]');
  function swap(direction: "left" | "right" | "up" | "down") {
    const panel = activeSurface();
    pane({
      kind: "swap",
      direction,
      bounds: panel ? capturePaneBounds(panel) : null,
    });
  }
  function zoom(delta: number) {
    const current = prefs?.value?.zoomLevel ?? 1;
    const next =
      delta === 0
        ? 1
        : Math.max(0.5, Math.min(2, Math.round((current + delta) * 100) / 100));
    if (current !== next)
      void commands
        .settingsUpdate({ zoomLevel: next }, null)
        .catch(reportError);
  }
  createEffect(
    () => prefs?.value?.zoomLevel ?? 1,
    (value) => {
      document.documentElement.style.setProperty("--app-zoom", String(value));
      return () => document.documentElement.style.removeProperty("--app-zoom");
    },
  );
  const settings = (section: string | null = null) => {
    void commands.openSettingsWindow(section).catch(reportError);
  };
  const shellHandlers: ShortcutHandlers = {
    "tab.new": () => terminal(),
    "tab.newBlock": () => terminal(true),
    "tab.newPrivate": () => terminal(false, true),
    "tab.newPreview": () => open({ kind: "browser", url: "" }),
    "tab.newEditor": () => setDialog({ kind: "editor" }),
    "tab.close": () => {
      const tab = active();
      if (tab)
        void close.request(
          tab.kind === "terminal" && tab.tree.kind === "split"
            ? { kind: "leaf", leafId: tab.activeLeafId }
            : { kind: "tab", tabId: tab.id },
        );
    },
    "tab.next": () => switcher.step(1),
    "tab.prev": () => switcher.step(-1),
    "tab.selectByIndex": (event) => {
      const id = meta()?.id,
        digit = tabDigit(event, event.shiftKey);
      if (id && digit)
        act({ kind: "focusTabByIndex", spaceId: id, index: digit - 1 });
    },
    "space.overview": () => setOverview(true),
    "space.next": () => act({ kind: "cycleSpace", step: "next" }),
    "space.prev": () => act({ kind: "cycleSpace", step: "previous" }),
    "pane.splitRight": () => pane({ kind: "split", direction: "row" }),
    "pane.splitDown": () => pane({ kind: "split", direction: "col" }),
    "pane.focusNext": () => pane({ kind: "cycle", forward: true }),
    "pane.focusPrev": () => pane({ kind: "cycle", forward: false }),
    "pane.swapLeft": () => swap("left"),
    "pane.swapRight": () => swap("right"),
    "pane.swapUp": () => swap("up"),
    "pane.swapDown": () => swap("down"),
    "sidebar.toggle": sidebar.toggle,
    "pane.source": () => sidebar.cycleView("source-control"),
    "explorer.focus": sidebar.toggleExplorerFocus,
    "explorer.search": () => {
      sidebar.openView("explorer");
      const focus = explorerSearch ?? explorer?.focusSearch;
      if (!focus) pendingSearch = true;
      else
        requestAnimationFrame(() => {
          if (sidebar.view() === "explorer" && !sidebar.collapsed()) focus();
        });
    },
    "explorer.toggleHidden": () => {
      sidebar.openView("explorer");
      void commands
        .settingsUpdate({ showHidden: !prefs?.value?.showHidden }, null)
        .catch(reportError);
    },
    "settings.open": () => settings(),
    "search.focus": () => {
      const browser = paneRuntime.browser();
      if (browser?.openSearch) {
        browser.openSearch();
        return;
      }
      const editor = paneRuntime.editor();
      if (editor?.openSearch) editor.openSearch();
      else focusSearch?.();
    },
    "view.zoomIn": () => zoom(0.1),
    "view.zoomOut": () => zoom(-0.1),
    "view.zoomReset": () => zoom(0),
    "view.zenMode": () => setZen((v) => !v),
    "commandPalette.open": () => setPalette("commands"),
    "commandPalette.files": () => setPalette("files"),
    "commandPalette.content": () => setPalette("content"),
    "ai.toggle": toggleAssistant,
    "ai.toggleMini": toggleMini,
    "ai.askSelection": () => {
      if (privateTerminal() || !canOpenAssistant()) return;
      const text = activeSelection();
      if (!text?.trim()) return;
      setSelection({
        kind: "selection",
        source: active()?.kind === "terminal" ? "terminal" : "editor",
        text,
      });
      setAssistantVisible(true);
    },
    "agent.focusAttention": () => {
      const id = summary?.value?.nextWaiting;
      const agent = id != null ? entities?.value?.[id] : undefined;
      if (agent?.tabId != null && agent.leafId != null)
        activateAgent(agent.tabId, agent.leafId);
    },
  };
  const runtimeHandlers = createMemo<ShortcutHandlers>(() => {
    const terminal = paneRuntime.terminal();
    const editor = paneRuntime.editor();
    return {
      "terminal.clear": terminal?.clear && (() => terminal.clear?.()),
      "terminal.toggleInput":
        terminal?.toggleInput ?? (blockTab() ? toggleAssistant : undefined),
      "blocks.prev":
        terminal?.navigateBlocks && (() => terminal.navigateBlocks?.(-1)),
      "blocks.next":
        terminal?.navigateBlocks && (() => terminal.navigateBlocks?.(1)),
      "editor.undo": editor?.undo && (() => editor.undo?.()),
      "editor.redo": editor?.redo && (() => editor.redo?.()),
      "editor.save":
        editor?.save &&
        (() => {
          void runPaneAction(() => editor.save?.());
        }),
      "editor.aiComplete": editor?.aiComplete && (() => editor.aiComplete?.()),
      "editor.codeComplete":
        editor?.codeComplete && (() => editor.codeComplete?.()),
    };
  });
  const handlers = createMemo(() => ({
    ...shellHandlers,
    ...runtimeHandlers(),
  }));
  function activeSelection() {
    return (
      paneRuntime.terminal()?.selection?.() ??
      paneRuntime.editor()?.selection?.()
    );
  }
  const hasSelection = () => !!activeSelection()?.trim();
  const overrides = () => prefs?.value?.shortcuts;
  const shortcut = (id: keyof ShortcutHandlers) =>
    shortcutLabel(id, overrides());
  installShortcuts({
    handlers,
    user: overrides,
    isDisabled: (id, e) =>
      !!close.pending() ||
      (Object.hasOwn(runtimeHandlers(), id) && !runtimeHandlers()[id]) ||
      shellShortcutDisabled(id, e, { activeTab: active(), hasSelection }),
  });
  const openNewWindow = () =>
    void commands.windowNew(cwd() ?? root() ?? null).catch(reportError);
  const toggleQuickTerminal = () =>
    void commands
      .windowToggleQuickTerminal(cwd() ?? root() ?? null)
      .catch(reportError);
  onSettled(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (close.pending() || dialog() || palette()) return;
      const isNewWindow = IS_MAC
        ? event.metaKey &&
          !event.ctrlKey &&
          !event.altKey &&
          !event.shiftKey &&
          event.key.toLowerCase() === "n"
        : event.ctrlKey &&
          event.shiftKey &&
          !event.metaKey &&
          !event.altKey &&
          event.key.toLowerCase() === "n";
      if (!isNewWindow) return;
      event.preventDefault();
      openNewWindow();
    };
    window.addEventListener("keydown", onKeyDown, true);
    let disposed = false;
    let unlisten: (() => void) | undefined;
    if (native) {
      void listen<{ url: string }>("terax:browser-new-tab", ({ payload }) => {
        if (!disposed && payload.url) {
          open({ kind: "browser", url: payload.url });
        }
      })
        .then((stop) => {
          if (disposed) stop();
          else unlisten = stop;
        })
        .catch(() => {});
    }
    return () => {
      disposed = true;
      unlisten?.();
      window.removeEventListener("keydown", onKeyDown, true);
    };
  });
  async function openGitHistory(path = repository.graphPath() ?? root()) {
    const spaceId = meta()?.id,
      env = environment();
    if (!spaceId || !path) return;
    const info = await commands.gitResolveRepo(path, env ?? null);
    if (spaceId !== meta()?.id || env !== environment()) return;
    if (!info) throw new Error("No Git repository at this path.");
    open({ kind: "gitHistory", repoRoot: info.repoRoot, branch: info.branch });
  }
  function openFile(path: string, pin = false) {
    void previews.openFile(path, pin).catch(reportError);
  }
  function openTerminal(path: string) {
    open({ kind: "terminal", cwd: path, blocks: false, private: false });
  }
  function stopBroadcast() {
    setBroadcastTabId(null);
    if (native) void commands.ptySetBroadcast([]).catch(reportError);
  }
  function toggleBroadcast() {
    const tab = active();
    if (tab?.kind !== "terminal") {
      stopBroadcast();
      return;
    }
    if (broadcastTabId() === tab.id) {
      stopBroadcast();
      return;
    }
    const leaves = paneLeafIds(tab.tree);
    if (leaves.length < 2) return;
    const ids = terminalFeature?.ptyIdsForLeaves(leaves) ?? [];
    if (ids.length < 2) return;
    setBroadcastTabId(tab.id);
    if (native) void commands.ptySetBroadcast(ids).catch(reportError);
  }
  createEffect(
    () => {
      const activeBroadcast = broadcastTabId();
      if (activeBroadcast === null) return null;
      const tab = active();
      if (tab?.kind !== "terminal" || tab.id !== activeBroadcast) {
        return { stop: true as const, ids: [] as number[] };
      }
      const leaves = paneLeafIds(tab.tree);
      if (leaves.length < 2)
        return { stop: true as const, ids: [] as number[] };
      const ids = terminalFeature?.ptyIdsForLeaves(leaves) ?? [];
      return { stop: ids.length < 2, ids };
    },
    (state) => {
      if (!state) return;
      if (state.stop) {
        stopBroadcast();
        return;
      }
      if (native) void commands.ptySetBroadcast(state.ids).catch(reportError);
    },
  );
  async function openTerminalAsync(path: string): Promise<number | null> {
    const id = meta()?.id;
    if (!id) return null;
    return commands.workspaceCommand({
      kind: "openTab",
      spaceId: id,
      tab: { kind: "terminal", cwd: path, blocks: false, private: false },
      activate: true,
    });
  }
  async function openDroppedPaths(
    paths: string[],
    localOnly: boolean,
    slot?: HeaderDropSlot,
  ) {
    const entries = await commands.fsClassifyPaths(
      paths,
      localOnly ? null : (environment() ?? null),
    );
    let targetGroupId = slot?.groupId;
    const anchorTabId = slot?.tabId;
    for (const entry of entries) {
      const createdId =
        entry.kind === "dir"
          ? await openTerminalAsync(entry.path)
          : ((await previews.openFile(entry.path, true)) ?? null);
      if (createdId == null) continue;
      if (targetGroupId) {
        await commands.workspaceCommand({
          kind: "addTabToGroup",
          tabId: createdId,
          groupId: targetGroupId,
        });
      } else if (anchorTabId != null && createdId !== anchorTabId) {
        await commands.workspaceCommand({
          kind: "groupTabs",
          tabId: createdId,
          targetTabId: anchorTabId,
        });
        const createdGroup = (space()?.groups ?? []).find((g) =>
          g.tabIds.includes(createdId),
        );
        if (createdGroup) targetGroupId = createdGroup.id;
      }
    }
  }
  async function pickAndOpenFolder() {
    const paths = await commands.fsPickPaths("folder", root() ?? cwd() ?? null);
    for (const path of paths) openTerminal(path);
  }
  async function pickAndOpenFile() {
    const paths = await commands.fsPickPaths("file", root() ?? cwd() ?? null);
    for (const path of paths) await previews.openFile(path, true);
  }
  let headerDrop: HeaderDropTarget | undefined;
  const explorerPathDrop = {
    updateTarget(x: number, y: number) {
      if (headerDrop?.updateTarget(x, y)) {
        terminalFeature?.pathDrop.clearTarget();
        return true;
      }
      return terminalFeature?.pathDrop.updateTarget(x, y) ?? false;
    },
    dropPath(paths: string[], x: number, y: number) {
      if (headerDrop?.dropPath(paths, x, y)) {
        terminalFeature?.pathDrop.clearTarget();
        return true;
      }
      return terminalFeature?.pathDrop.dropPath(paths, x, y) ?? false;
    },
    clearTarget() {
      headerDrop?.clearTarget();
      terminalFeature?.pathDrop.clearTarget();
    },
  };
  async function pinRepository(path: string | null) {
    if (await repository.setTarget(path)) sidebar.openView("source-control");
  }
  async function canReplace(path: string, env: WorkspaceEnv | null) {
    const plans = await Promise.all(
      [false, true].map((dirty) =>
        commands.workspaceClosePlan({
          kind: "deletedPaths",
          env: env ?? { kind: "local" },
          paths: [path],
          dirty,
        }),
      ),
    );
    return plans.every((plan) => plan.closeTabIds.length === 0);
  }
  async function closeDeleted(paths: string[], env: WorkspaceEnv | null) {
    const target = {
      kind: "deletedPaths",
      env: env ?? { kind: "local" },
      paths,
    } as const;
    await close.request({ ...target, dirty: false });
    await close.request({ ...target, dirty: true });
  }
  function DiffView(p: PaneContentData<"git-diff" | "git-commit-file">) {
    return (
      <Show when={p.visible}>
        <Loading>
          <GitDiffPane
            tab={p.tab}
            env={environment() ?? null}
            editorFontSize={prefs?.value?.editorFontSize}
            editorTheme={prefs?.value?.editorTheme ?? "auto"}
          />
        </Loading>
      </Show>
    );
  }
  const views: PaneContentRegistry = {
    explorer: (p) => (
      <AfterFirstShow visible={p.visible && native}>
        <Loading>
          <FileExplorer
            visible={p.visible}
            rootPath={root()}
            spaceId={meta()?.id ?? null}
            workspace={environment()}
            preferences={{
              showHidden: prefs?.value?.showHidden ?? false,
              gitDecorations: prefs?.value?.explorerGitDecorations ?? true,
            }}
            activeFilePath={explorerActiveFile()}
            onOpenFile={openFile}
            onOpenInBrowser={(path) =>
              open({ kind: "browser", url: pathToFileUrl(path) })
            }
            onRevealInTerminal={openTerminal}
            onOpenInSourceControl={(path) =>
              void pinRepository(path).catch(reportError)
            }
            onOpenGitHistory={(path) =>
              void openGitHistory(path).catch(reportError)
            }
            onPathRenamed={(from, to, env) =>
              act({
                kind: "retargetPath",
                from,
                to,
                env: env ?? { kind: "local" },
              })
            }
            onPathsDeleted={closeDeleted}
            canReplacePath={canReplace}
            pathDropTarget={p.pathDrop}
            onAttachToAgent={attachFile}
            register={(handle) => {
              explorer = handle;
              if (handle && pendingFocus) {
                pendingFocus = false;
                handle.focus();
              }
              if (handle && pendingSearch) {
                pendingSearch = false;
                handle.focusSearch();
              }
            }}
            onError={reportError}
          />
        </Loading>
      </AfterFirstShow>
    ),
    projects: (p) => (
      <AfterFirstShow visible={p.visible && native}>
        <Loading>
          <ProjectsView
            visible={p.visible}
            spaces={workspace()?.spaces ?? []}
            activeSpaceId={meta()?.id ?? null}
            onCloseSpace={(spaceId) =>
              close.request({ kind: "space", spaceId })
            }
            onError={reportError}
          />
        </Loading>
      </AfterFirstShow>
    ),
    "source-control": (p) => (
      <AfterFirstShow visible={p.visible && native}>
        <Loading>
          <SourceControlPanel
            visible={p.visible}
            topics={repository.topics()}
            workspace={environment() ?? null}
            openError={repository.error()}
            onRetry={repository.retry}
            fixed={repository.fixed()}
            onPinRepository={(path) =>
              void pinRepository(path).catch(reportError)
            }
            onFollowRepositoryContext={() =>
              void pinRepository(null).catch(reportError)
            }
            onNavigateToPath={openTerminal}
            onOpenFile={openFile}
            onOpenDiff={open}
            onOpenHistory={() => openGitHistory().catch(reportError)}
            generateCommitMessage={async (repoRoot, workspace) => {
              const { nativeAiIntegrations } = await loadChatIntegrations();
              return nativeAiIntegrations.generateCommitMessage(
                repoRoot,
                workspace ?? undefined,
              );
            }}
          />
        </Loading>
      </AfterFirstShow>
    ),
    "git-history": (p) => (
      <Show when={p.visible}>
        <Loading>
          <GitHistoryPane
            repoRoot={p.tab.repoRoot}
            workspace={environment() ?? null}
            active={p.visible}
            onOpenFile={open}
            registerCapabilities={p.registerCapabilities}
            onFocusSearch={() => focusSearch?.()}
          />
        </Loading>
      </Show>
    ),
  };
  const registry: PaneContentRegistry = {
    ...views,
    ...previews.registry,
    ...editorViews,
    "git-diff": DiffView,
    "git-commit-file": DiffView,
    get terminal() {
      return prefs?.value && environment()
        ? terminalFeature?.Terminal
        : undefined;
    },
    chat: (pane) => (
      <Loading>
        <ChatSurface
          visible={pane.visible}
          mini={mini()}
          expand={openAssistant}
          onOpenConversation={() => setMini(true)}
          settings={prefs?.value}
          cwd={privateTerminal() ? null : cwd()}
          workspaceRoot={meta()?.root}
          activeFile={filePath(active())}
          terminalPrivate={privateTerminal()}
          workspace={environment()}
          selection={selection()}
          onSelectionConsumed={() => setSelection(undefined)}
          onRunInTerminal={
            !privateTerminal()
              ? paneRuntime.terminal()?.insertCommand
              : undefined
          }
          controlsHost={assistantVisible() && !zen() ? controlsHost : undefined}
          providerAvailable={providers.available}
          onApprovalPending={openConversation}
          onAgentStatus={setAgentStatus}
          attachmentPath={pane.attachment}
          onAttachmentConsumed={pane.consumeAttachment}
          onReviewEdit={async (sessionId, edit) => {
            const id = meta()?.id;
            if (!id) throw new Error("The review workspace is unavailable");
            await (await review()).open(id, sessionId, edit);
            setMini(false);
          }}
          onClose={() => setMini(false)}
          onOpenSettings={(section = "models") => settings(section)}
        />
      </Loading>
    ),
    ...props.registry,
  };
  const shell = () => (
    <div class="relative flex h-screen flex-col overflow-hidden bg-frame text-foreground">
      <Show when={!zen()}>
        <Header
          onToggleSidebar={sidebar.toggle}
          onOpenCommandPalette={() => setPalette("commands")}
          onOpenFolder={() => void pickAndOpenFolder().catch(reportError)}
          onOpenFile={() => void pickAndOpenFile().catch(reportError)}
          onDropPaths={(paths, localOnly, slot) =>
            void openDroppedPaths(paths, localOnly, slot).catch(reportError)
          }
          registerDropTarget={(target) => {
            headerDrop = target;
          }}
          onOpenSettings={() => settings()}
          onActivateAgent={activateAgent}
          onActivateLocalAgent={openConversation}
          agents={summary?.value}
          agentEntities={Object.values(entities?.value ?? {})}
          searchTarget={paneRuntime.search()}
          searchShortcut={shortcut("search.focus").split(" ").join(KEY_SEP)}
          registerSearchFocus={(fn) => {
            focusSearch = fn;
          }}
          spaceSwitcher={
            <SpaceSwitcher
              open={overview()}
              onOpenChange={setOverview}
              spaces={workspace()?.spaces ?? []}
              activeId={meta()?.id ?? null}
              activeView={space()}
              root={root()}
              agents={entities?.value}
              shortcut={shortcut("space.overview")}
              onClose={close.request}
            />
          }
          renderTabs={(compact, dropSlot) => (
            <TabBar
              tabs={space()?.tabs ?? []}
              activeId={space()?.activeTabId ?? null}
              spaceId={meta()?.id ?? null}
              spaces={workspace()?.spaces ?? []}
              groups={space()?.groups}
              fileDropSlot={dropSlot?.() ?? null}
              agents={entities?.value}
              compact={compact()}
              onClose={close.request}
              gitStatus={(tab) =>
                tab.kind === "editor" || tab.kind === "markdown"
                  ? tabGitStatuses().get(normalizeGitPath(tab.path))
                  : undefined
              }
              terminalCwd={root()}
              shortcut={(id) => shortcut(id).split(" ").join(KEY_SEP)}
              onNewEditor={() => setDialog({ kind: "editor" })}
              onLaunchAgents={launchAgents}
              onOpenNewTabMenu={() => {
                if (agentLaunchDialog()?.anchor) setDialog(null);
              }}
              onNewGitGraph={() => void openGitHistory().catch(reportError)}
            />
          )}
        />
      </Show>
      <main class="zoom-content flex min-h-0 flex-1 flex-col">
        <Sidebar
          controller={sidebar}
          changedCount={repo()?.changedCount}
          renderView={(view) => (
            <div tabindex={-1} class="h-full min-h-0 terax-panel-in">
              <PaneContent
                content={
                  view === "explorer"
                    ? {
                        kind: view,
                        visible: !sidebar.collapsed(),
                        pathDrop: explorerPathDrop,
                        registerSearch: registerExplorerSearch,
                      }
                    : { kind: view, visible: !sidebar.collapsed() }
                }
                registry={registry}
              />
            </div>
          )}
        >
          <div class="h-full min-h-0 pl-0.5 pr-2">
            <div class="terax-pane flex h-full min-h-0 flex-col">
              <div
                ref={surface}
                data-terminal-stack=""
                class="relative min-h-0 flex-1"
              >
                <div
                  data-terminal-area=""
                  aria-hidden="true"
                  class={[
                    "zoom-exempt pointer-events-none absolute inset-0 overflow-hidden",
                    !hasVisibleTerminal() && "opacity-0",
                  ]}
                />
                <For each={panels()} keyed={(tab) => tab.id}>
                  {(tab) => {
                    const isVisible = () => visibleTabIds().has(tab().id);
                    const tileRect = () => groupLayout()?.tiles.get(tab().id);
                    const isActive = () => tab().id === space()?.activeTabId;
                    const groupRing = () => {
                      const g = activeGroup();
                      return g ? groupRingClass(g.color) : undefined;
                    };
                    const isMaximized = () =>
                      maximizedGroupTabId() === tab().id;
                    return (
                      <Show when={!tab().cold || isVisible()}>
                        {/* biome-ignore lint/a11y/noStaticElementInteractions: Tiled container focuses its member tab when clicked or focused. */}
                        <div
                          data-active-panel={String(isActive())}
                          data-group-tile={tileRect() ? tab().id : undefined}
                          hidden={!isVisible()}
                          onMouseDown={(event) => {
                            if (
                              tileRect() &&
                              !isActive() &&
                              !(
                                event.target instanceof Element &&
                                event.target.closest("[data-tile-bar]")
                              )
                            ) {
                              focusGroupedTab(tab().id);
                            }
                          }}
                          onFocusIn={(event) => {
                            if (
                              tileRect() &&
                              !isActive() &&
                              !pendingTabFocus &&
                              !(
                                event.target instanceof Element &&
                                event.target.closest("[data-tile-bar]")
                              )
                            ) {
                              focusGroupedTab(tab().id);
                            }
                          }}
                          style={
                            tileRect()
                              ? {
                                  top: `${tileRect()?.topPct}%`,
                                  left: `${tileRect()?.leftPct}%`,
                                  width: `${tileRect()?.widthPct}%`,
                                  height: `${tileRect()?.heightPct}%`,
                                }
                              : undefined
                          }
                          class={[
                            "absolute flex flex-col overflow-hidden",
                            tileRect()
                              ? "p-[2px]"
                              : [
                                  "inset-0",
                                  tab().kind === "terminal" && "px-3 pt-2 pb-2",
                                ],
                          ]}
                        >
                          <div
                            class={[
                              "flex min-h-0 flex-1 flex-col overflow-hidden",
                              (tileRect() || isMaximized()) &&
                                "rounded-md border",
                              (tileRect() || isMaximized()) &&
                                (isActive()
                                  ? (groupRing() ?? "border-primary/60")
                                  : "border-border/50"),
                            ]}
                          >
                            <Show when={tileRect() || isMaximized()}>
                              <Loading>
                                <TabGroupTileBar
                                  title={tab().title}
                                  active={isActive()}
                                  color={activeGroup()?.color}
                                  maximized={isMaximized()}
                                  onToggleMaximize={() =>
                                    setMaximizedGroupTabId((current) =>
                                      current === tab().id ? null : tab().id,
                                    )
                                  }
                                  onUngroup={() =>
                                    act({
                                      kind: "ungroupTab",
                                      tabId: tab().id,
                                    })
                                  }
                                  onClose={() =>
                                    close.request({
                                      kind: "tab",
                                      tabId: tab().id,
                                    })
                                  }
                                />
                              </Loading>
                            </Show>
                            <div
                              class={[
                                "relative min-h-0 flex-1 overflow-hidden",
                                (tileRect() || isMaximized()) &&
                                  (tab().kind === "terminal"
                                    ? "p-1.5"
                                    : "bg-background"),
                              ]}
                            >
                              <PaneTree
                                tab={tab()}
                                visible={isVisible()}
                                focused={isActive()}
                                registry={registry}
                                runtime={paneRuntime}
                                onError={reportError}
                                onVisibleLeavesChanged={(id, leaves) => {
                                  setVisibleLeaves((current) => ({
                                    ...current,
                                    [id]: leaves,
                                  }));
                                }}
                              />
                            </div>
                          </div>
                        </div>
                      </Show>
                    );
                  }}
                </For>
                <Show when={groupLayout()}>
                  {(layout) => (
                    <Loading>
                      <TabGroupOverlay
                        rowRatios={layout().rowRatios}
                        colRatios={layout().colRatios}
                        dividers={layout().dividers}
                        onPreview={(rowRatios, colRatios) => {
                          const g = activeGroup();
                          if (g) {
                            setLiveGroupLayout({
                              groupId: g.id,
                              rowRatios,
                              colRatios,
                            });
                          }
                        }}
                        onCommit={(rowRatios, colRatios) => {
                          const g = activeGroup();
                          if (!g) {
                            setLiveGroupLayout(null);
                            return;
                          }
                          setLiveGroupLayout({
                            groupId: g.id,
                            rowRatios,
                            colRatios,
                          });
                          void commands
                            .workspaceCommand({
                              kind: "resizeTabGroup",
                              groupId: g.id,
                              rowRatios,
                              colRatios,
                            })
                            .catch((error) => {
                              setLiveGroupLayout(null);
                              reportError(error);
                            });
                        }}
                        onReset={() => {
                          const g = activeGroup();
                          setLiveGroupLayout(null);
                          if (g) {
                            act({
                              kind: "resetTabGroupLayout",
                              groupId: g.id,
                            });
                          }
                        }}
                      />
                    </Loading>
                  )}
                </Show>
              </div>
              <WorkspaceInputBar
                native={native}
                block={blockTab()}
                terminal={active()?.kind === "terminal"}
                cwd={cwd()}
                home={home()}
                branch={repo()?.branch}
                prompt={terminalFeature?.Prompt}
                leafId={activeTerminal()?.activeLeafId}
                shortcut={shortcut("terminal.toggleInput")}
                attachment={attachment()}
                consumeAttachment={() => setAttachment(undefined)}
                conversationVisible={mini()}
                assistantVisible={assistantVisible()}
                providerConfigured={providers.configured()}
                providersLoading={!providers.ready()}
                onConnect={() => settings("models")}
                onMode={setInputMode}
                registry={registry}
              />
            </div>
          </div>
        </Sidebar>
      </main>
      <Show when={!zen()}>
        <StatusBar
          cwd={cwd()}
          filePath={filePath(active())}
          diagnostics={paneRuntime.editor()?.diagnostics?.()}
          lspStatus={
            <Show when={active()?.kind === "editor"}>
              <Loading>
                <LspStatusPill filePath={filePath(active())} />
              </Loading>
            </Show>
          }
          home={home()}
          environment={meta()?.env}
          onOpenSsh={() => setDialog({ kind: "ssh" })}
          onWorkspaceChange={(env) => {
            const id = meta()?.id;
            if (id)
              void commands
                .workspaceSwitchEnvironment(id, env)
                .then((ids) => {
                  terminalFeature?.dispose(ids);
                  return env.kind === "wsl"
                    ? commands.settingsUpdate(
                        { lastWslDistro: env.distro },
                        null,
                      )
                    : null;
                })
                .catch(reportError);
          }}
          onCd={(path) => {
            const terminal = paneRuntime.terminal();
            if (terminal?.cd) void runPaneAction(() => terminal.cd?.(path));
          }}
          privateActive={
            active()?.kind === "terminal" &&
            (active() as Extract<Tab_Serialize, { kind: "terminal" }>).private
          }
          showHidden={prefs?.value?.showHidden}
          agentControls={
            <Show when={agentStatus()}>
              {(status) => (
                <button
                  type="button"
                  title="Open AI log"
                  onClick={openConversation}
                  class={[
                    "flex h-6 items-center gap-1.5 rounded-md border px-1.5 text-[11px]",
                    status().error
                      ? "border-destructive/40 text-destructive"
                      : "border-border/60 text-muted-foreground",
                  ]}
                >
                  <Icon
                    icon={status().error ? AlertCircleIcon : Loading03Icon}
                    size={12}
                    class={status().error ? "" : "animate-spin"}
                  />
                  <span class="max-w-[180px] truncate">{status().label}</span>
                </button>
              )}
            </Show>
          }
          composerControls={
            assistantVisible() && providers.configured() ? (
              <div class="flex items-center gap-1">
                {controlsHost}
                <Button
                  size="xs"
                  variant="ghost"
                  title="Close AI panel"
                  aria-label="Close AI panel"
                  onClick={() => setAssistantVisible(false)}
                >
                  {shortcut("ai.toggle")}
                </Button>
                <Button
                  size="icon-xs"
                  variant="ghost"
                  title={
                    mini() ? "Close AI chat window" : "Open AI chat window"
                  }
                  aria-label={
                    mini() ? "Close AI chat window" : "Open AI chat window"
                  }
                  onClick={toggleMini}
                >
                  <Icon icon={Message01Icon} size={13} />
                </Button>
              </div>
            ) : undefined
          }
          onOpenAi={openAssistant}
          aiShortcut={shortcut("ai.toggle")}
        />
      </Show>
      {native && <UpdaterNotice />}
      <TabSwitcherHud view={space()} controller={switcher} />
      <Show when={palette()}>
        {(mode) => (
          <Loading>
            <WorkspacePalette
              initialMode={mode()}
              handlers={handlers()}
              shortcut={shortcut}
              openShortcuts={() => settings("shortcuts")}
              openGit={() => void openGitHistory().catch(reportError)}
              newSpace={() => {
                const env = environment();
                if (env)
                  act({
                    kind: "createSpace",
                    name: `Space ${(workspace()?.spaces.length ?? 0) + 1}`,
                    root: root(),
                    env,
                  });
              }}
              switchSpace={(spaceId) => act({ kind: "switchSpace", spaceId })}
              switchTab={(tabId) => act({ kind: "focusTab", tabId })}
              spaces={workspace()?.spaces ?? []}
              activeSpaceId={meta()?.id}
              tabs={space()?.tabs ?? []}
              activeTab={active()}
              searchable={!!paneRuntime.search()}
              root={root()}
              env={environment() ?? { kind: "local" }}
              showHidden={!!prefs?.value?.showHidden}
              onOpenFile={(path, line, column) =>
                void openPaletteFile(path, line, column).catch(reportError)
              }
              saveAs={
                paneRuntime.editor()?.saveAs
                  ? () =>
                      void runPaneAction(() => paneRuntime.editor()?.saveAs?.())
                  : undefined
              }
              launchAgents={() => launchAgents()}
              openReplace={() => setDialog({ kind: "replace" })}
              toggleBroadcast={toggleBroadcast}
              openNewWindow={openNewWindow}
              toggleQuickTerminal={toggleQuickTerminal}
              openSsh={() => setDialog({ kind: "ssh" })}
              insertCommand={paneRuntime.terminal()?.insertCommand}
              onDismiss={() => setPalette(null)}
            />
          </Loading>
        )}
      </Show>
      <Show when={broadcastTabId() !== null}>
        <div
          role="status"
          class="fixed right-3 bottom-7 z-30 flex items-center gap-2 rounded-full border border-primary/40 bg-card px-2.5 py-1 text-[11px] text-foreground shadow-md"
        >
          <span>Broadcast input active</span>
          <button
            type="button"
            class="font-medium text-primary hover:underline"
            onClick={stopBroadcast}
          >
            Stop
          </button>
        </div>
      </Show>
      <Show when={dialog()?.kind === "replace" && root()}>
        {(dir) => (
          <Loading>
            <ReplaceDialog
              root={dir()}
              workspace={environment() ?? null}
              onOpenFile={(path) => openFile(path, true)}
              onDismiss={() => setDialog(null)}
            />
          </Loading>
        )}
      </Show>
      <Show when={dialog()?.kind === "ssh"}>
        <Loading>
          <SshConnectDialog
            onConnect={(env, remoteCwd, label) => {
              act({
                kind: "createSpace",
                name: label,
                root: remoteCwd || null,
                env,
              });
            }}
            onDismiss={() => setDialog(null)}
          />
        </Loading>
      </Show>
      <Show when={dialog()?.kind === "editor" && meta()}>
        {(s) => (
          <Loading>
            <NewFileDialog
              root={root()}
              spaceId={s().id}
              env={s().env}
              dismiss={() => setDialog(null)}
            />
          </Loading>
        )}
      </Show>
      <Show when={agentLaunchDialog()} keyed>
        {(launch) => {
          const closeLauncher = () => setDialog(null);
          const content = () => (
            <Show when={meta()}>
              {(s) => (
                <Loading
                  fallback={
                    <p class="text-sm text-muted-foreground">Loading agents…</p>
                  }
                >
                  <AgentLauncher
                    spaceId={s().id}
                    cwd={root()}
                    commands={prefs?.value?.agentLaunchCommands}
                    onBack={() => {
                      closeLauncher();
                      launch.back?.();
                    }}
                    onLaunched={(tabId, request, ownerId) => {
                      terminalFeature?.launch(tabId, ownerId, request);
                      closeLauncher();
                    }}
                  />
                </Loading>
              )}
            </Show>
          );
          return launch.anchor ? (
            <Loading>
              <AgentLauncherPopover
                anchor={launch.anchor}
                label="Launch agents"
                offset={6}
                class="w-[340px] max-w-[calc(100vw-16px)] gap-0 overflow-hidden rounded-2xl p-1.5"
                onClose={closeLauncher}
              >
                {content()}
              </AgentLauncherPopover>
            </Loading>
          ) : (
            <Dialog title="Launch agents" onDismiss={closeLauncher}>
              {content()}
            </Dialog>
          );
        }}
      </Show>
      {__TERAX_BENCH__ && BenchBridge && (
        <Loading>
          <BenchBridge
            space={space}
            spaceId={() => meta()?.id}
            renderer={() => prefs?.value?.terminalRenderer ?? "auto"}
          />
        </Loading>
      )}
      <Show when={close.pending()}>
        <Loading>
          <CloseDialog
            plan={close.pending()}
            tabs={panels()}
            onCancel={close.cancel}
            onConfirm={close.confirm}
          />
        </Loading>
      </Show>
    </div>
  );
  return (
    <LspProvider
      native={native}
      settings={prefs?.value}
      environment={environment()}
    >
      {shell()}
    </LspProvider>
  );
}
