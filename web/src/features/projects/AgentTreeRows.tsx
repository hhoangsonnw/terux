import { For, Show } from "solid-js";
import type { AgentSessionNode, AgentTreeBadge } from "./agentTree";

export type AgentTreeRowsProps = {
  nodes: readonly AgentSessionNode[];
  onSelect: (node: AgentSessionNode) => void;
  depth?: number;
};

function badgeClasses(badge: AgentTreeBadge): string {
  switch (badge) {
    case "Running":
      return "bg-emerald-500/15 text-emerald-300";
    case "Asking":
      return "bg-amber-500/20 text-amber-300";
    case "Finished":
      return "bg-foreground/10 text-foreground/75";
    case "Exited":
      return "bg-foreground/[0.06] text-muted-foreground";
    case "Failed":
      return "bg-rose-500/15 text-rose-300";
  }
}

function dotClasses(badge: AgentTreeBadge): string {
  switch (badge) {
    case "Running":
      return "bg-emerald-400";
    case "Asking":
      return "bg-amber-400";
    case "Finished":
      return "bg-emerald-400/55";
    case "Exited":
      return "bg-muted-foreground/60";
    case "Failed":
      return "bg-rose-400";
  }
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
  return parts.join(" - ");
}

export function AgentTreeRows(props: AgentTreeRowsProps) {
  const depth = () => props.depth ?? 0;

  return (
    <div
      class={
        depth() === 0
          ? "ml-2.5 flex flex-col gap-0.5 border-l border-border/40 pl-2"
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
              class="flex h-6 w-full min-w-0 cursor-pointer items-center gap-1.5 rounded px-1.5 text-left text-[11px] text-foreground/80 transition-colors hover:bg-foreground/[0.05] hover:text-foreground"
            >
              <span
                aria-hidden="true"
                class={`size-1.5 shrink-0 rounded-full ${dotClasses(node().badge)}`}
              />
              <span class="min-w-0 flex-1 truncate">{node().label}</span>
              <span
                class={`shrink-0 rounded px-1 py-px text-[9.5px] font-medium ${badgeClasses(node().badge)}`}
              >
                {node().badge}
              </span>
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
