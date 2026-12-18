import { tabWheelPixels } from "@/features/tabs/tabWheel";
import { Button } from "@/ui/button";
import { Icon } from "@/ui/Icon";
import {
  Cancel01Icon,
  Globe02Icon,
  PlusSignIcon,
} from "@hugeicons/core-free-icons";
import { createSignal, For, Show } from "solid-js";

export type BrowserSubTabSummary = {
  subTabId: number;
  url: string;
  title: string;
  favicon: string | null;
  loading: boolean;
};

function tabDisplayLabel(tab: BrowserSubTabSummary): string {
  const title = tab.title.trim();
  if (title) return title;
  if (!tab.url) return "New Tab";
  if (tab.url.startsWith("file://")) {
    const file = tab.url.split("/").pop();
    return file || "File";
  }
  try {
    const parsed = new URL(tab.url);
    return parsed.host || tab.url;
  } catch {
    return tab.url;
  }
}

export function BrowserTabStrip(props: {
  tabs: readonly BrowserSubTabSummary[];
  activeSubTabId: number;
  onSelect(subTabId: number): void;
  onClose(subTabId: number): void;
  onNewTab(): void;
}) {
  let scrollRef!: HTMLDivElement;
  const [failedFavicons, setFailedFavicons] = createSignal<
    Record<string, true>
  >({});

  return (
    <div class="flex h-7 shrink-0 items-center gap-0.5 border-b border-border/60 bg-card/35 px-1.5 select-none">
      <div
        ref={scrollRef}
        role="tablist"
        aria-label="Browser tabs"
        class="scrollbar-none flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto overflow-y-hidden"
        onWheel={(event) => {
          if (!scrollRef) return;
          const delta = tabWheelPixels(event, scrollRef.clientWidth);
          if (delta === 0) return;
          event.preventDefault();
          scrollRef.scrollLeft += delta;
        }}
      >
        <For each={props.tabs}>
          {(tab) => {
            const isActive = () => tab.subTabId === props.activeSubTabId;
            const label = () => tabDisplayLabel(tab);
            const showFavicon = () =>
              Boolean(tab.favicon) &&
              !failedFavicons()[tab.favicon ?? ""] &&
              !tab.loading;

            return (
              <div
                data-browser-subtab={String(tab.subTabId)}
                class={`group relative flex h-6 max-w-44 min-w-24 shrink-0 items-center rounded-md transition-colors ${
                  isActive()
                    ? "bg-background text-foreground shadow-2xs ring-1 ring-border/70"
                    : "text-muted-foreground hover:bg-accent/50 hover:text-foreground"
                }`}
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={isActive() ? "true" : "false"}
                  title={tab.url ? `${label()} - ${tab.url}` : label()}
                  onClick={() => props.onSelect(tab.subTabId)}
                  onAuxClick={(event) => {
                    if (event.button === 1) {
                      event.preventDefault();
                      props.onClose(tab.subTabId);
                    }
                  }}
                  class="flex min-w-0 flex-1 items-center gap-1.5 py-0.5 pr-1 pl-2 text-left text-[11px] leading-none focus-visible:outline-none"
                >
                  <Show
                    when={!tab.loading}
                    fallback={
                      <span
                        aria-hidden="true"
                        class="size-2.5 shrink-0 animate-pulse rounded-full bg-primary/70"
                      />
                    }
                  >
                    <Show
                      when={showFavicon()}
                      fallback={
                        <Icon
                          icon={Globe02Icon}
                          size={12}
                          strokeWidth={1.75}
                          class="shrink-0 opacity-75"
                        />
                      }
                    >
                      <img
                        src={tab.favicon ?? ""}
                        alt=""
                        class="size-3 shrink-0 rounded-xs object-contain"
                        onError={() => {
                          const src = tab.favicon;
                          if (!src) return;
                          setFailedFavicons((prev) =>
                            prev[src] ? prev : { ...prev, [src]: true },
                          );
                        }}
                      />
                    </Show>
                  </Show>
                  <span class="truncate font-medium">{label()}</span>
                </button>
                <button
                  type="button"
                  aria-label={`Close tab ${label()}`}
                  title="Close tab (Cmd+W)"
                  onClick={(event) => {
                    event.stopPropagation();
                    props.onClose(tab.subTabId);
                  }}
                  class={`mr-1 flex size-4 shrink-0 items-center justify-center rounded-xs text-muted-foreground transition-opacity hover:bg-muted hover:text-foreground ${
                    isActive()
                      ? "opacity-80 hover:opacity-100"
                      : "opacity-0 group-hover:opacity-80 hover:opacity-100 focus-visible:opacity-100"
                  }`}
                >
                  <Icon icon={Cancel01Icon} size={10} strokeWidth={1.85} />
                </button>
              </div>
            );
          }}
        </For>
      </div>
      <Button
        type="button"
        variant="ghost"
        size="icon"
        aria-label="New browser tab"
        title="New tab in this browser window (Cmd+T)"
        onClick={() => props.onNewTab()}
        class="size-6 shrink-0 rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
      >
        <Icon icon={PlusSignIcon} size={13} strokeWidth={1.85} />
      </Button>
    </div>
  );
}
