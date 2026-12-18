import {
  type BrowserOmniboxSuggestion_Serialize,
  commands as browserCommands,
} from "@/core/browserBindings";
import { fileUrlToPath } from "@/features/browser/lib/artifact";
import {
  isAllowedExternalUrl,
  normalizeBrowserInput,
  PORT_PRESETS,
  probeUrl,
  shouldRequestRemoteSuggest,
} from "@/features/browser/lib/browserUrl";
import { Button } from "@/ui/button";
import { Icon } from "@/ui/Icon";
import { Input } from "@/ui/input";
import { MenuItem } from "@/ui/menu-items";
import { DropdownMenu } from "@/ui/menu-popup";
import {
  ArrowLeft01Icon,
  ArrowReloadHorizontalIcon,
  ArrowRight01Icon,
  Cancel01Icon,
  CodeIcon,
  Delete02Icon,
  Globe02Icon,
  Key01Icon,
  LinkSquare02Icon,
  Search01Icon,
  Shield01Icon,
} from "@hugeicons/core-free-icons";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import {
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";

const LIVE_SUGGEST_KEY = "terux:browser:live-suggest";
const LOCAL_DEBOUNCE_MS = 35;
const REMOTE_DEBOUNCE_MS = 180;

function readLiveSuggestPref(): boolean {
  try {
    return typeof localStorage !== "undefined"
      ? localStorage.getItem(LIVE_SUGGEST_KEY) !== "0"
      : true;
  } catch {
    return true;
  }
}

function writeLiveSuggestPref(enabled: boolean): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(LIVE_SUGGEST_KEY, enabled ? "1" : "0");
    }
  } catch {
    // ignore storage errors in restricted environments
  }
}

function kindBadge(kind: string): string {
  switch (kind) {
    case "open_tab":
      return "Switch to tab";
    case "recent_search":
    case "recent_visit":
      return "Recent";
    case "port":
      return "Port";
    case "remote_search":
      return "Google";
    default:
      return "";
  }
}

