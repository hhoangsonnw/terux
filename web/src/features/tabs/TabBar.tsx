import type {
  CloseTarget,
  GitCode,
  OpenTab_Deserialize,
  ShortcutId,
  SpaceMeta_Serialize,
  Tab_Serialize,
  TabGroup_Serialize,
} from "@/core/commands";
import { GIT_TEXT } from "@/ui/gitColors";
import {
  isWebArtifactPath,
  pathToFileUrl,
} from "@/features/browser/lib/artifact";
import type { HeaderDropSlot } from "@/features/header/headerFileDrop";
import {
  finishTabPointerGesture,
  type TabPointerGesture,
  tabDragStarted,
} from "@/features/tabs/tabPointerGesture";
import {
  groupDotClass,
  groupPillClass,
  groupRingClass,
  MAX_TAB_GROUP_SIZE,
} from "@/features/tabs/tabGroupColors";
import { Icon } from "@/ui/Icon";
import { type MenuAction, MenuActions } from "@/ui/menu-items";
import { type MenuAnchor, MenuPopup } from "@/ui/menu-popup";
import {
  AiBrowserIcon,
  ArrowRight01Icon,
  Cancel01Icon,
  CancelCircleIcon,
  ComputerTerminal02Icon,
  GitBranchIcon,
  Globe02Icon,
  IncognitoIcon,
  PencilEdit02Icon,
  PlusSignIcon,
} from "@hugeicons/core-free-icons";
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
import { InlineRename } from "../../ui/InlineRename";
import {
  ALL_LANGUAGES,
  EXPOSED_LANGUAGES,
  resolveDisplayName,
} from "./languageCatalog";
import { type TabAgents, TabIcon, tabLabel } from "./tabPresentation";
import { tabWheelPixels } from "./tabWheel";
import { workspaceAction } from "./workspaceAction";

type Popup = {
  anchor: MenuAnchor;
  class: string;
  itemClass?: string;
  actions: () => readonly MenuAction[];
};

