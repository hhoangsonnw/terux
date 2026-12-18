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

const BrowserCredentialsDialog = lazy(
  () => import("./BrowserCredentialsDialog"),
  { export: "BrowserCredentialsDialog" },
);

const BROWSER_STATE_EVENT = "terax:browser-state";
const BROWSER_SHORTCUT_EVENT = "terax:browser-shortcut";
const BROWSER_SAVE_LOGIN_EVENT = "terax:browser-save-login-prompt";
const BROWSER_DOWNLOAD_EVENT = "terax:browser-download";

type SaveLoginPromptPayload = {
  tabId: number;
  origin: string;
  username: string;
};

type DownloadEventPayload = {
  id: string;
  tabId: number;
  filename: string;
  path: string;
  status: string;
};

type ShortcutEventPayload = {
  tabId: number;
  action: string;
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

  const [snapshot, setSnapshot] =
    createSignal<BrowserStateSnapshot_Serialize | null>(null);
  const [pendingUrl, setPendingUrl] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [findOpen, setFindOpen] = createSignal(false);
  const [findQuery, setFindQuery] = createSignal("");
  const [findResult, setFindResult] = createSignal<BrowserFindResult | null>(
    null,
  );
  const [hasWebview, setHasWebview] = createSignal(false);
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
  const [savePrompt, setSavePrompt] = createSignal<{
    origin: string;
    username: string;
  } | null>(null);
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

  const liveUrl = createMemo(
    () => snapshot()?.url ?? pendingUrl() ?? props.url,
  );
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
  const hasTarget = createMemo(() => Boolean(liveUrl()));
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
  let openGeneration = 0;
  let findGeneration = 0;
  let wasOccluded = false;
  let occludeGeneration = 0;
  let focusAddressInput: (() => void) | undefined;

  function applySnapshot(next: BrowserStateSnapshot_Serialize) {
    setSnapshot(next);
    setError(null);
    if (next.url !== lastSyncedUrl || next.title !== lastSyncedTitle) {
      lastSyncedUrl = next.url;
      lastSyncedTitle = next.title;
      props.onStateChange(next.url, next.title || null);
    }
  }

  function applyZoom(nextZoom: number) {
    if (!native || !untrack(hasWebview)) return;
    const target = Math.max(0.5, Math.min(3, Math.round(nextZoom * 100) / 100));
    void browserCommands
      .browserSetZoom(props.tabId, target)
      .then((applied) => {
        const value = applied ?? target;
        setSnapshot((prev) => (prev ? { ...prev, zoom: value } : prev));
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

  function syncBoundsNow(show: boolean) {
    const bounds = readElementBounds(viewport);
    const effectiveShow =
      show && (bounds.width ?? 0) >= 1 && (bounds.height ?? 0) >= 1;
    const key = `${bounds.x},${bounds.y},${bounds.width},${bounds.height},${effectiveShow}`;
    if (key === lastBoundsKey) return;
    lastBoundsKey = key;
    void browserCommands
      .browserSetBounds(props.tabId, bounds, effectiveShow)
      .catch(() => {});
  }

  function syncBounds() {
    if (!native || !untrack(hasWebview)) return;
    const isOccluded = untrack(effectiveOccluded);
    const tabVisible = untrack(() => props.visible && hasTarget());
    if (isOccluded && !wasOccluded && tabVisible) {
      wasOccluded = true;
      const gen = ++occludeGeneration;
      const capture = browserCommands
        .browserCaptureSnapshot(props.tabId)
        .catch(() => null);
      const timeout = new Promise<null>((resolve) =>
        setTimeout(() => resolve(null), 120),
      );
      void Promise.race([capture, timeout]).then((dataUrl) => {
        if (gen !== occludeGeneration) return;
        if (dataUrl) setSnapshotBackdrop(dataUrl);
        syncBoundsNow(false);
      });
      return;
    }
    if (!isOccluded && wasOccluded) {
      wasOccluded = false;
      ++occludeGeneration;
      setSnapshotBackdrop(null);
    }
    syncBoundsNow(untrack(nativeVisible));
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
    ++findGeneration;
    setFindOpen(false);
    setFindQuery("");
    setFindResult(null);
    if (native && untrack(hasWebview)) {
      void browserCommands.browserFindClear(props.tabId).catch(() => {});
    }
  }

  function runFind(query: string, forward: boolean) {
    if (!native || !untrack(hasWebview)) return;
    const gen = ++findGeneration;
    if (!query) {
      setFindResult(null);
      void browserCommands.browserFindClear(props.tabId).catch(() => {});
      return;
    }
    void browserCommands
      .browserFind(props.tabId, query, forward, false)
      .then((res) => {
        if (gen !== findGeneration) return;
        setFindResult(res);
      })
      .catch(() => {});
  }

  function handleShortcut(action: string) {
    switch (action) {
      case "focusAddress":
        focusAddressInput?.();
        break;
      case "reload":
        void browserCommands.browserReload(props.tabId).catch(() => {});
        break;
      case "find":
        openFindBar();
        break;
      case "back":
        void browserCommands.browserBack(props.tabId).catch(() => {});
        break;
      case "forward":
        void browserCommands.browserForward(props.tabId).catch(() => {});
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
        void commands
          .workspaceClosePlan({ kind: "tab", tabId: props.tabId })
          .then((plan) => commands.workspaceClose(plan))
          .catch(() => {});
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
    let stopStateListener: (() => void) | undefined;
    let stopShortcutListener: (() => void) | undefined;
    let stopSaveLoginListener: (() => void) | undefined;
    let stopDownloadListener: (() => void) | undefined;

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
        else stopStateListener = unlisten;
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
        setSavePrompt({ origin: payload.origin, username: payload.username });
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
      stopShortcutListener?.();
      stopSaveLoginListener?.();
      stopDownloadListener?.();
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
        findOpen(),
        showGoogleAuthBanner(),
        showAutofillBanner(),
        Boolean(savePrompt()),
        downloads().length > 0,
      ] as const,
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
        zoom={zoom()}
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
        onResetZoom={() => applyZoom(1)}
        onRegisterAddressFocus={(fn) => {
          focusAddressInput = fn;
        }}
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
        onOpenCredentials={() => openCredentials()}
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
        onClearSiteData={(clearAll) => {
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
                );
              } else {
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
                const current = liveUrl();
                void browserCommands
                  .browserClearSiteData(current, false)
                  .then(() => {
                    setDismissedGoogleAuth(false);
                    void openTarget(
                      resolveGoogleContinueUrl(current) ??
                        "https://accounts.google.com/",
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
                const login = matchingLogins()[0];
                if (!login) return;
                void browserCommands
                  .browserFillLogin(props.tabId, login.id)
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
                  void browserCommands
                    .browserConfirmSaveLogin(props.tabId)
                    .then(() => {
                      refreshSavedLogins();
                      setSavePrompt(null);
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
                  void browserCommands
                    .browserDismissSaveLogin(props.tabId)
                    .finally(() => setSavePrompt(null));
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
            currentOrigin={currentOrigin()}
            preferSavedTab={dialogPreferSaved()}
            initialDetectKind={dialogDetectKind()}
            initialDetectFilter={dialogDetectFilter()}
            onClose={() => setCredentialsOpen(false)}
            onSavedChanged={refreshSavedLogins}
            onImported={(notice) => {
              refreshSavedLogins();
              const host = currentHost();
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
                  void openTarget(dest);
                } else if (
                  host &&
                  notice.domains.some(
                    (dom) =>
                      cookieMatchesHost(dom, host) ||
                      cookieMatchesHost(host, dom),
                  )
                ) {
                  void browserCommands
                    .browserReload(props.tabId)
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