export function BrowserAddressBar(props: {
  tabId: number;
  subTabId?: number;
  native: boolean;
  url: string;
  visible: boolean;
  loading: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  favicon: string | null;
  devtoolsOpen: boolean;
  findOpen: boolean;
  hasTarget: boolean;
  savedLoginCount: number;
  zoom?: number;
  adblockEnabled: boolean;
  adblockSitePaused: boolean;
  adblockSiteHost: string | null;
  adblockRuleCount: number;
  onNavigate(url: string): void;
  onBack(): void;
  onForward(): void;
  onReload(): void;
  onStop(): void;
  onToggleFind(): void;
  onResetZoom?(): void;
  onRegisterAddressFocus?(focusFn: () => void): void;
  onToggleDevtools(): void;
  onOpenCredentials(): void;
  onSwitchTab(tabId: number): void;
  onToggleAdblock(): void;
  onToggleAdblockSite(): void;
  onClearSiteData?(clearAll: boolean): void;
}) {
  let input!: HTMLInputElement;
  const listboxId = createUniqueId();
  const [draft, setDraft] = createSignal(() => {
    void props.subTabId;
    return props.url;
  });
  const [notice, setNotice] = createSignal<string | null>(null);
  const [checkingPort, setCheckingPort] = createSignal<number | null>(null);
  const [faviconFailedUrl, setFaviconFailedUrl] = createSignal<string | null>(
    null,
  );
  const [dropdownOpen, setDropdownOpen] = createSignal(false);
  const [inputFocused, setInputFocused] = createSignal(false);
  const [localSuggestions, setLocalSuggestions] = createSignal<
    BrowserOmniboxSuggestion_Serialize[]
  >([]);
  const [remoteSuggestions, setRemoteSuggestions] = createSignal<
    BrowserOmniboxSuggestion_Serialize[]
  >([]);
  const [activeIndex, setActiveIndex] = createSignal(-1);
  const [liveSuggestEnabled, setLiveSuggestEnabled] = createSignal(
    readLiveSuggestPref(),
  );

  let request = 0;
  let localReqId = 0;
  let remoteReqId = 0;
  let localTimer: ReturnType<typeof setTimeout> | undefined;
  let remoteTimer: ReturnType<typeof setTimeout> | undefined;
  let liveDropdownOpen = false;
  let liveActiveIndex = -1;
  let liveSuggestPref = readLiveSuggestPref();

  function setDropdownSync(next: boolean) {
    liveDropdownOpen = next;
    setDropdownOpen(next);
  }

  function setIndexSync(next: number) {
    liveActiveIndex = next;
    setActiveIndex(next);
  }

  function setLiveSuggestSync(next: boolean) {
    liveSuggestPref = next;
    setLiveSuggestEnabled(next);
    writeLiveSuggestPref(next);
  }

  function clearLocalTimer() {
    if (localTimer !== undefined) {
      clearTimeout(localTimer);
      localTimer = undefined;
    }
  }

  function clearRemoteTimer() {
    if (remoteTimer !== undefined) {
      clearTimeout(remoteTimer);
      remoteTimer = undefined;
    }
  }

  onCleanup(() => {
    ++request;
    ++localReqId;
    ++remoteReqId;
    clearLocalTimer();
    clearRemoteTimer();
  });
  onSettled(() => {
    props.onRegisterAddressFocus?.(() => {
      input.focus();
      input.select();
    });
    if (!props.url && props.visible) {
      input.focus();
      input.select();
    }
    return () => {
      props.onRegisterAddressFocus?.(() => {});
    };
  });

  const mergedSuggestions = createMemo(() => {
    const locals = localSuggestions();
    const remotes = remoteSuggestions();
    if (remotes.length === 0) return locals;
    const seen = new Set(
      locals.flatMap((item) => [
        item.label.trim().toLowerCase(),
        item.fillText.trim().toLowerCase(),
      ]),
    );
    const filteredRemotes = remotes.filter(
      (item) => !seen.has(item.label.trim().toLowerCase()),
    );
    return [...locals, ...filteredRemotes];
  });

  const showListbox = createMemo(
    () => dropdownOpen() && (mergedSuggestions().length > 0 || inputFocused()),
  );

  const activeSuggestion = createMemo(() => {
    const idx = activeIndex();
    const list = mergedSuggestions();
    return idx >= 0 && idx < list.length ? list[idx] : undefined;
  });

  function refreshSuggestions(rawQuery: string, immediateLocal = false) {
    if (!props.native) return;
    clearLocalTimer();
    const req = ++localReqId;
    const runLocal = () => {
      void browserCommands
        .browserOmniboxLocal(props.tabId, rawQuery)
        .then((items) => {
          if (req !== localReqId) return;
          setLocalSuggestions(items);
        })
        .catch(() => {});
    };
    if (immediateLocal) {
      runLocal();
    } else {
      localTimer = setTimeout(() => {
        localTimer = undefined;
        runLocal();
      }, LOCAL_DEBOUNCE_MS);
    }

    clearRemoteTimer();
    const rReq = ++remoteReqId;
    if (!liveSuggestPref || !shouldRequestRemoteSuggest(rawQuery)) {
      setRemoteSuggestions([]);
      return;
    }
    remoteTimer = setTimeout(() => {
      remoteTimer = undefined;
      void browserCommands
        .browserOmniboxRemote(rawQuery)
        .then((items) => {
          if (rReq !== remoteReqId) return;
          setRemoteSuggestions(items);
        })
        .catch(() => {});
    }, REMOTE_DEBOUNCE_MS);
  }

  function closeDropdown() {
    clearLocalTimer();
    clearRemoteTimer();
    ++localReqId;
    ++remoteReqId;
    setDropdownSync(false);
    setIndexSync(-1);
  }

  function activateSuggestion(item: BrowserOmniboxSuggestion_Serialize) {
    closeDropdown();
    setNotice(null);
    if (item.kind === "open_tab" && item.tabId !== null) {
      props.onSwitchTab(item.tabId);
      return;
    }
    setDraft(item.fillText);
    input.value = item.fillText;
    if (item.url !== props.url) props.onNavigate(item.url);
    else props.onReload();
  }

  function removeHistoryItem(id: string) {
    ++localReqId;
    setLocalSuggestions((prev) => prev.filter((item) => item.id !== id));
    setIndexSync(-1);
    void browserCommands.browserHistoryRemove(id).catch(() => {});
  }

  function clearAllHistory() {
    ++localReqId;
    setLocalSuggestions((prev) =>
      prev.filter((item) => item.removableId === null),
    );
    setIndexSync(-1);
    void browserCommands.browserHistoryClear().catch(() => {});
  }

  function toggleLiveSuggest() {
    const next = !liveSuggestPref;
    setLiveSuggestSync(next);
    if (!next) {
      clearRemoteTimer();
      ++remoteReqId;
      setRemoteSuggestions([]);
    } else if (liveDropdownOpen) {
      refreshSuggestions(input.value || draft(), true);
    }
  }

  function submit() {
    ++request;
    closeDropdown();
    setCheckingPort(null);
    const next = normalizeBrowserInput(draft());
    if (!next) {
      setNotice("Unsupported scheme, internal host, or non-web file path.");
      return;
    }
    setNotice(null);
    if (next !== props.url) props.onNavigate(next);
    else props.onReload();
  }

  async function tryPort(port: number) {
    const generation = ++request;
    setNotice(null);
    setCheckingPort(port);
    const url = `http://localhost:${port}`;
    const ok = await probeUrl(url);
    if (generation !== request) return;
    setCheckingPort(null);
    if (!ok) {
      setNotice(`No server listening on :${port}.`);
      return;
    }
    setDraft(url);
    props.onNavigate(url);
  }

  const externalAllowed = () => isAllowedExternalUrl(props.url);
  const artifactPath = () => fileUrlToPath(props.url);
  const canOpenExternal = () => externalAllowed() || artifactPath() !== null;
  const activeFavicon = () =>
    props.favicon && props.favicon !== faviconFailedUrl()
      ? props.favicon
      : null;

  return (
    <div class="relative shrink-0 border-b border-border/60">
      <div class="flex h-9 items-center gap-1 bg-card/40 px-1.5">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          disabled={!props.canGoBack}
          onClick={props.onBack}
          title="Back"
          aria-label="Back"
          class="size-7 shrink-0 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40"
        >
          <Icon icon={ArrowLeft01Icon} size={14} strokeWidth={1.75} />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          disabled={!props.canGoForward}
          onClick={props.onForward}
          title="Forward"
          aria-label="Forward"
          class="size-7 shrink-0 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40"
        >
          <Icon icon={ArrowRight01Icon} size={14} strokeWidth={1.75} />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          disabled={!props.hasTarget && !props.loading}
          onClick={() => (props.loading ? props.onStop() : props.onReload())}
          title={props.loading ? "Stop loading" : "Reload"}
          aria-label={props.loading ? "Stop loading" : "Reload"}
          class="size-7 shrink-0 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40"
        >
          <Icon
            icon={props.loading ? Cancel01Icon : ArrowReloadHorizontalIcon}
            size={14}
            strokeWidth={1.75}
          />
        </Button>
        <DropdownMenu
          label="Common dev-server ports"
          class="[--menu-content-min-width:14rem] [--menu-content-max-height:20rem]"
          trigger={(trigger) => (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              title="Common dev-server ports"
              aria-label="Common dev-server ports"
              aria-haspopup="menu"
              aria-expanded={trigger.open() ? "true" : "false"}
              aria-controls={trigger.id}
              id={trigger.triggerId}
              onKeyDown={trigger.onKeyDown}
              onClick={trigger.toggle}
              class="h-7 shrink-0 gap-1 rounded-md px-1.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Icon icon={Globe02Icon} size={13} strokeWidth={1.75} />
              <span class="hidden sm:inline">Ports</span>
            </Button>
          )}
        >
          {() => (
            <For each={PORT_PRESETS}>
              {(preset) => (
                <MenuItem keepOpen onSelect={() => void tryPort(preset.port)}>
                  <span class="flex-1">{preset.label}</span>
                  <span class="text-xs text-muted-foreground">
                    {checkingPort() === preset.port
                      ? "checking..."
                      : `:${preset.port}`}
                  </span>
                </MenuItem>
              )}
            </For>
          )}
        </DropdownMenu>
        <div class="relative flex min-w-0 flex-1 items-center">
          <div class="pointer-events-none absolute left-2 flex items-center text-muted-foreground">
            <Show
              when={activeFavicon()}
              fallback={
                <Icon icon={Globe02Icon} size={13} strokeWidth={1.75} />
              }
            >
              {(favicon) => (
                <img
                  src={favicon()}
                  alt=""
                  class="size-3.5 rounded-xs object-contain"
                  onError={() => setFaviconFailedUrl(favicon())}
                />
              )}
            </Show>
          </div>
          <Input
            ref={input}
            value={draft()}
            placeholder="Search Google, enter a URL, or /path/to/file.html"
            aria-label="Browser address"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={showListbox() ? "true" : "false"}
            aria-controls={showListbox() ? listboxId : undefined}
            aria-activedescendant={
              showListbox() && activeSuggestion()
                ? `${listboxId}-${activeIndex()}`
                : undefined
            }
            spellcheck={false}
            autocomplete="off"
            class="h-7 w-full bg-muted/60 pr-2 pl-7 text-xs placeholder:text-muted-foreground/70 focus-visible:ring-0"
            onFocus={() => {
              setInputFocused(true);
              if (props.native) {
                setDropdownSync(true);
                refreshSuggestions(input.value || draft(), true);
              }
            }}
            onBlur={() => {
              setInputFocused(false);
              closeDropdown();
            }}
            onInput={(e) => {
              const value = e.currentTarget.value;
              setDraft(value);
              setIndexSync(-1);
              if (props.native) {
                setDropdownSync(true);
                refreshSuggestions(value);
              }
            }}
            onKeyDown={(e) => {
              const list = mergedSuggestions();
              const chosen =
                liveActiveIndex >= 0 && liveActiveIndex < list.length
                  ? list[liveActiveIndex]
                  : undefined;
              if (e.key === "ArrowDown") {
                e.preventDefault();
                if (!liveDropdownOpen && props.native) {
                  setDropdownSync(true);
                  refreshSuggestions(input.value || draft(), true);
                  return;
                }
                if (list.length > 0) {
                  const nextIdx =
                    liveActiveIndex + 1 >= list.length
                      ? 0
                      : liveActiveIndex + 1;
                  setIndexSync(nextIdx);
                }
                return;
              }
              if (e.key === "ArrowUp") {
                e.preventDefault();
                if (!liveDropdownOpen && props.native) {
                  setDropdownSync(true);
                  refreshSuggestions(input.value || draft(), true);
                  return;
                }
                if (list.length > 0) {
                  const prevIdx =
                    liveActiveIndex <= 0
                      ? list.length - 1
                      : liveActiveIndex - 1;
                  setIndexSync(prevIdx);
                }
                return;
              }
              if (e.key === "Tab") {
                if (liveDropdownOpen && chosen) {
                  e.preventDefault();
                  setDraft(chosen.fillText);
                  input.value = chosen.fillText;
                  setIndexSync(-1);
                  refreshSuggestions(chosen.fillText, true);
                }
                return;
              }
              if (e.shiftKey && (e.key === "Backspace" || e.key === "Delete")) {
                if (liveDropdownOpen && chosen?.removableId) {
                  e.preventDefault();
                  removeHistoryItem(chosen.removableId);
                }
                return;
              }
              if (e.key === "Enter") {
                e.preventDefault();
                if (liveDropdownOpen && chosen) {
                  activateSuggestion(chosen);
                } else {
                  submit();
                }
                return;
              }
              if (e.key === "Escape") {
                e.preventDefault();
                if (liveDropdownOpen) {
                  closeDropdown();
                } else {
                  setDraft(props.url);
                  setNotice(null);
                  input.blur();
                }
              }
            }}
          />
        </div>
        <Show when={Math.abs((props.zoom ?? 1) - 1) > 0.005}>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => props.onResetZoom?.()}
            title="Reset page zoom (Cmd+0)"
            aria-label="Reset zoom"
            class="h-6 shrink-0 rounded bg-muted/70 px-1.5 font-mono text-[10px] text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            {Math.round((props.zoom ?? 1) * 100)}%
          </Button>
        </Show>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          disabled={!props.hasTarget}
          onClick={props.onToggleFind}
          title="Find in page"
          aria-label="Find in page"
          aria-pressed={props.findOpen ? "true" : "false"}
          class={[
            "size-7 shrink-0 rounded-md hover:bg-accent hover:text-foreground disabled:opacity-40",
            props.findOpen
              ? "bg-accent text-foreground"
              : "text-muted-foreground",
          ]}
        >
          <Icon icon={Search01Icon} size={14} strokeWidth={1.75} />
        </Button>
        <DropdownMenu
          label="Ad blocker"
          class="[--menu-content-min-width:14rem]"
          trigger={(trigger) => (
            <Button
              type="button"
              variant="ghost"
              size="icon"
              title={
                !props.adblockEnabled
                  ? "Ad blocker off"
                  : props.adblockSitePaused && props.adblockSiteHost
                    ? `Ad blocker paused on ${props.adblockSiteHost}`
                    : "Ad & YouTube blocker active"
              }
              aria-label="Ad blocker"
              aria-haspopup="menu"
              aria-expanded={trigger.open() ? "true" : "false"}
              aria-controls={trigger.id}
              id={trigger.triggerId}
              onKeyDown={trigger.onKeyDown}
              onClick={trigger.toggle}
              class={[
                "size-7 shrink-0 rounded-md hover:bg-accent hover:text-foreground",
                props.adblockEnabled && !props.adblockSitePaused
                  ? "text-emerald-500"
                  : "text-muted-foreground opacity-65",
              ]}
            >
              <Icon icon={Shield01Icon} size={14} strokeWidth={1.75} />
            </Button>
          )}
        >
          {() => (
            <>
              <MenuItem
                kind="checkbox"
                checked={props.adblockEnabled}
                onSelect={props.onToggleAdblock}
              >
                <span class="flex-1">Ad &amp; YouTube Blocker</span>
              </MenuItem>
              <Show when={props.adblockSiteHost}>
                {(host) => (
                  <MenuItem
                    disabled={!props.adblockEnabled}
                    onSelect={props.onToggleAdblockSite}
                  >
                    <span class="truncate">
                      {props.adblockSitePaused
                        ? `Resume on ${host()}`
                        : `Pause on ${host()}`}
                    </span>
                  </MenuItem>
                )}
              </Show>
              <MenuItem disabled>
                <span class="text-xs text-muted-foreground">
                  {props.adblockRuleCount} WebKit rules + YouTube skip
                </span>
              </MenuItem>
              <Show
                when={Boolean(props.adblockSiteHost && props.onClearSiteData)}
              >
                <MenuItem onSelect={() => props.onClearSiteData?.(false)}>
                  <span class="truncate">
                    Clear cookies &amp; cache for {props.adblockSiteHost}
                  </span>
                </MenuItem>
              </Show>
              <Show when={Boolean(props.onClearSiteData)}>
                <MenuItem onSelect={() => props.onClearSiteData?.(true)}>
                  <span>Clear all browser cookies &amp; cache</span>
                </MenuItem>
              </Show>
            </>
          )}
        </DropdownMenu>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          onClick={props.onOpenCredentials}
          title={
            props.savedLoginCount > 0
              ? `Browser credentials (${props.savedLoginCount} saved for this site)`
              : "Browser credentials & import"
          }
          aria-label="Browser credentials"
          class="relative size-7 shrink-0 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Key01Icon} size={14} strokeWidth={1.75} />
          <Show when={props.savedLoginCount > 0}>
            <span class="absolute -top-0.5 -right-0.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-primary px-0.5 text-[9px] font-semibold leading-none text-primary-foreground">
              {props.savedLoginCount}
            </span>
          </Show>
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          disabled={!props.hasTarget}
          onClick={props.onToggleDevtools}
          title="Toggle Web Inspector"
          aria-label="Toggle Web Inspector"
          aria-pressed={props.devtoolsOpen ? "true" : "false"}
          class={[
            "size-7 shrink-0 rounded-md hover:bg-accent hover:text-foreground disabled:opacity-40",
            props.devtoolsOpen
              ? "bg-accent text-foreground"
              : "text-muted-foreground",
          ]}
        >
          <Icon icon={CodeIcon} size={14} strokeWidth={1.75} />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          onClick={() => {
            const localPath = artifactPath();
            if (externalAllowed()) {
              void openUrl(props.url).catch(console.error);
            } else if (localPath) {
              void revealItemInDir(localPath).catch(console.error);
            }
          }}
          title={
            artifactPath()
              ? "Reveal artifact in Finder"
              : "Open in system browser"
          }
          aria-label={
            artifactPath()
              ? "Reveal artifact in Finder"
              : "Open in system browser"
          }
          class="size-7 shrink-0 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40"
          disabled={!canOpenExternal()}
        >
          <Icon icon={LinkSquare02Icon} size={14} strokeWidth={1.75} />
        </Button>
      </div>
      <Show when={showListbox()}>
        <div
          id={listboxId}
          role="listbox"
          aria-label="Browser suggestions"
          class="absolute top-full right-2 left-2 z-40 mt-0.5 overflow-hidden rounded-lg border border-border bg-popover text-popover-foreground shadow-lg"
          onMouseDown={(e) => e.preventDefault()}
        >
          <Show
            when={mergedSuggestions().length > 0}
            fallback={
              <div class="px-3 py-2 text-xs text-muted-foreground">
                Type to search Google, open a site, or type :port
              </div>
            }
          >
            <div class="max-h-72 overflow-y-auto py-1">
              <For each={mergedSuggestions()}>
                {(item, idx) => {
                  const isActive = () => activeIndex() === idx();
                  const badge = () => kindBadge(item.kind);
                  return (
                    <div
                      class={[
                        "flex items-center gap-1 px-1.5",
                        isActive() ? "bg-accent text-accent-foreground" : "",
                      ].join(" ")}
                    >
                      <button
                        type="button"
                        id={`${listboxId}-${idx()}`}
                        tabindex="-1"
                        role="option"
                        aria-selected={isActive() ? "true" : "false"}
                        class="flex min-w-0 flex-1 items-center gap-2 rounded py-1.5 px-1.5 text-left text-xs"
                        onMouseDown={(e) => e.preventDefault()}
                        onPointerMove={() => setIndexSync(idx())}
                        onClick={() => activateSuggestion(item)}
                      >
                        <Icon
                          icon={
                            item.kind === "remote_search" ||
                            item.kind === "recent_search"
                              ? Search01Icon
                              : Globe02Icon
                          }
                          size={13}
                          strokeWidth={1.75}
                          class="shrink-0 text-muted-foreground"
                        />
                        <span class="truncate font-medium">{item.label}</span>
                        <Show when={item.secondary}>
                          {(sec) => (
                            <span class="truncate text-[11px] text-muted-foreground">
                              {sec()}
                            </span>
                          )}
                        </Show>
                        <Show when={badge()}>
                          {(tag) => (
                            <span class="ml-auto shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                              {tag()}
                            </span>
                          )}
                        </Show>
                      </button>
                      <Show when={item.removableId}>
                        {(remId) => (
                          <button
                            type="button"
                            tabindex="-1"
                            aria-label={`Remove ${item.label} from history`}
                            title="Remove from history (Shift+Backspace)"
                            class="shrink-0 rounded p-1 text-muted-foreground opacity-70 hover:bg-muted hover:text-destructive hover:opacity-100"
                            onMouseDown={(e) => e.preventDefault()}
                            onClick={() => removeHistoryItem(remId())}
                          >
                            <Icon
                              icon={Delete02Icon}
                              size={12}
                              strokeWidth={1.75}
                            />
                          </button>
                        )}
                      </Show>
                    </div>
                  );
                }}
              </For>
            </div>
          </Show>
          <div class="flex items-center justify-between gap-2 border-t border-border/60 bg-muted/30 px-2.5 py-1 text-[11px] text-muted-foreground">
            <button
              type="button"
              tabindex="-1"
              class="hover:text-foreground"
              onMouseDown={(e) => e.preventDefault()}
              onClick={toggleLiveSuggest}
            >
              Live Google suggestions: {liveSuggestEnabled() ? "On" : "Off"}
            </button>
            <Show when={localSuggestions().some((s) => s.removableId !== null)}>
              <button
                type="button"
                tabindex="-1"
                class="hover:text-destructive"
                onMouseDown={(e) => e.preventDefault()}
                onClick={clearAllHistory}
              >
                Clear recent
              </button>
            </Show>
          </div>
        </div>
      </Show>
      <Show when={notice()}>
        <div class="flex items-center gap-1.5 bg-amber-500/8 px-3 py-1 text-[11px] text-amber-600 dark:text-amber-400">
          <span class="truncate">{notice()}</span>
          <button
            type="button"
            onClick={() => setNotice(null)}
            class="ml-auto rounded px-1 text-[10px] opacity-80 hover:bg-accent hover:opacity-100"
          >
            Dismiss
          </button>
        </div>
      </Show>
    </div>
  );
}