export function TabBar(props: {
  tabs: readonly Tab_Serialize[];
  activeId: number | null;
  spaceId: string | null;
  spaces: readonly SpaceMeta_Serialize[];
  groups?: readonly TabGroup_Serialize[];
  fileDropSlot?: HeaderDropSlot | null;
  agents?: TabAgents;
  gitStatus?: (tab: Tab_Serialize) => GitCode | undefined;
  compact?: boolean;
  onClose: (target: CloseTarget) => void;
  terminalCwd?: string | null;
  onNewEditor?: () => void;
  onNewGitGraph?: () => void;
  onLaunchAgents?: (back: () => void, anchor: HTMLButtonElement) => void;
  onOpenNewTabMenu?: () => void;
  shortcut?: (id: ShortcutId) => string;
}) {
  const menuId = createUniqueId();
  let newTabButton!: HTMLButtonElement;
  let scroll!: HTMLDivElement;
  let list!: HTMLDivElement;
  let drag: (TabPointerGesture & { target: HTMLElement }) | null = null;
  let previousUserSelect: string | undefined;
  let observed: HTMLElement | undefined;
  const [drop, setDrop] = createSignal<{ id: number; gap: number }>();
  const [mergeTarget, setMergeTarget] = createSignal<
    { kind: "tab"; tabId: number } | { kind: "group"; groupId: string }
  >();
  const [allLanguages, setAllLanguages] = createSignal(false);
  const [editing, setEditing] = createSignal<number>();
  const [editingGroup, setEditingGroup] = createSignal<string>();
  const [popup, setPopup] = createSignal<Popup>();
  const [menuOpen, setMenuOpen] = createSignal(false);

  const groupByTab = createMemo(() => {
    const map = new Map<number, TabGroup_Serialize>();
    for (const group of props.groups ?? []) {
      for (const tabId of group.tabIds) {
        map.set(tabId, group);
      }
    }
    return map;
  });

  const groupStartByTab = createMemo(() => {
    const seen = new Set<string>();
    const map = new Map<number, TabGroup_Serialize>();
    const lookup = groupByTab();
    for (const tab of props.tabs) {
      const group = lookup.get(tab.id);
      if (group && !seen.has(group.id)) {
        seen.add(group.id);
        map.set(tab.id, group);
      }
    }
    return map;
  });

  const groupOf = (tabId: number) => groupByTab().get(tabId);
  const menuTrigger = () => (menuOpen() ? popup()?.anchor.trigger : undefined);
  const newTabMenuOpen = () => menuOpen() && menuTrigger() === newTabButton;
  const [pill, setPill] = createSignal<{ left: number; width: number }>();
  const [pillReady, setPillReady] = createSignal(false);
  const [entered, setEntered] = createSignal<ReadonlySet<number>>();
  let initialTabsPlaced = false;
  let resize: ResizeObserver | undefined;
  let frame = 0;

  function measure() {
    const active = list.querySelector<HTMLElement>('[data-tab-active="true"]');
    if (observed !== active) {
      if (observed) resize?.unobserve(observed);
      if (active) resize?.observe(active);
      observed = active ?? undefined;
    }
    setPill(
      active
        ? { left: active.offsetLeft, width: active.offsetWidth }
        : undefined,
    );
    if (active && !frame)
      frame = requestAnimationFrame(() => setPillReady(true));
  }

  createEffect(
    () => ({
      active: props.activeId,
      ids: props.tabs.map((tab) => tab.id),
      groups: props.groups,
    }),
    ({ ids }) => {
      measure();
      if (!initialTabsPlaced && ids.length > 0) {
        initialTabsPlaced = true;
        setEntered(new Set(ids));
      }
    },
  );
  createEffect(
    () => props.activeId,
    (id) => {
      scroll
        .querySelector<HTMLElement>(`[data-tab-id="${id}"]`)
        ?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    },
  );
  onSettled(() => {
    const wheel = (event: WheelEvent) => {
      const width = scroll.clientWidth;
      const pixels = tabWheelPixels(event, width);
      if (event.defaultPrevented || pixels === 0 || scroll.scrollWidth <= width)
        return;
      event.preventDefault();
      scroll.scrollLeft += pixels;
    };
    scroll.addEventListener("wheel", wheel, { passive: false });
    if (typeof ResizeObserver !== "undefined") {
      resize = new ResizeObserver(measure);
      resize.observe(list);
      if (observed) resize.observe(observed);
    }
    return () => {
      scroll.removeEventListener("wheel", wheel);
      resize?.disconnect();
      cancelAnimationFrame(frame);
    };
  });
  createEffect(
    () => ({ tabs: props.tabs, editingId: editing() }),
    ({ tabs, editingId }) => {
      const current = drag;
      if (
        current &&
        (editingId === current.fromId ||
          !tabs.some((tab) => tab.id === current.fromId))
      )
        endDrag(current.pointerId);
    },
  );
  onCleanup(() => {
    if (drag) endDrag(drag.pointerId);
  });

  function activate(tabId: number) {
    if (props.activeId !== tabId)
      void workspaceAction({ kind: "focusTab", tabId });
  }
  function closeTab(tabId: number) {
    props.onClose({ kind: "tab", tabId });
  }
  function openTab(tab: OpenTab_Deserialize) {
    if (props.spaceId === null) return;
    if (tab.kind === "terminal") tab.cwd = props.terminalCwd ?? null;
    void workspaceAction({
      kind: "openTab",
      spaceId: props.spaceId,
      activate: true,
      tab,
    });
  }
  function startDrag(event: PointerEvent, id: number) {
    if (event.button !== 0 || drag) return;
    const target = event.currentTarget as HTMLElement;
    drag = {
      pointerId: event.pointerId,
      startX: event.clientX,
      fromId: id,
      active: false,
      target,
    };
    target.setPointerCapture?.(event.pointerId);
  }
  function gapAtX(clientX: number) {
    const cells = Array.from(list.querySelectorAll("[data-tab-id]"));
    const found = cells.findIndex((element) => {
      const rect = element.getBoundingClientRect();
      return clientX < rect.left + rect.width / 2;
    });
    return found < 0 ? cells.length : found;
  }
  function resolveDragMerge(fromId: number, clientX: number, clientY: number) {
    const fromGroup = groupOf(fromId);
    for (const pillEl of list.querySelectorAll<HTMLElement>(
      "[data-group-pill]",
    )) {
      const groupId = pillEl.dataset.groupPill;
      if (!groupId || fromGroup?.id === groupId) continue;
      const group = props.groups?.find((item) => item.id === groupId);
      if (!group || group.tabIds.length >= MAX_TAB_GROUP_SIZE) continue;
      const rect = pillEl.getBoundingClientRect();
      if (
        rect.width > 0 &&
        clientX >= rect.left &&
        clientX <= rect.right &&
        clientY >= rect.top - 10 &&
        clientY <= rect.bottom + 10
      ) {
        return { kind: "group" as const, groupId };
      }
    }
    for (const cell of list.querySelectorAll<HTMLElement>("[data-tab-id]")) {
      const targetTabId = Number(cell.dataset.tabId);
      if (!Number.isFinite(targetTabId) || targetTabId === fromId) continue;
      const targetGroup = groupOf(targetTabId);
      if (fromGroup && targetGroup && fromGroup.id === targetGroup.id) continue;
      if (targetGroup && targetGroup.tabIds.length >= MAX_TAB_GROUP_SIZE) {
        continue;
      }
      const rect = cell.getBoundingClientRect();
      if (rect.width <= 0) continue;
      const inset = rect.width * 0.25;
      if (
        clientX >= rect.left + inset &&
        clientX <= rect.right - inset &&
        clientY >= rect.top - 10 &&
        clientY <= rect.bottom + 10
      ) {
        return { kind: "tab" as const, tabId: targetTabId };
      }
    }
    return undefined;
  }
  function move(event: PointerEvent) {
    if (!drag || drag.pointerId !== event.pointerId) return;
    if (!drag.active) {
      if (!tabDragStarted(drag, event.clientX)) return;
      drag.active = true;
      previousUserSelect = document.body.style.userSelect;
      document.body.style.userSelect = "none";
    }
    event.preventDefault();
    const target = resolveDragMerge(drag.fromId, event.clientX, event.clientY);
    setMergeTarget(target);
    if (target) {
      setDrop(undefined);
    } else {
      setDrop({ id: drag.fromId, gap: gapAtX(event.clientX) });
    }
  }
  function endDrag(pointerId: number) {
    if (!drag || drag.pointerId !== pointerId) return;
    const { target } = drag;
    drag = null;
    if (target.hasPointerCapture?.(pointerId))
      target.releasePointerCapture(pointerId);
    if (previousUserSelect !== undefined) {
      document.body.style.userSelect = previousUserSelect;
      previousUserSelect = undefined;
    }
    setDrop(undefined);
    setMergeTarget(undefined);
  }
  function finishDrag(event: PointerEvent) {
    const commit = finishTabPointerGesture(drag, event.pointerId, event.button);
    if (!commit) return;
    const merge = commit.reorder
      ? resolveDragMerge(commit.tabId, event.clientX, event.clientY)
      : undefined;
    const gap = commit.reorder && !merge ? gapAtX(event.clientX) : null;
    endDrag(event.pointerId);
    if (merge?.kind === "tab") {
      void workspaceAction({
        kind: "groupTabs",
        tabId: commit.tabId,
        targetTabId: merge.tabId,
      });
      return;
    }
    if (merge?.kind === "group") {
      void workspaceAction({
        kind: "addTabToGroup",
        tabId: commit.tabId,
        groupId: merge.groupId,
      });
      return;
    }
    if (gap === null) {
      activate(commit.tabId);
      return;
    }
    const index = props.tabs.findIndex((tab) => tab.id === commit.tabId);
    if (index >= 0 && gap !== index && gap !== index + 1)
      void workspaceAction({
        kind: "reorderTabByGap",
        tabId: commit.tabId,
        gap,
      });
  }
  function focusRelative(event: KeyboardEvent, id: number) {
    const index = props.tabs.findIndex((tab) => tab.id === id);
    const size = props.tabs.length;
    const next =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? size - 1
          : event.key === "ArrowLeft"
            ? index - 1
            : event.key === "ArrowRight"
              ? index + 1
              : null;
    if (next === null) return;
    event.preventDefault();
    const target = props.tabs[(next + size) % size];
    if (target) {
      activate(target.id);
      list
        .querySelector<HTMLButtonElement>(
          `[data-tab-id="${target.id}"] [role="tab"]`,
        )
        ?.focus();
    }
  }
  function openMenu(popup: Popup) {
    setPopup(popup);
    setMenuOpen(true);
  }

  function openTabContext(
    trigger: HTMLElement,
    actions: Popup["actions"],
    point?: { x: number; y: number },
  ) {
    const bounds = trigger.getBoundingClientRect();
    openMenu({
      anchor: {
        trigger,
        x: point?.x ?? bounds.left,
        y: point?.y ?? bounds.bottom,
      },
      actions,
      class: "[--menu-content-min-width:8rem] p-1",
      itemClass: "gap-2 rounded-xl px-2.5 py-1.5 text-[13px]",
    });
  }

  function openEditorLanguages(
    trigger: HTMLElement,
    actions: Popup["actions"],
    initialFocus?: "first" | "last",
  ) {
    setAllLanguages(false);
    openMenu({
      anchor: {
        trigger,
        initialFocus,
        align: "start",
        sideOffset: 6,
        alignOffset: -4,
      },
      actions,
      class:
        "[--menu-content-max-height:18.75rem] w-48 overflow-y-auto rounded-xl border border-border/40 bg-popover p-1 shadow-lg",
      itemClass: "gap-2 rounded-lg px-2.5 py-1.5 text-xs",
    });
  }

  function openNewTabMenu(
    trigger: HTMLElement,
    initialFocus?: "first" | "last",
  ) {
    props.onOpenNewTabMenu?.();
    openMenu({
      anchor: { trigger, initialFocus, align: "start" },
      actions: newActions,
      class: "[--menu-content-min-width:11rem]",
    });
  }
  function actionsFor(tab: Tab_Serialize): MenuAction[] {
    const index = props.tabs.findIndex((entry) => entry.id === tab.id);
    const actions: MenuAction[] = [];
    if (tab.kind === "terminal") {
      actions.push({
        label: "Rename",
        icon: PencilEdit02Icon,
        select: () => setEditing(tab.id),
      });
      if (props.tabs.length > 1)
        actions.push(
          { label: "Close actions", kind: "separator" },
          {
            label: "Close",
            icon: Cancel01Icon,
            select: () => closeTab(tab.id),
          },
        );
    }
    if (tab.kind === "editor" && isWebArtifactPath(tab.path)) {
      actions.push({
        label: "Open in Browser",
        icon: Globe02Icon,
        select: () =>
          openTab({ kind: "browser", url: pathToFileUrl(tab.path) }),
      });
    }
    actions.push(
      {
        label: "Close tabs to the right",
        icon: ArrowRight01Icon,
        disabled: index >= props.tabs.length - 1,
        select: () => props.onClose({ kind: "tabsToRight", anchorId: tab.id }),
      },
      {
        label: "Close other tabs",
        icon: CancelCircleIcon,
        disabled: props.tabs.length <= 1,
        select: () => props.onClose({ kind: "otherTabs", anchorId: tab.id }),
      },
    );
    const currentGroup = groupOf(tab.id);
    if (currentGroup) {
      actions.push(
        { label: "Tab group", kind: "separator" },
        {
          label: "Ungroup tab",
          select: () =>
            void workspaceAction({ kind: "ungroupTab", tabId: tab.id }),
        },
        {
          label: "Equalize group layout",
          select: () =>
            void workspaceAction({
              kind: "resetTabGroupLayout",
              groupId: currentGroup.id,
            }),
        },
        {
          label: "Ungroup all",
          select: () =>
            void workspaceAction({
              kind: "ungroupAll",
              groupId: currentGroup.id,
            }),
        },
      );
    } else if (props.groups !== undefined && props.tabs.length > 1) {
      const neighbor = props.tabs[index + 1] ?? props.tabs[index - 1];
      const neighborGroup = neighbor ? groupOf(neighbor.id) : undefined;
      const canGroupNeighbor =
        neighbor &&
        (!neighborGroup || neighborGroup.tabIds.length < MAX_TAB_GROUP_SIZE);
      const joinable = props.groups.filter(
        (group) => group.tabIds.length < MAX_TAB_GROUP_SIZE,
      );
      if (canGroupNeighbor || joinable.length > 0) {
        actions.push({ label: "Tab group", kind: "separator" });
      }
      if (canGroupNeighbor) {
        actions.push({
          label: `Group with ${tabLabel(neighbor)}`,
          select: () =>
            void workspaceAction({
              kind: "groupTabs",
              tabId: tab.id,
              targetTabId: neighbor.id,
            }),
        });
      }
      for (const group of joinable) {
        actions.push({
          label: `Add to ${group.name}`,
          select: () =>
            void workspaceAction({
              kind: "addTabToGroup",
              tabId: tab.id,
              groupId: group.id,
            }),
        });
      }
    }
    return actions;
  }
  function groupActionsFor(group: TabGroup_Serialize): MenuAction[] {
    return [
      {
        label: "Rename group",
        icon: PencilEdit02Icon,
        select: () => setEditingGroup(group.id),
      },
      {
        label: group.collapsed ? "Expand group" : "Collapse group",
        select: () =>
          void workspaceAction({
            kind: "toggleTabGroupCollapsed",
            groupId: group.id,
          }),
      },
      {
        label: "Equalize layout",
        select: () =>
          void workspaceAction({
            kind: "resetTabGroupLayout",
            groupId: group.id,
          }),
      },
      { label: "Group actions", kind: "separator" },
      {
        label: "Ungroup all",
        icon: CancelCircleIcon,
        select: () =>
          void workspaceAction({
            kind: "ungroupAll",
            groupId: group.id,
          }),
      },
    ];
  }
  function editorLanguages(tab: Tab_Serialize): MenuAction[] {
    if (tab.kind !== "editor") return [];
    const choose = (language: string | null) => {
      void workspaceAction({
        kind: "setOverrideLanguage",
        tabId: tab.id,
        language,
      });
    };
    return [
      {
        id: "auto",
        label: "Auto Detect",
        file: tab.title,
        detail: `Mode: ${resolveDisplayName(tab.title)}`,
        checked: !tab.overrideLanguage,
        kind: "radio",
        select: () => choose(null),
      },
      {
        id: "language-toggle",
        label: allLanguages() ? "↑ Fewer languages" : "↓ All languages",
        keepOpen: true,
        class: "text-primary/60 hover:text-primary",
        select: () => setAllLanguages((previous) => !previous),
      },
      { label: "Available languages", kind: "separator" },
      ...(allLanguages() ? ALL_LANGUAGES : EXPOSED_LANGUAGES).map(
        ({ ext, name }) => ({
          id: ext,
          label: name,
          file: `dummy.${ext}`,
          checked: tab.overrideLanguage === ext,
          kind: "radio" as const,
          select: () => choose(ext),
        }),
      ),
    ];
  }
  const newActions = (): MenuAction[] => [
    {
      label: "Terminal",
      shortcut: props.shortcut?.("tab.new"),
      icon: ComputerTerminal02Icon,
      select: () =>
        openTab({ kind: "terminal", blocks: false, private: false }),
    },
    {
      label: "Blocks",
      shortcut: props.shortcut?.("tab.newBlock"),
      icon: ComputerTerminal02Icon,
      select: () => openTab({ kind: "terminal", blocks: true, private: false }),
    },
    {
      label: "Agents",
      icon: AiBrowserIcon,
      endIcon: ArrowRight01Icon,
      disabled: !props.onLaunchAgents,
      select: () =>
        props.onLaunchAgents?.(() => {
          if (newTabButton.isConnected) openNewTabMenu(newTabButton);
        }, newTabButton),
    },
    {
      label: "Privacy",
      shortcut: props.shortcut?.("tab.newPrivate"),
      icon: IncognitoIcon,
      select: () => openTab({ kind: "terminal", blocks: false, private: true }),
    },
    {
      label: "Editor",
      shortcut: props.shortcut?.("tab.newEditor"),
      icon: PencilEdit02Icon,
      disabled: !props.onNewEditor,
      select: () => props.onNewEditor?.(),
    },
    {
      label: "Browser",
      shortcut: props.shortcut?.("tab.newPreview"),
      icon: Globe02Icon,
      select: () => openTab({ kind: "browser", url: "" }),
    },
    {
      label: "Git Graph",
      icon: GitBranchIcon,
      disabled: !props.onNewGitGraph,
      select: () => props.onNewGitGraph?.(),
    },
  ];
  const showGap = (gap: number) => {
    const target = drop();
    if (target?.gap !== gap) return false;
    const index = props.tabs.findIndex((tab) => tab.id === target.id);
    return gap !== index && gap !== index + 1;
  };

  return (
    <div
      ref={scroll}
      data-tauri-drag-region
      class="min-w-0 shrink overflow-x-auto [-ms-overflow-style:none] [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
    >
      <div class="flex w-max items-center gap-0.5">
        <div
          ref={list}
          role="tablist"
          aria-label="Workspace tabs"
          class="relative inline-flex h-7 w-max items-center gap-0.5 p-0"
        >
          <span
            aria-hidden="true"
            class="pointer-events-none absolute left-0 top-1/2 h-7 rounded-md bg-foreground/[0.07] shadow-sm ring-1 ring-inset ring-foreground/[0.05]"
            style={
              pill()
                ? {
                    width: `${pill()?.width}px`,
                    transform: `translate(${pill()?.left}px, -50%)`,
                    "transition-property": pillReady()
                      ? "transform, width"
                      : "none",
                    "transition-duration": "var(--dur-base)",
                    "transition-timing-function": "var(--ease-premium)",
                  }
                : { opacity: 0 }
            }
          />
          <For each={props.tabs} keyed={(tab) => tab.id}>
            {(tab, index) => {
              const active = () => tab().id === props.activeId;
              const memberGroup = () => groupOf(tab().id);
              const startingGroup = () => groupStartByTab().get(tab().id);
              const accentRing = () => {
                const g = memberGroup();
                return g ? groupRingClass(g.color) : undefined;
              };
              const isDropHighlight = () => {
                const currentMerge = mergeTarget();
                if (
                  currentMerge?.kind === "tab" &&
                  currentMerge.tabId === tab().id
                )
                  return true;
                return props.fileDropSlot?.tabId === tab().id;
              };
              const canClose = () =>
                props.tabs.length > 1 || tab().kind === "git-history";
              const preview = () => {
                const item = tab();
                return (
                  (item.kind === "editor" || item.kind === "git-diff") &&
                  item.preview
                );
              };
              const dirty = () => {
                const item = tab();
                return item.kind === "editor" && item.dirty;
              };
              return (
                <>
                  <Show when={startingGroup()}>
                    {(group) => {
                      const pillClass = () => groupPillClass(group().color);
                      const pillDot = () => groupDotClass(group().color);
                      const pillHighlight = () => {
                        const target = mergeTarget();
                        return (
                          (target?.kind === "group" &&
                            target.groupId === group().id) ||
                          props.fileDropSlot?.groupId === group().id
                        );
                      };
                      const groupHasActive = () =>
                        props.activeId !== null &&
                        group().tabIds.includes(props.activeId);
                      return (
                        <Show
                          when={editingGroup() === group().id}
                          fallback={
                            <button
                              type="button"
                              data-group-pill={group().id}
                              aria-label={`Tab group ${group().name} (${group().tabIds.length})`}
                              title={`${group().name} (${group().tabIds.length}/${MAX_TAB_GROUP_SIZE}) - click to ${group().collapsed ? "expand" : "collapse"}, double-click to rename`}
                              onClick={() => {
                                if (group().collapsed && !groupHasActive()) {
                                  const firstId = group().tabIds[0];
                                  if (firstId !== undefined) activate(firstId);
                                }
                                void workspaceAction({
                                  kind: "toggleTabGroupCollapsed",
                                  groupId: group().id,
                                });
                              }}
                              onDblClick={(event) => {
                                event.stopPropagation();
                                setEditingGroup(group().id);
                              }}
                              onContextMenu={(event) => {
                                event.preventDefault();
                                event.stopPropagation();
                                const usePointer =
                                  event.clientX !== 0 || event.clientY !== 0;
                                openTabContext(
                                  event.currentTarget,
                                  () => groupActionsFor(group()),
                                  usePointer
                                    ? { x: event.clientX, y: event.clientY }
                                    : undefined,
                                );
                              }}
                              class={[
                                "ms-1 flex h-6 shrink-0 items-center gap-1.5 rounded-md border px-2 text-[11px] font-medium transition-colors",
                                pillClass(),
                                groupHasActive()
                                  ? "text-foreground"
                                  : "text-muted-foreground hover:text-foreground",
                                pillHighlight() && "ring-2 ring-primary",
                              ]}
                            >
                              <span
                                aria-hidden="true"
                                class={[
                                  "size-2 shrink-0 rounded-full",
                                  pillDot(),
                                ]}
                              />
                              <span class="max-w-24 truncate">
                                {group().name}
                              </span>
                              <span class="rounded bg-background/50 px-1 text-[10px] tabular-nums opacity-75">
                                {group().tabIds.length}
                              </span>
                            </button>
                          }
                        >
                          <div class="ms-1 flex h-6 items-center gap-1.5 rounded-md bg-accent px-2 text-xs text-foreground">
                            <span
                              aria-hidden="true"
                              class={[
                                "size-2 shrink-0 rounded-full",
                                pillDot(),
                              ]}
                            />
                            <InlineRename
                              initial={group().name}
                              label="Rename tab group"
                              class="w-24"
                              onCommit={(name) => {
                                if (name.trim()) {
                                  void workspaceAction({
                                    kind: "renameTabGroup",
                                    groupId: group().id,
                                    name,
                                  });
                                }
                                setEditingGroup(undefined);
                              }}
                              onCancel={() => setEditingGroup(undefined)}
                            />
                          </div>
                        </Show>
                      );
                    }}
                  </Show>
                  <Show when={!memberGroup()?.collapsed}>
                    <Show when={showGap(index())}>
                      <DropIndicator />
                    </Show>
                    <div
                      role="presentation"
                      data-tab-id={tab().id}
                      data-tab-active={active() ? "true" : undefined}
                      data-tab-group={memberGroup()?.id}
                      class={[
                        "group relative z-[1] flex h-7 shrink-0 items-center rounded-md text-xs transition-colors",
                        active()
                          ? "text-foreground"
                          : "text-muted-foreground hover:text-foreground/80",
                        accentRing() && `border-b-2 ${accentRing()}`,
                        isDropHighlight() &&
                          "bg-primary/15 ring-2 ring-primary",
                        drop()?.id === tab().id && "opacity-50",
                        entered() &&
                          !entered()?.has(tab().id) &&
                          "terax-tab-in",
                      ]}
                    >
                      <Show
                        when={editing() === tab().id}
                        fallback={
                          <>
                            <Show when={tab().kind === "editor"}>
                              <button
                                type="button"
                                aria-label="Editor language"
                                aria-haspopup="menu"
                                aria-expanded={
                                  menuTrigger()?.dataset.tabLanguage ===
                                  String(tab().id)
                                    ? "true"
                                    : "false"
                                }
                                aria-controls={
                                  menuTrigger()?.dataset.tabLanguage ===
                                  String(tab().id)
                                    ? menuId
                                    : undefined
                                }
                                data-tab-language={tab().id}
                                class="ms-2 flex shrink-0 items-center rounded-sm hover:ring-1 hover:ring-primary/30"
                                onClick={(event) => {
                                  openEditorLanguages(event.currentTarget, () =>
                                    editorLanguages(tab()),
                                  );
                                }}
                                onKeyDown={(event) => {
                                  if (
                                    event.key !== "ArrowDown" &&
                                    event.key !== "ArrowUp"
                                  )
                                    return;
                                  event.preventDefault();
                                  openEditorLanguages(
                                    event.currentTarget,
                                    () => editorLanguages(tab()),
                                    event.key === "ArrowUp" ? "last" : "first",
                                  );
                                }}
                              >
                                <TabIcon tab={tab()} agents={props.agents} />
                              </button>
                            </Show>
                            <button
                              type="button"
                              role="tab"
                              aria-selected={active() ? "true" : "false"}
                              tabindex={
                                active() ||
                                (props.activeId === null && index() === 0)
                                  ? 0
                                  : -1
                              }
                              onPointerDown={(event) =>
                                startDrag(event, tab().id)
                              }
                              onPointerMove={move}
                              onPointerUp={finishDrag}
                              onPointerCancel={(event) =>
                                endDrag(event.pointerId)
                              }
                              onLostPointerCapture={(event) =>
                                endDrag(event.pointerId)
                              }
                              onMouseDown={(event) => {
                                if (event.button <= 1) event.preventDefault();
                                // Some webviews never send auxclick for a middle press.
                                if (event.button === 1 && canClose())
                                  closeTab(tab().id);
                              }}
                              onClick={(event) => {
                                if (event.detail === 0) activate(tab().id);
                              }}
                              onDblClick={() => {
                                if (preview())
                                  void workspaceAction({
                                    kind: "pinTab",
                                    tabId: tab().id,
                                  });
                              }}
                              onContextMenu={(event) => {
                                event.preventDefault();
                                const usePointer =
                                  event.clientX !== 0 || event.clientY !== 0;
                                openTabContext(
                                  event.currentTarget,
                                  () => actionsFor(tab()),
                                  usePointer
                                    ? { x: event.clientX, y: event.clientY }
                                    : undefined,
                                );
                              }}
                              onKeyDown={(event) => {
                                if (
                                  event.key === "ContextMenu" ||
                                  (event.key === "F10" && event.shiftKey)
                                ) {
                                  event.preventDefault();
                                  openTabContext(event.currentTarget, () =>
                                    actionsFor(tab()),
                                  );
                                } else focusRelative(event, tab().id);
                              }}
                              class={[
                                "flex h-full min-w-0 items-center gap-1.5 rounded-md py-1 font-medium whitespace-nowrap outline-none focus-visible:ring-2 focus-visible:ring-ring/50",
                                props.compact
                                  ? "max-w-48 px-1.5"
                                  : canClose()
                                    ? "max-w-80 ps-2 pe-1"
                                    : "max-w-80 px-2",
                                tab().kind === "editor" && "ps-1.5",
                              ]}
                            >
                              <Show when={tab().kind !== "editor"}>
                                <TabIcon tab={tab()} agents={props.agents} />
                              </Show>
                              <span
                                class={[
                                  "truncate",
                                  preview() && "italic",
                                  (tab().kind === "editor" ||
                                    tab().kind === "markdown") &&
                                    (() => {
                                      const code = props.gitStatus?.(tab());
                                      return code ? GIT_TEXT[code] : undefined;
                                    })(),
                                ]}
                              >
                                {tabLabel(tab())}
                              </span>
                              <Show when={dirty()}>
                                <span
                                  role="img"
                                  aria-label="Unsaved changes"
                                  class="size-1.5 shrink-0 rounded-full bg-foreground/70"
                                />
                              </Show>
                            </button>
                            <Show when={canClose()}>
                              <button
                                type="button"
                                tabindex={-1}
                                aria-label="Close tab"
                                class="mr-1 rounded p-0.5 opacity-0 transition-opacity hover:bg-accent hover:opacity-100 group-hover:opacity-60 group-focus-within:opacity-60"
                                onClick={() => closeTab(tab().id)}
                              >
                                <Icon
                                  icon={Cancel01Icon}
                                  size={11}
                                  strokeWidth={2}
                                />
                              </button>
                            </Show>
                          </>
                        }
                      >
                        <div class="flex h-7 items-center gap-1.5 rounded-md bg-accent px-2 text-foreground">
                          <TabIcon tab={tab()} agents={props.agents} />
                          <InlineRename
                            initial={tabLabel(tab())}
                            label="Rename tab"
                            class="w-28"
                            onCommit={(title) => {
                              void workspaceAction({
                                kind: "renameTab",
                                tabId: tab().id,
                                title,
                              });
                              setEditing(undefined);
                            }}
                            onCancel={() => setEditing(undefined)}
                          />
                        </div>
                      </Show>
                    </div>
                  </Show>
                </>
              );
            }}
          </For>
          <Show when={showGap(props.tabs.length)}>
            <DropIndicator />
          </Show>
        </div>
        <button
          type="button"
          ref={newTabButton}
          title="New tab"
          aria-label="New tab"
          aria-haspopup="menu"
          disabled={props.spaceId === null}
          class="ml-1 flex size-6 shrink-0 items-center justify-center rounded-full bg-foreground/[0.06] text-muted-foreground ring-1 ring-inset ring-foreground/[0.04] hover:bg-foreground/[0.12] hover:text-foreground"
          aria-expanded={newTabMenuOpen() ? "true" : "false"}
          aria-controls={newTabMenuOpen() ? menuId : undefined}
          onClick={(event) => openNewTabMenu(event.currentTarget)}
          onKeyDown={(event) => {
            if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
            event.preventDefault();
            openNewTabMenu(
              event.currentTarget,
              event.key === "ArrowUp" ? "last" : "first",
            );
          }}
        >
          <Icon icon={PlusSignIcon} size={14} strokeWidth={2} />
        </button>
      </div>
      <MenuPopup
        id={menuId}
        anchor={menuOpen() ? popup()?.anchor : undefined}
        class={popup()?.class}
        onClose={() => setMenuOpen(false)}
        onExit={() => setPopup(undefined)}
      >
        {() => (
          <MenuActions
            actions={() => popup()?.actions() ?? []}
            itemClass={popup()?.itemClass}
          />
        )}
      </MenuPopup>
    </div>
  );
}

function DropIndicator() {
  return (
    <span
      aria-hidden="true"
      class="pointer-events-none z-10 h-5 w-0.5 shrink-0 rounded-full bg-primary"
    />
  );
}
