import { fileUrlToPath } from "@/features/browser/lib/artifact";
import {
  isAllowedExternalUrl,
  normalizeBrowserInput,
  PORT_PRESETS,
  probeUrl,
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
  Globe02Icon,
  Key01Icon,
  LinkSquare02Icon,
  Search01Icon,
} from "@hugeicons/core-free-icons";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";

export function BrowserAddressBar(props: {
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
  onNavigate(url: string): void;
  onBack(): void;
  onForward(): void;
  onReload(): void;
  onStop(): void;
  onToggleFind(): void;
  onToggleDevtools(): void;
  onOpenCredentials(): void;
}) {
  let input!: HTMLInputElement;
  const [draft, setDraft] = createSignal(() => props.url);
  const [notice, setNotice] = createSignal<string | null>(null);
  const [checkingPort, setCheckingPort] = createSignal<number | null>(null);
  const [faviconFailedUrl, setFaviconFailedUrl] = createSignal<string | null>(
    null,
  );
  let request = 0;
  onCleanup(() => {
    ++request;
  });
  onSettled(() => {
    if (!props.url && props.visible) {
      input.focus();
      input.select();
    }
  });

  function submit() {
    ++request;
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
    <div class="shrink-0 border-b border-border/60">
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
            spellcheck={false}
            autocomplete="off"
            class="h-7 w-full bg-muted/60 pr-2 pl-7 text-xs placeholder:text-muted-foreground/70 focus-visible:ring-0"
            onInput={(e) => setDraft(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                submit();
              } else if (e.key === "Escape") {
                e.preventDefault();
                setDraft(props.url);
                setNotice(null);
                input.blur();
              }
            }}
          />
        </div>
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
