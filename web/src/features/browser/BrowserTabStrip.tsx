import { tabWheelPixels } from "@/features/tabs/tabWheel";
import { Icon } from "@/ui/Icon";
import {
  Cancel01Icon,
  Globe02Icon,
  PlusSignIcon,
} from "@hugeicons/core-free-icons";
import { createEffect, createSignal, For, Show } from "solid-js";

export type BrowserSubTabSummary = {
  subTabId: number;
  url: string;
  title: string;
  favicon: string | null;
  loading: boolean;
  sleeping?: boolean;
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

  createEffect(
    () => props.activeSubTabId,
    (activeId) => {
      queueMicrotask(() => {
        scrollRef
          ?.querySelector?.(`[data-browser-subtab="${activeId}"]`)
          ?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
      });
    },
  );

  return (
    <div
      role="toolbar"
      aria-label="Browser tab strip"
      data-browser-tabstrip=""
      onDblClick={(event) => {
        if (event.target === event.currentTarget) props.onNewTab();
      }}
      class="@container/strip flex h-7 w-full min-w-0 shrink-0 items-center gap-0.5 border-b border-border/60 bg-card/35 px-1 select-none @[24rem]/strip:px-1.5"
    >
      <div
        ref={scrollRef}
        role="tablist"
        aria-label="Browser tabs"
        class="no-scrollbar flex min-w-0 shrink items-center gap-0.5 overflow-x-auto overflow-y-hidden"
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
                class={`group relative flex h-6 w-28 max-w-28 min-w-12 shrink items-center rounded-md transition-colors @[24rem]/strip:w-36 @[24rem]/strip:max-w-36 @[24rem]/strip:min-w-14 @[40rem]/strip:w-44 @[40rem]/strip:max-w-44 ${
                  isActive()
                    ? "bg-background text-foreground shadow-2xs ring-1 ring-border/70"
                    : "text-muted-foreground hover:bg-accent/50 hover:text-foreground"
                }`}
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={isActive() ? "true" : "false"}
                  title={(() => {
                    const base = tab.url ? `${label()} - ${tab.url}` : label();
                    return tab.sleeping ? `${base} (sleeping)` : base;
                  })()}
                  onClick={() => props.onSelect(tab.subTabId)}
                  onAuxClick={(event) => {
                    if (event.button === 1) {
                      event.preventDefault();
                      props.onClose(tab.subTabId);
                    }
                  }}
                  class={`flex h-full min-w-0 flex-1 items-center gap-1 py-0.5 pl-1.5 text-left text-[11px] leading-none focus-visible:outline-none @[24rem]/strip:gap-1.5 @[24rem]/strip:pl-2 ${
                    isActive()
                      ? "pr-5"
                      : "pr-1.5 group-focus-within:pr-5 group-hover:pr-5"
                  } ${tab.sleeping && !isActive() ? "opacity-65" : ""}`}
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
                  class={`absolute top-1/2 right-1 flex size-4 -translate-y-1/2 items-center justify-center rounded-xs text-muted-foreground transition-opacity hover:bg-muted hover:text-foreground ${
                    isActive()
                      ? "opacity-80 hover:opacity-100"
                      : "opacity-0 group-focus-within:opacity-80 group-hover:opacity-80 hover:opacity-100"
                  }`}
                >
                  <Icon icon={Cancel01Icon} size={10} strokeWidth={1.85} />
                </button>
              </div>
            );
          }}
        </For>
      </div>
      <button
        type="button"
        aria-label="New browser tab"
        title="New tab in this browser window (Cmd+T)"
        onClick={() => props.onNewTab()}
        class="flex size-5 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors outline-none hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50 @[24rem]/strip:size-6"
      >
        <Icon icon={PlusSignIcon} size={13} strokeWidth={1.85} />
      </button>
    </div>
  );
}
