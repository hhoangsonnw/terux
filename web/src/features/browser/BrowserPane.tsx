import {
  type BrowserAdblockStatus_Serialize,
  type BrowserBounds,
  type BrowserFindResult,
  type BrowserStateSnapshot_Serialize,
  commands as browserCommands,
  type SavedBrowserLogin,
} from "@/core/browserBindings";
import { commands, type WorkspaceEnv } from "@/core/commands";
import { watchPreviewFile } from "@/core/watchPreviewFile";
import { fileUrlToPath } from "@/features/browser/lib/artifact";
import { createOverlayOccluded } from "@/features/browser/lib/overlayWatch";
import type { PaneCapabilities } from "@/features/panes";
import { Button } from "@/ui/button";
import { Icon } from "@/ui/Icon";
import { Input } from "@/ui/input";
import {
  ArrowDown01Icon,
  ArrowUp01Icon,
  Cancel01Icon,
  Globe02Icon,
  Key01Icon,
  LinkSquare02Icon,
} from "@hugeicons/core-free-icons";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Loading,
  lazy,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { BrowserAddressBar } from "./BrowserAddressBar";
import { BrowserTabStrip } from "./BrowserTabStrip";

const BrowserCredentialsDialog = lazy(
  () => import("./BrowserCredentialsDialog"),
  { export: "BrowserCredentialsDialog" },
);

const BROWSER_STATE_EVENT = "terax:browser-state";
const BROWSER_SUBTAB_OPENED_EVENT = "terax:browser-subtab-opened";
const BROWSER_SUBTAB_CLOSED_EVENT = "terax:browser-subtab-closed";
const BROWSER_SUBTAB_SLEEP_PREVIEW_EVENT = "terax:browser-subtab-sleep-preview";
const BROWSER_SHORTCUT_EVENT = "terax:browser-shortcut";
const BROWSER_SAVE_LOGIN_EVENT = "terax:browser-save-login-prompt";
const BROWSER_DOWNLOAD_EVENT = "terax:browser-download";

type SaveLoginPromptPayload = {
  tabId: number;
  subTabId: number;
  origin: string;
  username: string;
};

type SubTabOpenedPayload = {
  tabId: number;
  subTabId: number;
  openerSubTabId: number;
  url: string;
  title: string;
  nativeAttached: boolean;
  snapshot: BrowserStateSnapshot_Serialize | null;
};

type SubTabClosedPayload = {
  tabId: number;
  subTabId: number;
};

type SubTabSleepPreviewPayload = {
  tabId: number;
  subTabId: number;
  preview: string | null;
};

type DownloadEventPayload = {
  id: string;
  tabId: number;
  subTabId: number;
  filename: string;
  path: string;
  status: string;
};

type ShortcutEventPayload = {
  tabId: number;
  subTabId: number;
  action: string;
};

type BrowserSubTab = {
  subTabId: number;
  openerSubTabId: number | null;
  snapshot: BrowserStateSnapshot_Serialize | null;
  pendingUrl: string | null;
  error: string | null;
  hasWebview: boolean;
  savePrompt: { origin: string; username: string } | null;
  sleepPreview?: string | null;
};

function formatOriginHost(origin: string): string {
  try {
    return new URL(origin).host;
  } catch {
    return origin;
  }
}

function resolveGoogleContinueUrl(rawUrl: string): string | null {
  try {
    const parsed = new URL(rawUrl);
    const cont = parsed.searchParams.get("continue");
    if (!cont) return null;
    const target = new URL(cont);
    if (target.protocol !== "http:" && target.protocol !== "https:")
      return null;
    const host = target.hostname.toLowerCase();
    if (
      host === "accounts.google.com" ||
      host === "accounts.youtube.com" ||
      host === "support.google.com"
    ) {
      return null;
    }
    return target.toString();
  } catch {
    return null;
  }
}

function parseUrlOriginHost(rawUrl: string): {
  origin: string | null;
  host: string | null;
} {
  try {
    const parsed = new URL(rawUrl);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return { origin: null, host: null };
    }
    return {
      origin: parsed.origin,
      host: parsed.hostname.toLowerCase().replace(/^\.+/, ""),
    };
  } catch {
    return { origin: null, host: null };
  }
}

function cookieMatchesHost(cookieDomain: string, pageHost: string): boolean {
  const dom = cookieDomain.trim().toLowerCase().replace(/^\.+/, "");
  if (!dom || !pageHost) return false;
  return pageHost === dom || pageHost.endsWith(`.${dom}`);
}

function readElementBounds(element: HTMLElement | undefined): BrowserBounds {
  if (!element) return { x: 0, y: 0, width: 0, height: 0 };
  const rect = element.getBoundingClientRect();
  return {
    x: Math.max(0, Math.round(rect.left)),
    y: Math.max(0, Math.round(rect.top)),
    width: Math.max(0, Math.round(rect.width)),
    height: Math.max(0, Math.round(rect.height)),
  };
}

