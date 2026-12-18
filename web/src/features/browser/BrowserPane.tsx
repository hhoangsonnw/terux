import {
  type BrowserAdblockStatus_Serialize,
  type BrowserBounds,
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
} from "@hugeicons/core-free-icons";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  createEffect,
  createMemo,
  createSignal,
  Loading,
  lazy,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { BrowserAddressBar } from "./BrowserAddressBar";

const BrowserCredentialsDialog = lazy(
  () => import("./BrowserCredentialsDialog"),
  { export: "BrowserCredentialsDialog" },
);

const BROWSER_STATE_EVENT = "terax:browser-state";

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

  const [snapshot, setSnapshot] =
    createSignal<BrowserStateSnapshot_Serialize | null>(null);
  const [pendingUrl, setPendingUrl] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [findOpen, setFindOpen] = createSignal(false);
  const [findQuery, setFindQuery] = createSignal("");
  const [hasWebview, setHasWebview] = createSignal(false);
  const [credentialsOpen, setCredentialsOpen] = createSignal(false);
  const [savedLogins, setSavedLogins] = createSignal<SavedBrowserLogin[]>([]);
  const [adblockStatus, setAdblockStatus] =
    createSignal<BrowserAdblockStatus_Serialize>({
      enabled: true,
      sitePaused: false,
      siteHost: null,
      ruleCount: 0,
    });

  const liveUrl = createMemo(
    () => snapshot()?.url ?? pendingUrl() ?? props.url,
  );
  const urlMeta = createMemo(() => parseUrlOriginHost(liveUrl()));
  const currentOrigin = createMemo(() => urlMeta().origin);
  const currentHost = createMemo(() => urlMeta().host);
  const savedLoginCount = createMemo(() => {
    const origin = currentOrigin();
    if (!origin) return 0;
    return savedLogins().filter((item) => item.origin === origin).length;
  });
  const loading = createMemo(() => snapshot()?.loading ?? false);
  const canGoBack = createMemo(() => snapshot()?.canGoBack ?? false);
  const canGoForward = createMemo(() => snapshot()?.canGoForward ?? false);
  const favicon = createMemo(() => snapshot()?.favicon ?? null);
  const devtoolsOpen = createMemo(() => snapshot()?.devtoolsOpen ?? false);
  const hasTarget = createMemo(() => Boolean(liveUrl()));
  const artifactPath = createMemo(
    () => snapshot()?.artifactPath ?? fileUrlToPath(liveUrl()),
  );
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
  let openGeneration = 0;

  function applySnapshot(next: BrowserStateSnapshot_Serialize) {
    setSnapshot(next);
    setError(null);
    if (next.url !== lastSyncedUrl || next.title !== lastSyncedTitle) {
      lastSyncedUrl = next.url;
      lastSyncedTitle = next.title;
      props.onStateChange(next.url, next.title || null);
    }
  }

  function syncBounds() {
    if (!native || !untrack(hasWebview)) return;
    const bounds = readElementBounds(viewport);
    const show =
      untrack(nativeVisible) &&
      (bounds.width ?? 0) >= 1 &&
      (bounds.height ?? 0) >= 1;
    const key = `${bounds.x},${bounds.y},${bounds.width},${bounds.height},${show}`;
    if (key === lastBoundsKey) return;
    lastBoundsKey = key;
    void browserCommands
      .browserSetBounds(props.tabId, bounds, show)
      .catch(() => {});
  }

  async function openTarget(targetUrl: string) {
    if (!targetUrl) return;
    setError(null);
    setPendingUrl(targetUrl);
    lastSyncedUrl = targetUrl;
    if (!native) {
      props.onStateChange(targetUrl, null);
      return;
    }
    const generation = ++openGeneration;
    const bounds = readElementBounds(viewport);
    const show = untrack(() => props.visible && !effectiveOccluded());
    const localPath = fileUrlToPath(targetUrl);
    try {
      const next = localPath
        ? await browserCommands.browserOpenArtifact(
            props.tabId,
            localPath,
            bounds,
            show,
          )
        : await browserCommands.browserNavigate(
            props.tabId,
            targetUrl,
            bounds,
            show,
          );
      if (generation !== openGeneration) return;
      setHasWebview(true);
      applySnapshot(next);
      syncBounds();
    } catch (reason) {
      if (generation !== openGeneration) return;
      setError(String(reason));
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
    setFindOpen(false);
    setFindQuery("");
    if (native && untrack(hasWebview)) {
      void browserCommands.browserFindClear(props.tabId).catch(() => {});
    }
  }

  function runFind(query: string, forward: boolean) {
    if (!native || !untrack(hasWebview)) return;
    void browserCommands
      .browserFind(props.tabId, query, forward, false)
      .catch(() => {});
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
          if (native && untrack(hasWebview)) {
            void browserCommands.browserFindClear(props.tabId).catch(() => {});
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
    let stopListener: (() => void) | undefined;
    void listen<BrowserStateSnapshot_Serialize>(
      BROWSER_STATE_EVENT,
      ({ payload }) => {
        if (disposed || payload.tabId !== props.tabId) return;
        setHasWebview(true);
        applySnapshot(payload);
      },
    )
      .then((unlisten) => {
        if (disposed) unlisten();
        else stopListener = unlisten;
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
      stopListener?.();
      observer?.disconnect();
      styleObserver?.disconnect();
      window.removeEventListener("resize", scheduleSync);
      window.removeEventListener("transitionend", scheduleSync, true);
      if (rafId !== null) cancelAnimationFrame(rafId);
      if (untrack(hasWebview)) {
        void browserCommands.browserClose(props.tabId).catch(() => {});
      }
    };
  });

  createEffect(
    () => props.url,
    (nextUrl) => {
      if (!nextUrl || nextUrl === lastSyncedUrl) return;
      void openTarget(nextUrl);
    },
  );

  createEffect(
    () => [nativeVisible(), findOpen()] as const,
    () => {
      queueMicrotask(syncBounds);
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
    () => artifactPath(),
    (path) => {
      if (!native || !path) return;
      return watchPreviewFile(
        path,
        untrack(() => props.workspace),
        () => {},
        () => {
          void browserCommands.browserReload(props.tabId).catch(() => {});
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
      <BrowserAddressBar
        tabId={props.tabId}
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
        adblockEnabled={adblockStatus().enabled}
        adblockSitePaused={adblockStatus().sitePaused}
        adblockSiteHost={adblockStatus().siteHost}
        adblockRuleCount={adblockStatus().ruleCount}
        onNavigate={(nextUrl) => void openTarget(nextUrl)}
        onBack={() =>
          void browserCommands.browserBack(props.tabId).catch(() => {})
        }
        onForward={() =>
          void browserCommands.browserForward(props.tabId).catch(() => {})
        }
        onReload={() =>
          void browserCommands.browserReload(props.tabId).catch(() => {})
        }
        onStop={() =>
          void browserCommands.browserStop(props.tabId).catch(() => {})
        }
        onToggleFind={() => (findOpen() ? closeFindBar() : openFindBar())}
        onToggleDevtools={() =>
          void browserCommands
            .browserToggleDevtools(props.tabId)
            .then((open) => {
              setSnapshot((prev) =>
                prev ? { ...prev, devtoolsOpen: open } : prev,
              );
            })
            .catch(() => {})
        }
        onOpenCredentials={() => setCredentialsOpen(true)}
        onSwitchTab={(targetTabId) =>
          void commands
            .workspaceCommand({ kind: "focusTab", tabId: targetTabId })
            .catch(() => {})
        }
        onToggleAdblock={() => {
          const next = !adblockStatus().enabled;
          void browserCommands
            .browserAdblockSetEnabled(next, liveUrl() || null)
            .then((status) => {
              setAdblockStatus(status);
              if (hasWebview()) {
                void browserCommands.browserReload(props.tabId).catch(() => {});
              }
            })
            .catch(() => {});
        }}
        onToggleAdblockSite={() => {
          const current = liveUrl();
          if (!current) return;
          void browserCommands
            .browserAdblockToggleSite(current)
            .then((status) => {
              setAdblockStatus(status);
              if (hasWebview()) {
                void browserCommands.browserReload(props.tabId).catch(() => {});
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
          <Show when={!error() && effectiveOccluded()}>
            <div class="flex h-full items-center justify-center bg-muted/20 text-xs text-muted-foreground">
              Browser hidden while overlay is open
            </div>
          </Show>
          <Show when={!error() && !effectiveOccluded() && !native}>
            <div class="flex h-full items-center justify-center text-xs text-muted-foreground">
              Browser: {liveUrl()}
            </div>
          </Show>
        </Show>
      </div>
      <Show when={credentialsOpen()}>
        <Loading>
          <BrowserCredentialsDialog
            tabId={props.tabId}
            currentOrigin={currentOrigin()}
            preferSavedTab={savedLoginCount() > 0}
            onClose={() => setCredentialsOpen(false)}
            onSavedChanged={refreshSavedLogins}
            onImported={(notice) => {
              refreshSavedLogins();
              const host = currentHost();
              if (
                notice.importedCookies > 0 &&
                hasWebview() &&
                host &&
                notice.domains.some((dom) => cookieMatchesHost(dom, host))
              ) {
                void browserCommands.browserReload(props.tabId).catch(() => {});
              }
            }}
          />
        </Loading>
      </Show>
    </div>
  );
}
