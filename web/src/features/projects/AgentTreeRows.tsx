import { For, Match, Show, Switch } from "solid-js";
import { AgentBrandIcon } from "./AgentBrandIcon";
import type { AgentSessionNode, AgentTreeBadge } from "./agentTree";

export type AgentTreeRowsProps = {
  nodes: readonly AgentSessionNode[];
  onSelect: (node: AgentSessionNode) => void;
  depth?: number;
};

function badgeClasses(badge: AgentTreeBadge): string {
  switch (badge) {
    case "Asking":
      return "bg-amber-500/20 text-amber-300";
    case "Failed":
      return "bg-rose-500/15 text-rose-300";
    default:
      return "bg-foreground/10 text-foreground/75";
  }
}

function AgentStatusIcon(props: { badge: AgentTreeBadge }) {
  return (
    <Switch
      fallback={
        <svg
          aria-hidden="true"
          width="14"
          height="14"
          viewBox="0 0 16 16"
          fill="none"
          class="shrink-0 text-muted-foreground/55"
        >
          <circle
            cx="8"
            cy="8"
            r="6"
            stroke="currentColor"
            stroke-width="1.35"
          />
          <path
            d="M5.5 8H10.5"
            stroke="currentColor"
            stroke-width="1.4"
            stroke-linecap="round"
          />
        </svg>
      }
    >
      <Match when={props.badge === "Finished"}>
        <svg
          aria-hidden="true"
          width="14"
          height="14"
          viewBox="0 0 16 16"
          fill="none"
          class="shrink-0 text-emerald-400"
        >
          <circle
            cx="8"
            cy="8"
            r="6"
            stroke="currentColor"
            stroke-width="1.35"
          />
          <path
            d="M5.4 8.2L7.2 9.9L10.7 6.3"
            stroke="currentColor"
            stroke-width="1.45"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
      </Match>

      <Match when={props.badge === "Running"}>
        <svg
          aria-hidden="true"
          width="14"
          height="14"
          viewBox="0 0 16 16"
          fill="none"
          class="shrink-0 animate-spin text-emerald-400"
        >
          <circle
            cx="8"
            cy="8"
            r="6"
            stroke="currentColor"
            stroke-opacity="0.28"
            stroke-width="1.5"
          />
          <path
            d="M8 2A6 6 0 0 1 14 8"
            stroke="currentColor"
            stroke-width="1.6"
            stroke-linecap="round"
          />
        </svg>
      </Match>

      <Match when={props.badge === "Asking"}>
        <svg
          aria-hidden="true"
          width="14"
          height="14"
          viewBox="0 0 16 16"
          fill="none"
          class="shrink-0 text-amber-400"
        >
          <circle
            cx="8"
            cy="8"
            r="6"
            stroke="currentColor"
            stroke-width="1.35"
          />
          <path
            d="M6.6 6.3A1.5 1.5 0 0 1 9.5 6.8C9.5 7.7 8 8 8 9"
            stroke="currentColor"
            stroke-width="1.4"
            stroke-linecap="round"
          />
          <circle cx="8" cy="11.2" r="0.85" fill="currentColor" />
        </svg>
      </Match>

      <Match when={props.badge === "Failed"}>
        <svg
          aria-hidden="true"
          width="14"
          height="14"
          viewBox="0 0 16 16"
          fill="none"
          class="shrink-0 text-rose-400"
        >
          <circle
            cx="8"
            cy="8"
            r="6"
            stroke="currentColor"
            stroke-width="1.35"
          />
          <path
            d="M8 5V8.6"
            stroke="currentColor"
            stroke-width="1.45"
            stroke-linecap="round"
          />
          <circle cx="8" cy="11.1" r="0.85" fill="currentColor" />
        </svg>
      </Match>
    </Switch>
  );
}

function nodeTooltip(node: AgentSessionNode): string {
  const parts = [node.label];
  if (node.agentName && node.agentName !== node.label) {
    parts.push(node.agentName);
  }
  parts.push(node.badge);
  if (node.detail) {
    parts.push(node.detail);
  }
  if (node.ageLabel) {
    parts.push(node.ageLabel);
  }
  return parts.join(" - ");
}

export function AgentTreeRows(props: AgentTreeRowsProps) {
  const depth = () => props.depth ?? 0;

  return (
    <div
      class={
        depth() === 0
          ? "flex flex-col gap-0.5 pl-1"
          : "ml-3 flex flex-col gap-0.5 border-l border-border/35 pl-2"
      }
    >
      <For each={props.nodes} keyed={(node) => node.key}>
        {(node) => (
          <div class="flex flex-col gap-0.5">
            <button
              type="button"
              onClick={() => props.onSelect(node())}
              title={nodeTooltip(node())}
              class="group/agent flex h-6 w-full min-w-0 cursor-pointer items-center gap-1.5 rounded-md px-1.5 text-left text-[11.5px] text-foreground/85 transition-colors hover:bg-foreground/[0.06] hover:text-foreground"
            >
              <AgentStatusIcon badge={node().badge} />
              <AgentBrandIcon agentId={node().agentId} size={14} />
              <span class="min-w-0 flex-1 truncate">{node().label}</span>
              <Show
                when={node().badge === "Asking" || node().badge === "Failed"}
              >
                <span
                  class={`shrink-0 rounded px-1 py-px text-[9.5px] font-medium ${badgeClasses(node().badge)}`}
                >
                  {node().badge}
                </span>
              </Show>
              <Show when={node().ageLabel}>
                {(age) => (
                  <span class="shrink-0 text-[10.5px] tabular-nums text-muted-foreground">
                    {age()}
                  </span>
                )}
              </Show>
            </button>

            <Show when={node().subagents.length > 0}>
              <div class="ml-3 flex flex-col gap-0.5 border-l border-border/35 pl-2">
                <For each={node().subagents} keyed={(sub) => sub.id}>
                  {(sub) => (
                    <div
                      title={sub().message ?? sub().label}
                      class="flex h-5 items-center gap-1.5 px-1.5 text-[10.5px] text-muted-foreground"
                    >
                      <span
                        aria-hidden="true"
                        class={`size-1.5 shrink-0 rounded-full ${
                          sub().badge === "Running"
                            ? "bg-emerald-400"
                            : "bg-muted-foreground/60"
                        }`}
                      />
                      <span class="min-w-0 flex-1 truncate">{sub().label}</span>
                      <span class="shrink-0 text-[9.5px] text-muted-foreground/85">
                        {sub().badge}
                      </span>
                    </div>
                  )}
                </For>
              </div>
            </Show>

            <Show when={node().children.length > 0}>
              <AgentTreeRows
                nodes={node().children}
                onSelect={props.onSelect}
                depth={depth() + 1}
              />
            </Show>
          </div>
        )}
      </For>
    </div>
  );
}