export function BrowserPane(props: {
  tabId: number;
  url: string;
  visible: boolean;
  workspace: WorkspaceEnv | null;
  onStateChange(url: string, title: string | null): void;
  registerCapabilities?(capabilities: PaneCapabilities["browser"]): () => void;
}) {
  let viewport!: HTMLDivElement;
  let findInput!: HTMLInputElement;

  const native = isTauri();
  const occluded = createOverlayOccluded();

  const initialSubTabId = 1;
  let nextLocalSubTabId = 2;

  const initialTab: BrowserSubTab = {
    subTabId: initialSubTabId,
    openerSubTabId: null,
    snapshot: null,
    pendingUrl: untrack(() => props.url) || null,
    error: null,
    hasWebview: false,
    savePrompt: null,
  };
  let liveSubTabs: BrowserSubTab[] = [initialTab];
  let liveActiveSubTabId = initialSubTabId;

  const [subTabs, setSubTabs] = createSignal<BrowserSubTab[]>(liveSubTabs);
  const [activeSubTabId, setActiveSubTabId] =
    createSignal<number>(initialSubTabId);
  const [findOpen, setFindOpen] = createSignal(false);
  const [findQuery, setFindQuery] = createSignal("");
  const [findResult, setFindResult] = createSignal<BrowserFindResult | null>(
    null,
  );
  const [credentialsOpen, setCredentialsOpen] = createSignal(false);
  const [dialogPreferSaved, setDialogPreferSaved] = createSignal(false);
  const [dialogDetectKind, setDialogDetectKind] = createSignal<
    "logins" | "cookies"
  >("logins");
  const [dialogDetectFilter, setDialogDetectFilter] = createSignal("");
  const [savedLogins, setSavedLogins] = createSignal<SavedBrowserLogin[]>([]);
  const [dismissedGoogleAuth, setDismissedGoogleAuth] = createSignal(false);
  const [dismissedAutofillOrigin, setDismissedAutofillOrigin] = createSignal<
    string | null
  >(null);
  const [downloads, setDownloads] = createSignal<DownloadEventPayload[]>([]);
  const [snapshotBackdrop, setSnapshotBackdrop] = createSignal<string | null>(
    null,
  );
  const [adblockStatus, setAdblockStatus] =
    createSignal<BrowserAdblockStatus_Serialize>({
      enabled: true,
      sitePaused: false,
      siteHost: null,
      ruleCount: 0,
    });

  const activeSubTab = createMemo(
    () =>
      subTabs().find((tab) => tab.subTabId === activeSubTabId()) ??
      subTabs()[0],
  );
  const snapshot = createMemo(() => activeSubTab()?.snapshot ?? null);
  const error = createMemo(() => activeSubTab()?.error ?? null);
  const hasWebview = createMemo(() => activeSubTab()?.hasWebview ?? false);
  const savePrompt = createMemo(() => activeSubTab()?.savePrompt ?? null);
  const tabSummaries = createMemo(() =>
    subTabs().map((tab) => ({
      subTabId: tab.subTabId,
      url: tab.snapshot?.url ?? tab.pendingUrl ?? "",
      title: tab.snapshot?.title ?? "",
      favicon: tab.snapshot?.favicon ?? null,
      loading: tab.snapshot?.loading ?? false,
      sleeping: tab.snapshot?.sleeping ?? false,
    })),
  );

  const liveUrl = createMemo(() => {
    const active = activeSubTab();
    if (!active) return props.url;
    if (active.snapshot) return active.snapshot.url;
    if (active.pendingUrl !== null) return active.pendingUrl;
    return active.subTabId === initialSubTabId ? props.url : "";
  });
  const urlMeta = createMemo(() => parseUrlOriginHost(liveUrl()));
  const currentOrigin = createMemo(() => urlMeta().origin);
  const currentHost = createMemo(() => urlMeta().host);
  const matchingLogins = createMemo(() => {
    const origin = currentOrigin();
    if (!origin) return [];
    return savedLogins().filter((item) => item.origin === origin);
  });
  const savedLoginCount = createMemo(() => matchingLogins().length);
  const loading = createMemo(() => snapshot()?.loading ?? false);
  const canGoBack = createMemo(() => snapshot()?.canGoBack ?? false);
  const canGoForward = createMemo(() => snapshot()?.canGoForward ?? false);
  const favicon = createMemo(() => snapshot()?.favicon ?? null);
  const devtoolsOpen = createMemo(() => snapshot()?.devtoolsOpen ?? false);
  const zoom = createMemo(() => snapshot()?.zoom ?? 1);
  const hasPasswordField = createMemo(
    () => snapshot()?.hasPasswordField ?? false,
  );
  const hasTarget = createMemo(() => Boolean(liveUrl()) || hasWebview());
  const artifactPath = createMemo(
    () => snapshot()?.artifactPath ?? fileUrlToPath(liveUrl()),
  );
  const isGoogleAuthPage = createMemo(() => {
    const host = currentHost();
    return host === "accounts.google.com" || host === "accounts.youtube.com";
  });
  const isCookieMismatchPage = createMemo(() => {
    const u = liveUrl();
    const host = currentHost();
    return (
      u.includes("CookieMismatch") ||
      (host === "support.google.com" && u.includes("/accounts/answer/32050"))
    );
  });
  const showGoogleAuthBanner = createMemo(
    () =>
      (isGoogleAuthPage() || isCookieMismatchPage()) && !dismissedGoogleAuth(),
  );
  const showAutofillBanner = createMemo(() => {
    const origin = currentOrigin();
    return (
      Boolean(origin) &&
      hasPasswordField() &&
      matchingLogins().length > 0 &&
      dismissedAutofillOrigin() !== origin &&
      !savePrompt()
    );
  });
  const effectiveOccluded = createMemo(() => occluded() || credentialsOpen());
  const nativeVisible = createMemo(
    () => props.visible && !effectiveOccluded() && hasTarget(),
  );

  function refreshSavedLogins() {
    if (!native) return;
    void browserCommands
      .browserSavedLogins()
      .then((list) => setSavedLogins(list))
      .catch(() => {});
  }

  let lastSyncedUrl = "";
  let lastSyncedTitle = "";
  let lastBoundsKey = "";
  const createdWebviews = new Set<number>();
  const liveSubTabIds = new Set<number>([initialSubTabId]);
  const openGenerationBySubTab = new Map<number, number>();
  let findGeneration = 0;
  let wasOccluded = false;
  let occludeGeneration = 0;
  let focusAddressInput: (() => void) | undefined;

  function commitSubTabs(updater: (prev: BrowserSubTab[]) => BrowserSubTab[]) {
    liveSubTabs = updater(liveSubTabs);
    setSubTabs(liveSubTabs);
  }

  function commitActiveSubTabId(nextId: number) {
    liveActiveSubTabId = nextId;
    setActiveSubTabId(nextId);
  }

  function updateSubTab(
    targetSubTabId: number,
    updater: (tab: BrowserSubTab) => BrowserSubTab,
  ) {
    commitSubTabs((prev) =>
      prev.map((tab) => (tab.subTabId === targetSubTabId ? updater(tab) : tab)),
    );
  }

  function syncWorkspaceTabState(url: string, title: string | null) {
    const resolvedTitle = title ?? "";
    if (url !== lastSyncedUrl || resolvedTitle !== lastSyncedTitle) {
      lastSyncedUrl = url;
      lastSyncedTitle = resolvedTitle;
      props.onStateChange(url, title);
    }
  }

  function applySnapshot(next: BrowserStateSnapshot_Serialize) {
    createdWebviews.add(next.subTabId);
    updateSubTab(next.subTabId, (tab) => ({
      ...tab,
      snapshot: next,
      error: null,
      hasWebview: true,
      sleepPreview:
        !next.sleeping && !next.loading ? null : (tab.sleepPreview ?? null),
    }));
    if (next.subTabId === liveActiveSubTabId) {
      syncWorkspaceTabState(next.url, next.title || null);
    }
  }

  function applyZoom(nextZoom: number) {
    const subId = liveActiveSubTabId;
    if (!native || !createdWebviews.has(subId)) {
      return;
    }
    const target = Math.max(0.5, Math.min(3, Math.round(nextZoom * 100) / 100));
    void browserCommands
      .browserSetZoom(props.tabId, subId, target)
      .then((applied) => {
        const value = applied ?? target;
        updateSubTab(subId, (tab) =>
          tab.snapshot
            ? { ...tab, snapshot: { ...tab.snapshot, zoom: value } }
            : tab,
        );
      })
      .catch(() => {});
  }

  function openCredentials(options?: {
    preferSaved?: boolean;
    detectKind?: "logins" | "cookies";
    detectFilter?: string;
  }) {
    setDialogPreferSaved(options?.preferSaved ?? savedLoginCount() > 0);
    setDialogDetectKind(options?.detectKind ?? "logins");
    setDialogDetectFilter(options?.detectFilter ?? "");
    setCredentialsOpen(true);
  }

  function hideSubTabWebview(targetSubTabId: number) {
    if (!native || !createdWebviews.has(targetSubTabId)) return;
    const bounds = readElementBounds(viewport);
    void browserCommands
      .browserSetBounds(props.tabId, targetSubTabId, bounds, false, false)
      .catch(() => {});
  }

  function syncBoundsNow(
    show: boolean,
    subId = liveActiveSubTabId,
    isOccluded = false,
  ) {
    const bounds = readElementBounds(viewport);
    const effectiveShow =
      show && (bounds.width ?? 0) >= 1 && (bounds.height ?? 0) >= 1;
    const effectiveOccludedFlag = !effectiveShow && isOccluded;
    const key = `${subId}:${bounds.x},${bounds.y},${bounds.width},${bounds.height},${effectiveShow},${effectiveOccludedFlag}`;
    if (key === lastBoundsKey) return;
    lastBoundsKey = key;
    void browserCommands
      .browserSetBounds(
        props.tabId,
        subId,
        bounds,
        effectiveShow,
        effectiveOccludedFlag,
      )
      .catch(() => {});
  }

  function syncBounds(targetSubId?: number) {
    const subId = targetSubId ?? liveActiveSubTabId;
    if (!native || !createdWebviews.has(subId)) {
      return;
    }
    const isOccluded = untrack(effectiveOccluded);
    const targetTab = liveSubTabs.find((t) => t.subTabId === subId);
    const tabHasTarget =
      Boolean(
        targetTab?.snapshot?.url ??
          targetTab?.pendingUrl ??
          (subId === initialSubTabId ? props.url : ""),
      ) || createdWebviews.has(subId);
    const tabVisible = untrack(() => props.visible) && tabHasTarget;
    if (isOccluded && !wasOccluded && tabVisible) {
      wasOccluded = true;
      const gen = ++occludeGeneration;
      const capture = browserCommands
        .browserCaptureSnapshot(props.tabId, subId)
        .catch(() => null);
      const timeout = new Promise<null>((resolve) =>
        setTimeout(() => resolve(null), 45),
      );
      void Promise.race([capture, timeout]).then((dataUrl) => {
        if (gen !== occludeGeneration) return;
        if (dataUrl) setSnapshotBackdrop(dataUrl);
        const stillTabVisible =
          untrack(() => props.visible) &&
          tabHasTarget &&
          liveActiveSubTabId === subId;
        syncBoundsNow(false, subId, stillTabVisible);
      });
      return;
    }
    if (!isOccluded && wasOccluded) {
      wasOccluded = false;
      ++occludeGeneration;
      setSnapshotBackdrop(null);
    }
    syncBoundsNow(tabVisible && !isOccluded, subId, tabVisible && isOccluded);
  }

  function resetFindBarUi() {
    ++findGeneration;
    setFindOpen(false);
    setFindQuery("");
    setFindResult(null);
  }

  function selectSubTab(nextId: number) {
    const prevId = liveActiveSubTabId;
    if (nextId === prevId) return;
    const nextTab = liveSubTabs.find((t) => t.subTabId === nextId);
    if (!nextTab) return;

    if (untrack(findOpen)) {
      closeFindBar();
    } else {
      resetFindBarUi();
    }
    hideSubTabWebview(prevId);
    lastBoundsKey = "";
    commitActiveSubTabId(nextId);

    const nextUrl = nextTab.snapshot?.url ?? nextTab.pendingUrl ?? "";
    const nextTitle = nextTab.snapshot?.title || null;
    syncWorkspaceTabState(nextUrl, nextTitle);

    if (nextTab.hasWebview || createdWebviews.has(nextId)) {
      queueMicrotask(() => syncBounds(nextId));
    } else if (!nextUrl) {
      queueMicrotask(() => focusAddressInput?.());
    }
  }

  function createNewSubTab() {
    const prevId = liveActiveSubTabId;
    const subTabId = nextLocalSubTabId++;
    liveSubTabIds.add(subTabId);
    hideSubTabWebview(prevId);
    resetFindBarUi();
    lastBoundsKey = "";
    const blankTab: BrowserSubTab = {
      subTabId,
      openerSubTabId: prevId,
      snapshot: null,
      pendingUrl: null,
      error: null,
      hasWebview: false,
      savePrompt: null,
    };
    commitSubTabs((prev) => [...prev, blankTab]);
    commitActiveSubTabId(subTabId);
    syncWorkspaceTabState("", "New Tab");
    queueMicrotask(() => focusAddressInput?.());
  }

  function cycleSubTab(delta: -1 | 1) {
    const list = liveSubTabs;
    if (list.length <= 1) return;
    const currentIdx = list.findIndex(
      (tab) => tab.subTabId === liveActiveSubTabId,
    );
    const base = currentIdx >= 0 ? currentIdx : 0;
    const nextIdx = (base + delta + list.length) % list.length;
    const target = list[nextIdx];
    if (target) selectSubTab(target.subTabId);
  }

  function closeSubTab(targetId: number, fromBackendClose = false) {
    const list = liveSubTabs;
    const idx = list.findIndex((tab) => tab.subTabId === targetId);
    if (idx === -1) return;
    const target = list[idx];
    if (!target) return;

    if (list.length <= 1) {
      if (native) {
        void commands
          .workspaceClosePlan({ kind: "tab", tabId: props.tabId })
          .then((plan) => commands.workspaceClose(plan))
          .catch(() => {});
      }
      return;
    }

    const hadWebview = target.hasWebview || createdWebviews.has(targetId);
    liveSubTabIds.delete(targetId);
    createdWebviews.delete(targetId);
    if (native && !fromBackendClose && hadWebview) {
      void browserCommands
        .browserCloseSubtab(props.tabId, targetId)
        .catch(() => {});
    }

    const nextList = list.filter((tab) => tab.subTabId !== targetId);
    const wasActive = liveActiveSubTabId === targetId;

    if (!wasActive) {
      commitSubTabs(() => nextList);
      return;
    }

    resetFindBarUi();
    lastBoundsKey = "";
    const openerStillOpen =
      target.openerSubTabId !== null &&
      nextList.some((tab) => tab.subTabId === target.openerSubTabId);
    const fallbackTab =
      nextList[idx] ?? nextList[Math.max(0, idx - 1)] ?? nextList[0];
    const nextActiveId = openerStillOpen
      ? (target.openerSubTabId as number)
      : fallbackTab.subTabId;
    const nextActive = nextList.find((tab) => tab.subTabId === nextActiveId);

    commitSubTabs(() => nextList);
    commitActiveSubTabId(nextActiveId);
    if (nextActive) {
      const nextUrl = nextActive.snapshot?.url ?? nextActive.pendingUrl ?? "";
      const nextTitle = nextActive.snapshot?.title || null;
      syncWorkspaceTabState(nextUrl, nextTitle);
      if (nextActive.hasWebview || createdWebviews.has(nextActiveId)) {
        queueMicrotask(() => syncBounds(nextActiveId));
      } else if (!nextUrl) {
        queueMicrotask(() => focusAddressInput?.());
      }
    }
  }

  async function openTarget(
    targetUrl: string,
    targetSubTabId = liveActiveSubTabId,
  ) {
    if (!targetUrl) return;
    updateSubTab(targetSubTabId, (tab) => ({
      ...tab,
      pendingUrl: targetUrl,
      error: null,
    }));
    if (targetSubTabId === liveActiveSubTabId) {
      lastSyncedUrl = targetUrl;
    }
    if (!native) {
      if (targetSubTabId === liveActiveSubTabId) {
        props.onStateChange(targetUrl, null);
      }
      return;
    }
    const generation = (openGenerationBySubTab.get(targetSubTabId) ?? 0) + 1;
    openGenerationBySubTab.set(targetSubTabId, generation);
    const bounds = readElementBounds(viewport);
    const isTargetActive = () => liveActiveSubTabId === targetSubTabId;
    const show = untrack(
      () => props.visible && !effectiveOccluded() && isTargetActive(),
    );
    const localPath = fileUrlToPath(targetUrl);
    try {
      const next = localPath
        ? await browserCommands.browserOpenArtifact(
            props.tabId,
            targetSubTabId,
            localPath,
            bounds,
            show,
          )
        : await browserCommands.browserNavigate(
            props.tabId,
            targetSubTabId,
            targetUrl,
            bounds,
            show,
          );
      const stillOpen = liveSubTabIds.has(targetSubTabId);
      if (
        openGenerationBySubTab.get(targetSubTabId) !== generation ||
        !stillOpen
      ) {
        return;
      }
      applySnapshot(next);
      if (isTargetActive()) {
        syncBounds(targetSubTabId);
      } else {
        hideSubTabWebview(targetSubTabId);
      }
    } catch (reason) {
      if (openGenerationBySubTab.get(targetSubTabId) !== generation) return;
      updateSubTab(targetSubTabId, (tab) => ({
        ...tab,
        error: String(reason),
      }));
    }
  }

  function openFindBar() {
    if (!untrack(hasTarget)) return;
    setFindOpen(true);
    queueMicrotask(() => {
      findInput?.focus();
      findInput?.select();
    });
  }

  function closeFindBar() {
    const subId = liveActiveSubTabId;
    resetFindBarUi();
    if (native && createdWebviews.has(subId)) {
      void browserCommands.browserFindClear(props.tabId, subId).catch(() => {});
    }
  }

  function runFind(query: string, forward: boolean) {
    const subId = liveActiveSubTabId;
    if (!native || !createdWebviews.has(subId)) return;
    const gen = ++findGeneration;
    if (!query) {
      setFindResult(null);
      void browserCommands.browserFindClear(props.tabId, subId).catch(() => {});
      return;
    }
    void browserCommands
      .browserFind(props.tabId, subId, query, forward, false)
      .then((res) => {
        if (gen !== findGeneration) return;
        setFindResult(res);
      })
      .catch(() => {});
  }

  function handleShortcut(action: string) {
    const subId = liveActiveSubTabId;
    switch (action) {
      case "focusAddress":
        focusAddressInput?.();
        break;
      case "newSubTab":
        createNewSubTab();
        break;
      case "prevSubTab":
        cycleSubTab(-1);
        break;
      case "nextSubTab":
        cycleSubTab(1);
        break;
      case "reload":
        void browserCommands.browserReload(props.tabId, subId).catch(() => {});
        break;
      case "find":
        openFindBar();
        break;
      case "back":
        void browserCommands.browserBack(props.tabId, subId).catch(() => {});
        break;
      case "forward":
        void browserCommands.browserForward(props.tabId, subId).catch(() => {});
        break;
      case "zoomIn":
        applyZoom(untrack(zoom) + 0.1);
        break;
      case "zoomOut":
        applyZoom(untrack(zoom) - 0.1);
        break;
      case "zoomReset":
        applyZoom(1);
        break;
      case "closeTab":
        closeSubTab(subId);
        break;
      default:
        break;
    }
  }

  onSettled(() => {
    const releaseSearch = props.registerCapabilities?.({
      openSearch: openFindBar,
      search: {
        kind: "browser",
        focus: openFindBar,
        setQuery: (query) => {
          setFindQuery(query);
          if (query) runFind(query, true);
        },
        clearQuery: () => {
          setFindQuery("");
          if (native && createdWebviews.has(liveActiveSubTabId)) {
            void browserCommands
              .browserFindClear(props.tabId, liveActiveSubTabId)
              .catch(() => {});
          }
        },
        findNext: (query) => runFind(query, true),
        findPrevious: (query) => runFind(query, false),
      },
    });

    if (!native) return releaseSearch;

    let disposed = false;
    void browserCommands
      .browserSavedLogins()
      .then((list) => {
        if (!disposed) setSavedLogins(list);
      })
      .catch(() => {});
    void browserCommands
      .browserAdblockStatus(untrack(() => liveUrl()) || null)
      .then((status) => {
        if (!disposed) setAdblockStatus(status);
      })
      .catch(() => {});
    let stopStateListener: (() => void) | undefined;
    let stopSubTabOpenedListener: (() => void) | undefined;
    let stopSubTabClosedListener: (() => void) | undefined;
    let stopSleepPreviewListener: (() => void) | undefined;
    let stopShortcutListener: (() => void) | undefined;
    let stopSaveLoginListener: (() => void) | undefined;
    let stopDownloadListener: (() => void) | undefined;

    void listen<BrowserStateSnapshot_Serialize>(
      BROWSER_STATE_EVENT,
      ({ payload }) => {
        if (disposed || payload.tabId !== props.tabId) return;
        const exists =
          liveSubTabIds.has(payload.subTabId) ||
          untrack(subTabs).some((tab) => tab.subTabId === payload.subTabId);
        if (!exists) return;
        applySnapshot(payload);
      },
    )
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopStateListener = unlisten;
      })
      .catch(() => {});

    void listen<SubTabOpenedPayload>(
      BROWSER_SUBTAB_OPENED_EVENT,
      ({ payload }) => {
        if (disposed || payload.tabId !== props.tabId) return;
        if (liveSubTabs.some((tab) => tab.subTabId === payload.subTabId)) {
          selectSubTab(payload.subTabId);
          return;
        }
        const prevActiveId = liveActiveSubTabId;
        hideSubTabWebview(prevActiveId);
        resetFindBarUi();
        lastBoundsKey = "";

        if (payload.nativeAttached) {
          createdWebviews.add(payload.subTabId);
        }
        liveSubTabIds.add(payload.subTabId);
        const newTab: BrowserSubTab = {
          subTabId: payload.subTabId,
          openerSubTabId: payload.openerSubTabId,
          snapshot: payload.snapshot,
          pendingUrl: payload.url || null,
          error: null,
          hasWebview: payload.nativeAttached,
          savePrompt: null,
        };
        commitSubTabs((prev) => {
          const openerIdx = prev.findIndex(
            (t) => t.subTabId === payload.openerSubTabId,
          );
          if (openerIdx === -1) return [...prev, newTab];
          const copy = prev.slice();
          copy.splice(openerIdx + 1, 0, newTab);
          return copy;
        });
        commitActiveSubTabId(payload.subTabId);

        const nextUrl = payload.snapshot?.url ?? payload.url ?? "";
        const nextTitle = payload.snapshot?.title ?? (payload.title || null);
        syncWorkspaceTabState(nextUrl, nextTitle);

        if (payload.nativeAttached) {
          queueMicrotask(() => syncBounds(payload.subTabId));
        } else if (payload.url) {
          void openTarget(payload.url, payload.subTabId);
        } else {
          queueMicrotask(() => focusAddressInput?.());
        }
      },
    )
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopSubTabOpenedListener = unlisten;
      })
      .catch(() => {});

    void listen<SubTabClosedPayload>(
      BROWSER_SUBTAB_CLOSED_EVENT,
      ({ payload }) => {
        if (disposed || payload.tabId !== props.tabId) return;
        closeSubTab(payload.subTabId, true);
      },
    )
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopSubTabClosedListener = unlisten;
      })
      .catch(() => {});

    void listen<SubTabSleepPreviewPayload>(
      BROWSER_SUBTAB_SLEEP_PREVIEW_EVENT,
      ({ payload }) => {
        if (disposed || payload.tabId !== props.tabId) return;
        updateSubTab(payload.subTabId, (tab) => ({
          ...tab,
          sleepPreview: payload.preview,
        }));
      },
    )
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopSleepPreviewListener = unlisten;
      })
      .catch(() => {});

    void listen<ShortcutEventPayload>(BROWSER_SHORTCUT_EVENT, ({ payload }) => {
      if (disposed || payload.tabId !== props.tabId) return;
      handleShortcut(payload.action);
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopShortcutListener = unlisten;
      })
      .catch(() => {});

    void listen<SaveLoginPromptPayload>(
      BROWSER_SAVE_LOGIN_EVENT,
      ({ payload }) => {
        if (disposed || payload.tabId !== props.tabId) return;
        updateSubTab(payload.subTabId, (tab) => ({
          ...tab,
          savePrompt: { origin: payload.origin, username: payload.username },
        }));
      },
    )
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopSaveLoginListener = unlisten;
      })
      .catch(() => {});

    void listen<DownloadEventPayload>(BROWSER_DOWNLOAD_EVENT, ({ payload }) => {
      if (disposed || payload.tabId !== props.tabId) return;
      setDownloads((prev) => {
        const rest = prev.filter((item) => item.id !== payload.id);
        return [payload, ...rest].slice(0, 3);
      });
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopDownloadListener = unlisten;
      })
      .catch(() => {});

    let rafId: number | null = null;
    const scheduleSync = () => {
      if (rafId !== null) return;
      rafId = requestAnimationFrame(() => {
        rafId = null;
        syncBounds();
      });
    };

    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(scheduleSync)
        : null;
    if (observer && viewport) {
      observer.observe(viewport);
      if (viewport.parentElement) observer.observe(viewport.parentElement);
      const mainRegion = viewport.closest("main");
      if (mainRegion) observer.observe(mainRegion);
    }
    const groupCell = viewport?.closest("[data-group-cell]");
    const styleObserver =
      typeof MutationObserver !== "undefined" && groupCell
        ? new MutationObserver(scheduleSync)
        : null;
    if (styleObserver && groupCell) {
      styleObserver.observe(groupCell, {
        attributes: true,
        attributeFilter: ["style", "class"],
      });
    }
    window.addEventListener("resize", scheduleSync);
    window.addEventListener("transitionend", scheduleSync, true);

    return () => {
      releaseSearch?.();
      disposed = true;
      ++occludeGeneration;
      stopStateListener?.();
      stopSubTabOpenedListener?.();
      stopSubTabClosedListener?.();
      stopSleepPreviewListener?.();
      stopShortcutListener?.();
      stopSaveLoginListener?.();
      stopDownloadListener?.();
      observer?.disconnect();
      styleObserver?.disconnect();
      window.removeEventListener("resize", scheduleSync);
      window.removeEventListener("transitionend", scheduleSync, true);
      if (rafId !== null) cancelAnimationFrame(rafId);
      if (
        createdWebviews.size > 0 ||
        untrack(subTabs).some((tab) => tab.hasWebview)
      ) {
        void browserCommands.browserClose(props.tabId).catch(() => {});
      }
    };
  });

  createEffect(
    () => props.url,
    (nextUrl) => {
      if (!nextUrl || nextUrl === lastSyncedUrl) return;
      void openTarget(nextUrl, liveActiveSubTabId);
    },
  );

  createEffect(
    () => isGoogleAuthPage() || isCookieMismatchPage(),
    (isAuth) => {
      if (!isAuth) setDismissedGoogleAuth(false);
    },
  );

  createEffect(
    () => currentOrigin(),
    () => {
      setDismissedAutofillOrigin(null);
    },
  );

  createEffect(
    () =>
      [
        nativeVisible(),
        activeSubTabId(),
        findOpen(),
        showGoogleAuthBanner(),
        showAutofillBanner(),
        Boolean(savePrompt()),
        downloads().length > 0,
      ] as const,
    () => {
      queueMicrotask(() => syncBounds());
    },
  );

  createEffect(
    () => currentOrigin(),
    (origin) => {
      if (!native) return;
      void browserCommands
        .browserAdblockStatus(origin)
        .then((status) => setAdblockStatus(status))
        .catch(() => {});
    },
  );

  createEffect(
    () =>
      artifactPath() ? { path: artifactPath(), subId: activeSubTabId() } : null,
    (entry) => {
      if (!native || !entry?.path) return;
      return watchPreviewFile(
        entry.path,
        untrack(() => props.workspace),
        () => {},
        () => {
          void browserCommands
            .browserReload(props.tabId, entry.subId)
            .catch(() => {});
        },
      );
    },
  );

  return (
    <div
      class="flex h-full w-full flex-col overflow-hidden bg-background"
      style={{
        visibility: props.visible ? "visible" : "hidden",
        "pointer-events": props.visible ? "auto" : "none",
      }}
    >
      <BrowserTabStrip
        tabs={tabSummaries()}
        activeSubTabId={activeSubTabId()}
        onSelect={(subTabId) => selectSubTab(subTabId)}
        onClose={(subTabId) => closeSubTab(subTabId)}
        onNewTab={() => createNewSubTab()}
      />
      <BrowserAddressBar
        tabId={props.tabId}
        subTabId={activeSubTabId()}
        native={native}
        visible={props.visible}
        url={liveUrl()}
        loading={loading()}
        canGoBack={canGoBack()}
        canGoForward={canGoForward()}
        favicon={favicon()}
        devtoolsOpen={devtoolsOpen()}
        findOpen={findOpen()}
        hasTarget={hasTarget()}
        savedLoginCount={savedLoginCount()}
        zoom={zoom()}
        adblockEnabled={adblockStatus().enabled}
        adblockSitePaused={adblockStatus().sitePaused}
        adblockSiteHost={adblockStatus().siteHost}
        adblockRuleCount={adblockStatus().ruleCount}
        onNavigate={(nextUrl) =>
          void openTarget(nextUrl, untrack(activeSubTabId))
        }
        onBack={() =>
          void browserCommands
            .browserBack(props.tabId, untrack(activeSubTabId))
            .catch(() => {})
        }
        onForward={() =>
          void browserCommands
            .browserForward(props.tabId, untrack(activeSubTabId))
            .catch(() => {})
        }
        onReload={() =>
          void browserCommands
            .browserReload(props.tabId, untrack(activeSubTabId))
            .catch(() => {})
        }
        onStop={() =>
          void browserCommands
            .browserStop(props.tabId, untrack(activeSubTabId))
            .catch(() => {})
        }
        onToggleFind={() => (findOpen() ? closeFindBar() : openFindBar())}
        onResetZoom={() => applyZoom(1)}
        onRegisterAddressFocus={(fn) => {
          focusAddressInput = fn;
        }}
        onToggleDevtools={() => {
          const subId = untrack(activeSubTabId);
          void browserCommands
            .browserToggleDevtools(props.tabId, subId)
            .then((open) => {
              updateSubTab(subId, (tab) =>
                tab.snapshot
                  ? {
                      ...tab,
                      snapshot: { ...tab.snapshot, devtoolsOpen: open },
                    }
                  : tab,
              );
            })
            .catch(() => {});
        }}
        onOpenCredentials={() => openCredentials()}
        onSwitchTab={(targetTabId) =>
          void commands
            .workspaceCommand({ kind: "focusTab", tabId: targetTabId })
            .catch(() => {})
        }
        onToggleAdblock={() => {
          const subId = untrack(activeSubTabId);
          const next = !adblockStatus().enabled;
          void browserCommands
            .browserAdblockSetEnabled(next, liveUrl() || null)
            .then((status) => {
              setAdblockStatus(status);
              if (hasWebview()) {
                void browserCommands
                  .browserReload(props.tabId, subId)
                  .catch(() => {});
              }
            })
            .catch(() => {});
        }}
        onToggleAdblockSite={() => {
          const subId = untrack(activeSubTabId);
          const current = liveUrl();
          if (!current) return;
          void browserCommands
            .browserAdblockToggleSite(current)
            .then((status) => {
              setAdblockStatus(status);
              if (hasWebview()) {
                void browserCommands
                  .browserReload(props.tabId, subId)
                  .catch(() => {});
              }
            })
            .catch(() => {});
        }}
        onClearSiteData={(clearAll) => {
          const subId = untrack(activeSubTabId);
          const current = liveUrl();
          void browserCommands
            .browserClearSiteData(clearAll ? null : current || null, clearAll)
            .then(() => {
              if (!hasWebview()) return;
              if (isCookieMismatchPage()) {
                setDismissedGoogleAuth(false);
                void openTarget(
                  resolveGoogleContinueUrl(current) ??
                    "https://accounts.google.com/",
                  subId,
                );
              } else {
                void browserCommands
                  .browserReload(props.tabId, subId)
                  .catch(() => {});
              }
            })
            .catch(() => {});
        }}
      />
      <Show when={findOpen()}>
        <div class="flex h-8 shrink-0 items-center gap-1 border-b border-border/60 bg-card/30 px-2">
          <Input
            ref={findInput}
            value={findQuery()}
            placeholder="Find in page"
            aria-label="Find in page"
            spellcheck={false}
            class="h-6 max-w-xs flex-1 bg-muted/60 px-2 text-xs focus-visible:ring-0"
            onInput={(e) => {
              const value = e.currentTarget.value;
              setFindQuery(value);
              runFind(value, true);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                runFind(findQuery(), !e.shiftKey);
              } else if (e.key === "Escape") {
                e.preventDefault();
                closeFindBar();
              }
            }}
          />
          <Show when={findQuery().length > 0 ? findResult() : null}>
            {(result) => (
              <span class="shrink-0 px-1.5 text-[11px] tabular-nums text-muted-foreground">
                {result().total === 0
                  ? "No matches"
                  : `${result().total} match${result().total === 1 ? "" : "es"}`}
              </span>
            )}
          </Show>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            disabled={!findQuery()}
            onClick={() => runFind(findQuery(), false)}
            title="Previous match"
            aria-label="Previous match"
            class="size-6 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={ArrowUp01Icon} size={12} strokeWidth={1.75} />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            disabled={!findQuery()}
            onClick={() => runFind(findQuery(), true)}
            title="Next match"
            aria-label="Next match"
            class="size-6 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={ArrowDown01Icon} size={12} strokeWidth={1.75} />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            onClick={closeFindBar}
            title="Close find bar"
            aria-label="Close find bar"
            class="size-6 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Cancel01Icon} size={12} strokeWidth={1.75} />
          </Button>
        </div>
      </Show>
      <Show when={showGoogleAuthBanner()}>
        <section
          aria-label="Google sign-in assistance"
          class="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-amber-500/25 bg-amber-500/8 px-3 py-1.5 text-xs"
        >
          <span class="min-w-0 truncate text-foreground">
            {isCookieMismatchPage()
              ? "Google redirected because of mismatched or stale cookies. Clear Google cookies to sign in fresh, or import your signed-in browser session."
              : "Google blocks direct sign-in in embedded browsers. Import your signed-in session or continue in your default browser."}
          </span>
          <div class="flex shrink-0 items-center gap-1.5">
            <Button
              type="button"
              size="sm"
              class="h-6 px-2 text-[11px]"
              onClick={() => {
                const subId = untrack(activeSubTabId);
                const current = liveUrl();
                void browserCommands
                  .browserClearSiteData(current, false)
                  .then(() => {
                    setDismissedGoogleAuth(false);
                    void openTarget(
                      resolveGoogleContinueUrl(current) ??
                        "https://accounts.google.com/",
                      subId,
                    );
                  })
                  .catch(() => {});
              }}
            >
              Clear Cookies &amp; Retry
            </Button>
            <Button
              type="button"
              size="sm"
              variant="secondary"
              class="h-6 px-2 text-[11px]"
              onClick={() =>
                openCredentials({
                  preferSaved: false,
                  detectKind: "cookies",
                  detectFilter: "google.com",
                })
              }
            >
              Import Session
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              class="h-6 gap-1 px-2 text-[11px]"
              onClick={() => void openUrl(liveUrl()).catch(() => {})}
            >
              <Icon icon={LinkSquare02Icon} size={12} strokeWidth={1.75} />
              Open in Browser
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              aria-label="Dismiss Google sign-in banner"
              onClick={() => setDismissedGoogleAuth(true)}
              class="size-6 rounded-md text-muted-foreground hover:text-foreground"
            >
              <Icon icon={Cancel01Icon} size={12} strokeWidth={1.75} />
            </Button>
          </div>
        </section>
      </Show>
      <Show when={showAutofillBanner()}>
        <section
          aria-label="Autofill saved login"
          class="flex shrink-0 items-center justify-between gap-2 border-b border-border/60 bg-card/40 px-3 py-1 text-xs"
        >
          <span class="flex min-w-0 items-center gap-1.5 text-foreground">
            <Icon
              icon={Key01Icon}
              size={12}
              strokeWidth={1.75}
              class="shrink-0 text-muted-foreground"
            />
            <span class="truncate">
              Saved login ready for {formatOriginHost(currentOrigin() ?? "")}
            </span>
          </span>
          <div class="flex shrink-0 items-center gap-1.5">
            <Button
              type="button"
              size="sm"
              class="h-6 px-2 text-[11px]"
              onClick={() => {
                const subId = untrack(activeSubTabId);
                const login = matchingLogins()[0];
                if (!login) return;
                void browserCommands
                  .browserFillLogin(props.tabId, subId, login.id)
                  .then(() => setDismissedAutofillOrigin(currentOrigin()))
                  .catch(() => {});
              }}
            >
              Fill{" "}
              {matchingLogins()[0]?.username
                ? matchingLogins()[0].username
                : "login"}
            </Button>
            <Show when={matchingLogins().length > 1}>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                class="h-6 px-2 text-[11px]"
                onClick={() => openCredentials({ preferSaved: true })}
              >
                All ({matchingLogins().length})
              </Button>
            </Show>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              aria-label="Dismiss autofill prompt"
              onClick={() => setDismissedAutofillOrigin(currentOrigin())}
              class="size-6 rounded-md text-muted-foreground hover:text-foreground"
            >
              <Icon icon={Cancel01Icon} size={12} strokeWidth={1.75} />
            </Button>
          </div>
        </section>
      </Show>
      <Show when={savePrompt()}>
        {(prompt) => (
          <section
            aria-label="Save submitted login"
            class="flex shrink-0 items-center justify-between gap-2 border-b border-primary/25 bg-primary/8 px-3 py-1.5 text-xs"
          >
            <span class="flex min-w-0 items-center gap-1.5 text-foreground">
              <Icon
                icon={Key01Icon}
                size={12}
                strokeWidth={1.75}
                class="shrink-0 text-primary"
              />
              <span class="truncate">
                Save login for{" "}
                <strong>
                  {prompt().username || formatOriginHost(prompt().origin)}
                </strong>{" "}
                on {formatOriginHost(prompt().origin)}?
              </span>
            </span>
            <div class="flex shrink-0 items-center gap-1.5">
              <Button
                type="button"
                size="sm"
                class="h-6 px-2.5 text-[11px]"
                onClick={() => {
                  const subId = untrack(activeSubTabId);
                  void browserCommands
                    .browserConfirmSaveLogin(props.tabId, subId)
                    .then(() => {
                      refreshSavedLogins();
                      updateSubTab(subId, (tab) => ({
                        ...tab,
                        savePrompt: null,
                      }));
                    })
                    .catch(() => {});
                }}
              >
                Save
              </Button>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                class="h-6 px-2 text-[11px]"
                onClick={() => {
                  const subId = untrack(activeSubTabId);
                  void browserCommands
                    .browserDismissSaveLogin(props.tabId, subId)
                    .finally(() =>
                      updateSubTab(subId, (tab) => ({
                        ...tab,
                        savePrompt: null,
                      })),
                    );
                }}
              >
                Not now
              </Button>
            </div>
          </section>
        )}
      </Show>
      <div
        ref={viewport}
        data-browser-viewport={String(props.tabId)}
        class="relative flex-1 overflow-hidden bg-background"
      >
        <Show
          when={hasTarget()}
          fallback={
            <div class="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-muted-foreground">
              <Icon
                icon={Globe02Icon}
                size={28}
                strokeWidth={1.25}
                class="opacity-40"
              />
              <p class="text-xs">
                Enter any web URL above or pick a dev-server port.
              </p>
            </div>
          }
        >
          <Show when={error()}>
            {(message) => (
              <div
                role="alert"
                class="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-destructive"
              >
                <p class="text-xs font-medium">Could not open page</p>
                <p class="max-w-md text-[11px] opacity-80">{message()}</p>
              </div>
            )}
          </Show>
          <Show when={effectiveOccluded() && snapshotBackdrop()}>
            {(src) => (
              <img
                src={src()}
                alt="Frozen page preview"
                class="pointer-events-none h-full w-full object-cover object-top select-none"
              />
            )}
          </Show>
          <Show
            when={
              !effectiveOccluded() &&
              !error() &&
              (snapshot()?.sleeping ||
                (loading() && Boolean(activeSubTab()?.sleepPreview)))
            }
          >
            <Show
              when={activeSubTab()?.sleepPreview}
              fallback={
                <div class="flex h-full items-center justify-center text-xs text-muted-foreground">
                  Waking tab...
                </div>
              }
            >
              {(src) => (
                <img
                  src={src()}
                  alt="Sleeping tab preview"
                  class="pointer-events-none h-full w-full object-cover object-top opacity-85 select-none"
                />
              )}
            </Show>
          </Show>
          <Show when={!error() && !effectiveOccluded() && !native}>
            <div class="flex h-full items-center justify-center text-xs text-muted-foreground">
              Browser: {liveUrl()}
            </div>
          </Show>
        </Show>
      </div>
      <Show when={downloads().length > 0}>
        <section
          aria-label="Downloads"
          class="flex shrink-0 flex-col divide-y divide-border/50 border-t border-border/60 bg-card/50 px-3 py-1 text-xs"
        >
          <For each={downloads()}>
            {(item) => (
              <div class="flex items-center justify-between gap-2 py-1">
                <span class="min-w-0 truncate font-medium text-foreground">
                  {item.filename}
                </span>
                <div class="flex shrink-0 items-center gap-2">
                  <span class="text-[11px] text-muted-foreground">
                    {item.status === "completed"
                      ? "Saved"
                      : item.status === "failed"
                        ? "Failed"
                        : "Downloading..."}
                  </span>
                  <Show when={item.status === "completed" && item.path}>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      class="h-6 px-2 text-[11px]"
                      onClick={() =>
                        void revealItemInDir(item.path).catch(() => {})
                      }
                    >
                      Reveal in Finder
                    </Button>
                  </Show>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    aria-label={`Dismiss ${item.filename}`}
                    onClick={() =>
                      setDownloads((prev) =>
                        prev.filter((entry) => entry.id !== item.id),
                      )
                    }
                    class="size-5 rounded text-muted-foreground hover:text-foreground"
                  >
                    <Icon icon={Cancel01Icon} size={11} strokeWidth={1.75} />
                  </Button>
                </div>
              </div>
            )}
          </For>
        </section>
      </Show>
      <Show when={credentialsOpen()}>
        <Loading>
          <BrowserCredentialsDialog
            tabId={props.tabId}
            subTabId={activeSubTabId()}
            currentOrigin={currentOrigin()}
            preferSavedTab={dialogPreferSaved()}
            initialDetectKind={dialogDetectKind()}
            initialDetectFilter={dialogDetectFilter()}
            onClose={() => setCredentialsOpen(false)}
            onSavedChanged={refreshSavedLogins}
            onImported={(notice) => {
              refreshSavedLogins();
              const host = currentHost();
              const subId = untrack(activeSubTabId);
              if (notice.importedCookies > 0 && hasWebview()) {
                const hasGoogleCookies = notice.domains.some(
                  (dom) =>
                    cookieMatchesHost(dom, "google.com") ||
                    cookieMatchesHost("google.com", dom) ||
                    dom.includes("google.") ||
                    dom.includes("youtube."),
                );
                if (
                  (isGoogleAuthPage() || isCookieMismatchPage()) &&
                  hasGoogleCookies
                ) {
                  setDismissedGoogleAuth(false);
                  const dest =
                    resolveGoogleContinueUrl(liveUrl()) ??
                    "https://www.google.com/";
                  void openTarget(dest, subId);
                } else if (
                  host &&
                  notice.domains.some(
                    (dom) =>
                      cookieMatchesHost(dom, host) ||
                      cookieMatchesHost(host, dom),
                  )
                ) {
                  void browserCommands
                    .browserReload(props.tabId, subId)
                    .catch(() => {});
                }
              }
            }}
          />
        </Loading>
      </Show>
    </div>
  );
}
