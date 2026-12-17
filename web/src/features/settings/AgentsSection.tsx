import {
  type AgentProfile as Agent,
  type AgentProfileIcon as AgentIconId,
  type AssistantLibraryEdit,
  type AssistantLibrarySnapshot,
  commands,
  type McpServerConfig_Serialize as McpServer,
  type McpServerStatus_Serialize as McpStatus,
  type PromptSnippet as Snippet,
} from "@/core/settingsBindings";
import { useTopic } from "@/core/state";
import { cn } from "@/core/utils";
import {
  BUILTIN_AGENTS,
  isValidHandle,
  newAgentId,
  newSnippetId,
  normalizeHandle,
} from "@/features/chat";
import { Button } from "@/ui/button";
import { Dialog } from "@/ui/dialog";
import { Icon } from "@/ui/Icon";
import { Input } from "@/ui/input";
import { Textarea } from "@/ui/textarea";
import {
  AbsoluteIcon,
  Add01Icon,
  CheckmarkCircle02Icon,
  CodeIcon,
  Delete02Icon,
  Edit02Icon,
  PaintBrush04Icon,
  PencilEdit02Icon,
  ShieldUserIcon,
  SparklesIcon,
} from "@hugeicons/core-free-icons";
import { listen } from "@tauri-apps/api/event";
import {
  createSignal,
  type Element,
  For,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { describeError, SectionHeader, useSettings } from "./form";

const AGENT_ICONS = {
  coder: CodeIcon,
  architect: AbsoluteIcon,
  reviewer: PencilEdit02Icon,
  security: ShieldUserIcon,
  designer: PaintBrush04Icon,
  spark: SparklesIcon,
};
const ICON_OPTIONS: AgentIconId[] = [
  "coder",
  "architect",
  "reviewer",
  "security",
  "designer",
  "spark",
];

export function AgentsSection() {
  const form = useSettings();
  const topic = useTopic("settings:assistant-library") as {
    readonly value?: AssistantLibrarySnapshot;
  };
  const customAgents = () => topic.value?.profiles ?? [];
  const snippets = () => topic.value?.snippets ?? [];
  const change = (edit: AssistantLibraryEdit) =>
    commands.settingsAssistantLibrary(edit);
  onSettled(() => {
    let active = true;
    const refresh = () => {
      if (active) form.submit(() => commands.settingsAssistantLibrary(null));
    };
    // Refresh when another window changes the assistant library.
    const listeners = [
      "terax://ai-agents-changed",
      "terax://ai-snippets-changed",
    ].map((event) => listen(event, refresh));
    form.submit(async () => {
      await Promise.all(listeners);
      if (active) await commands.settingsAssistantLibrary(null);
    });
    return () => {
      active = false;
      for (const listener of listeners)
        void listener.then((stop) => stop()).catch(console.error);
    };
  });
  const [editingAgent, setEditingAgent] = createSignal<Agent | null>(null);
  const [editingSnippet, setEditingSnippet] = createSignal<Snippet | null>(
    null,
  );
  const [mcpServers, setMcpServers] = createSignal<McpServer[]>([]);
  const [mcpStatuses, setMcpStatuses] = createSignal<McpStatus[]>([]);
  const [mcpRefreshing, setMcpRefreshing] = createSignal(false);
  const [editingMcp, setEditingMcp] = createSignal<{
    server: McpServer;
    isNew: boolean;
  } | null>(null);

  async function refreshMcp(force: boolean) {
    setMcpRefreshing(true);
    try {
      const [servers, statuses] = await Promise.all([
        commands.aiMcpList(),
        commands.aiMcpStatus(force),
      ]);
      setMcpServers(servers);
      setMcpStatuses(statuses);
    } finally {
      setMcpRefreshing(false);
    }
  }

  onSettled(() => {
    void refreshMcp(false).catch(() => {});
  });

  async function saveMcpList(next: McpServer[]) {
    const statuses = await commands.aiMcpSave(next);
    setMcpServers(next);
    setMcpStatuses(statuses);
  }

  function statusFor(id: string) {
    return mcpStatuses().find((item) => item.id === id);
  }
  return (
    <div class="flex flex-col gap-7">
      <SectionHeader
        title="Agents"
        description="Personas and snippets the AI uses. Switch agents from the input bar."
      />

      <CustomInstructionsBlock value={form.prefs.customInstructions} />

      <section class="flex flex-col gap-2">
        <div class="flex items-center justify-between">
          <Label>Agents</Label>
          <Button
            size="sm"
            variant="outline"
            class="h-7 gap-1.5 px-2 text-[11px]"
            onClick={() =>
              setEditingAgent({
                id: newAgentId(),
                name: "New agent",
                description: "",
                instructions: "",
                icon: "spark",
                builtIn: false,
              })
            }
          >
            <Icon icon={Add01Icon} size={12} strokeWidth={1.75} />
            New agent
          </Button>
        </div>
        <div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <For each={[...BUILTIN_AGENTS, ...customAgents()]}>
            {(a) => (
              <AgentCard
                agent={a}
                active={a.id === topic.value?.activeId}
                onActivate={() =>
                  form.submit(() =>
                    change({ kind: "selectProfile", value: a.id }),
                  )
                }
                onEdit={a.builtIn ? null : () => setEditingAgent(a)}
                onDelete={
                  a.builtIn
                    ? null
                    : () =>
                        form.submit(() =>
                          change({ kind: "deleteProfile", value: a.id }),
                        )
                }
              />
            )}
          </For>
        </div>
      </section>

      <section class="flex flex-col gap-2">
        <div class="flex items-center justify-between">
          <div class="flex flex-col">
            <Label>Snippets</Label>
            <span class="text-[10.5px] text-muted-foreground">
              Reusable instructions you can drop into any prompt with{" "}
              <code class="rounded bg-muted/50 px-1 font-mono">#handle</code>.
            </span>
          </div>
          <Button
            size="sm"
            variant="outline"
            class="h-7 gap-1.5 px-2 text-[11px]"
            onClick={() =>
              setEditingSnippet({
                id: newSnippetId(),
                handle: "",
                name: "",
                description: "",
                content: "",
              })
            }
          >
            <Icon icon={Add01Icon} size={12} strokeWidth={1.75} />
            New snippet
          </Button>
        </div>

        {snippets().length === 0 ? (
          <div class="rounded-lg border border-dashed border-border/60 bg-card/30 px-4 py-6 text-center text-[11px] text-muted-foreground">
            No snippets yet. Create one and insert it with{" "}
            <code class="font-mono">#handle</code> in the AI input.
          </div>
        ) : (
          <ul class="flex flex-col gap-1.5">
            <For each={snippets()}>
              {(s) => (
                <li class="flex items-center gap-2 rounded-lg border border-border/60 bg-card/60 px-3 py-2">
                  <code class="rounded bg-muted/50 px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                    #{s.handle}
                  </code>
                  <div class="flex min-w-0 flex-1 flex-col">
                    <span class="truncate text-[12px] font-medium">
                      {s.name}
                    </span>
                    {s.description ? (
                      <span class="truncate text-[10.5px] text-muted-foreground">
                        {s.description}
                      </span>
                    ) : null}
                  </div>
                  <Button
                    size="icon"
                    variant="ghost"
                    class="size-7"
                    onClick={() => setEditingSnippet(s)}
                    title="Edit"
                  >
                    <Icon icon={Edit02Icon} size={12} strokeWidth={1.75} />
                  </Button>
                  <Button
                    size="icon"
                    variant="ghost"
                    class="size-7 text-muted-foreground hover:text-destructive"
                    onClick={() =>
                      form.submit(() =>
                        change({ kind: "deleteSnippet", value: s.id }),
                      )
                    }
                    title="Delete"
                  >
                    <Icon icon={Delete02Icon} size={12} strokeWidth={1.75} />
                  </Button>
                </li>
              )}
            </For>
          </ul>
        )}
      </section>

      <section class="flex flex-col gap-2">
        <div class="flex items-center justify-between gap-2">
          <div class="flex flex-col">
            <Label>MCP Servers</Label>
            <span class="text-[10.5px] text-muted-foreground">
              External stdio commands or Streamable HTTP endpoints exposed as
              tools in AI chat.
            </span>
          </div>
          <div class="flex items-center gap-1.5">
            <Button
              size="sm"
              variant="ghost"
              class="h-7 px-2 text-[11px]"
              disabled={mcpRefreshing()}
              onClick={() => form.submit(() => refreshMcp(true))}
            >
              Refresh
            </Button>
            <Button
              size="sm"
              variant="outline"
              class="h-7 gap-1.5 px-2 text-[11px]"
              onClick={() =>
                setEditingMcp({
                  isNew: true,
                  server: {
                    id: "",
                    name: "",
                    enabled: true,
                    transport: {
                      kind: "stdio",
                      command: "",
                      args: [],
                      env: {},
                    },
                  },
                })
              }
            >
              <Icon icon={Add01Icon} size={12} strokeWidth={1.75} />
              Add server
            </Button>
          </div>
        </div>

        {mcpServers().length === 0 ? (
          <div class="rounded-lg border border-dashed border-border/60 bg-card/30 px-4 py-6 text-center text-[11px] text-muted-foreground">
            No MCP servers configured. Add a stdio or HTTP server to attach
            external tools.
          </div>
        ) : (
          <ul class="flex flex-col gap-1.5">
            <For each={mcpServers()}>
              {(server) => {
                const status = () => statusFor(server.id);
                const summary = () => {
                  if (!server.enabled) return "Disabled";
                  const current = status();
                  if (!current) return "Checking...";
                  if (current.error) return current.error;
                  if (current.connected) {
                    return `Connected (${current.tools.length} tools)`;
                  }
                  return "Disconnected";
                };
                return (
                  <li class="flex items-center gap-2 rounded-lg border border-border/60 bg-card/60 px-3 py-2">
                    <span class="rounded bg-muted/50 px-1.5 py-0.5 font-mono text-[10px] uppercase text-muted-foreground">
                      {server.transport.kind}
                    </span>
                    <div class="flex min-w-0 flex-1 flex-col">
                      <span class="truncate text-[12px] font-medium">
                        {server.name}
                      </span>
                      <span
                        class={cn(
                          "truncate text-[10.5px]",
                          status()?.error
                            ? "text-destructive"
                            : "text-muted-foreground",
                        )}
                        title={summary()}
                      >
                        {summary()}
                      </span>
                    </div>
                    <Button
                      size="xs"
                      variant="ghost"
                      class="h-7 px-2 text-[11px]"
                      onClick={() =>
                        form.submit(() =>
                          saveMcpList(
                            mcpServers().map((item) =>
                              item.id === server.id
                                ? { ...item, enabled: !item.enabled }
                                : item,
                            ),
                          ),
                        )
                      }
                    >
                      {server.enabled ? "Disable" : "Enable"}
                    </Button>
                    <Button
                      size="icon"
                      variant="ghost"
                      class="size-7"
                      onClick={() => setEditingMcp({ server, isNew: false })}
                      title="Edit"
                    >
                      <Icon icon={Edit02Icon} size={12} strokeWidth={1.75} />
                    </Button>
                    <Button
                      size="icon"
                      variant="ghost"
                      class="size-7 text-muted-foreground hover:text-destructive"
                      onClick={() =>
                        form.submit(() =>
                          saveMcpList(
                            mcpServers().filter(
                              (item) => item.id !== server.id,
                            ),
                          ),
                        )
                      }
                      title="Delete"
                    >
                      <Icon icon={Delete02Icon} size={12} strokeWidth={1.75} />
                    </Button>
                  </li>
                );
              }}
            </For>
          </ul>
        )}
      </section>

      <Show when={editingAgent()} keyed>
        {(agent) => (
          <AgentEditorDialog
            agent={agent}
            existing={customAgents()}
            onClose={() =>
              setEditingAgent((current) => (current === agent ? null : current))
            }
            onSave={(a) => change({ kind: "saveProfile", value: a })}
          />
        )}
      </Show>
      <Show when={editingSnippet()} keyed>
        {(snippet) => (
          <SnippetEditorDialog
            snippet={snippet}
            existing={snippets()}
            onClose={() =>
              setEditingSnippet((current) =>
                current === snippet ? null : current,
              )
            }
            onSave={(s) => change({ kind: "saveSnippet", value: s })}
          />
        )}
      </Show>
      <Show when={editingMcp()} keyed>
        {(entry) => (
          <McpServerEditorDialog
            server={entry.server}
            isNew={entry.isNew}
            existingIds={mcpServers().map((item) => item.id)}
            onClose={() =>
              setEditingMcp((current) => (current === entry ? null : current))
            }
            onSave={(saved) =>
              saveMcpList(
                entry.isNew
                  ? [...mcpServers(), saved]
                  : mcpServers().map((item) =>
                      item.id === saved.id ? saved : item,
                    ),
              )
            }
          />
        )}
      </Show>
    </div>
  );
}

function AgentCard(props: {
  agent: Agent;
  active: boolean;
  onActivate: () => void;
  onEdit: (() => void) | null;
  onDelete: (() => void) | null;
}) {
  const icon = () => AGENT_ICONS[props.agent.icon] ?? SparklesIcon;
  return (
    <div
      class={cn(
        "group relative flex flex-col gap-1.5 rounded-lg border bg-card/60 px-3 py-2.5 transition-colors",
        props.active
          ? "border-foreground/30 ring-1 ring-foreground/10"
          : "border-border/60 hover:border-border",
      )}
    >
      <div class="flex items-start gap-2">
        <div class="flex size-7 shrink-0 items-center justify-center rounded-md bg-muted/40">
          <Icon icon={icon()} size={14} strokeWidth={1.5} />
        </div>
        <div class="flex min-w-0 flex-1 flex-col">
          <span class="flex items-center gap-1.5 text-[12.5px] font-medium">
            {props.agent.name}
            {props.agent.builtIn ? (
              <span class="rounded bg-muted/50 px-1 py-0.5 text-[9px] tracking-wide text-muted-foreground uppercase">
                Built-in
              </span>
            ) : null}
          </span>
          <span class="line-clamp-2 text-[10.5px] leading-relaxed text-muted-foreground">
            {props.agent.description}
          </span>
        </div>
      </div>
      <div class="mt-0.5 flex items-center justify-between gap-1">
        <Button
          size="sm"
          variant={props.active ? "default" : "outline"}
          onClick={props.onActivate}
          class="h-6 gap-1 px-2 text-[10.5px]"
        >
          {props.active ? (
            <>
              <Icon icon={CheckmarkCircle02Icon} size={10} strokeWidth={2} />
              Active
            </>
          ) : (
            "Use agent"
          )}
        </Button>
        <div class="flex gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
          {props.onEdit ? (
            <Button
              size="icon"
              variant="ghost"
              class="size-6"
              onClick={() => props.onEdit?.()}
              title="Edit"
            >
              <Icon icon={Edit02Icon} size={11} strokeWidth={1.75} />
            </Button>
          ) : null}
          {props.onDelete ? (
            <Button
              size="icon"
              variant="ghost"
              class="size-6 text-muted-foreground hover:text-destructive"
              onClick={() => props.onDelete?.()}
              title="Delete"
            >
              <Icon icon={Delete02Icon} size={11} strokeWidth={1.75} />
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}

function AgentEditorDialog(props: {
  agent: Agent;
  existing: Agent[];
  onClose: () => void;
  onSave: (a: Agent) => Promise<unknown>;
}) {
  const [draft, setDraft] = createSignal<Agent>(
    untrack(() => ({ ...props.agent })),
  );

  const isNew = () => !props.existing.some((a) => a.id === draft().id);
  const canSave = () =>
    draft().name.trim().length > 0 && draft().instructions.trim().length > 0;

  return (
    <Dialog
      class="sm:max-w-lg"
      onDismiss={props.onClose}
      title={isNew() ? "New agent" : "Edit agent"}
    >
      <div class="-mx-2 max-h-[calc(100vh-14rem)] overflow-y-auto px-2 flex flex-col gap-3">
        <div class="flex gap-2">
          <div class="flex flex-col gap-1">
            <Label>Icon</Label>
            <div class="flex flex-wrap gap-1">
              {ICON_OPTIONS.map((id) => {
                const optionIcon = AGENT_ICONS[id] ?? SparklesIcon;
                const active = () => draft().icon === id;
                return (
                  <button
                    type="button"
                    aria-label={id}
                    aria-pressed={active() ? "true" : "false"}
                    onClick={() => setDraft({ ...draft(), icon: id })}
                    class={cn(
                      "flex size-7 items-center justify-center rounded-md border transition-colors",
                      active()
                        ? "border-foreground/40 bg-accent"
                        : "border-border/60 hover:bg-accent/40",
                    )}
                  >
                    <Icon icon={optionIcon} size={13} strokeWidth={1.75} />
                  </button>
                );
              })}
            </div>
          </div>
          <div class="flex flex-1 flex-col gap-1">
            <Label>Name</Label>
            <Input
              aria-label="Name"
              value={draft().name}
              onInput={(e) =>
                setDraft({ ...draft(), name: e.currentTarget.value })
              }
              class="h-8 text-[12px]"
              placeholder="e.g. Test Engineer"
            />
          </div>
        </div>
        <div class="flex flex-col gap-1">
          <Label>Description</Label>
          <Input
            aria-label="Description"
            value={draft().description}
            onInput={(e) =>
              setDraft({ ...draft(), description: e.currentTarget.value })
            }
            placeholder="One line — shown in the agent picker"
            class="h-8 text-[12px]"
          />
        </div>
        <div class="flex flex-col gap-1">
          <Label>Instructions</Label>
          <Textarea
            aria-label="Instructions"
            value={draft().instructions}
            onInput={(e) =>
              setDraft({ ...draft(), instructions: e.currentTarget.value })
            }
            placeholder="Persona & rules. Appended to Terux's core system prompt."
            class="min-h-40 resize-y text-[12px] leading-relaxed"
          />
        </div>
      </div>
      <EditorActions
        canSave={canSave()}
        onSave={() => props.onSave(draft())}
        onClose={props.onClose}
      />
    </Dialog>
  );
}

function SnippetEditorDialog(props: {
  snippet: Snippet;
  existing: Snippet[];
  onClose: () => void;
  onSave: (s: Snippet) => Promise<unknown>;
}) {
  const [draft, setDraft] = createSignal<Snippet>(
    untrack(() => ({ ...props.snippet })),
  );

  const handleErr = () =>
    !draft().handle
      ? "Required."
      : !isValidHandle(draft().handle)
        ? "Lowercase letters, digits, and dashes only."
        : props.existing.some(
              (s) => s.id !== draft().id && s.handle === draft().handle,
            )
          ? "Already in use."
          : null;
  const canSave = () =>
    !handleErr() &&
    draft().name.trim().length > 0 &&
    draft().content.trim().length > 0;

  return (
    <Dialog
      class="sm:max-w-lg"
      onDismiss={props.onClose}
      title={
        props.existing.some((s) => s.id === draft().id)
          ? "Edit snippet"
          : "New snippet"
      }
    >
      <div class="-mx-2 max-h-[calc(100vh-14rem)] overflow-y-auto px-2 flex flex-col gap-3">
        <div class="flex gap-2">
          <div class="flex w-32 flex-col gap-1">
            <Label>Handle</Label>
            <div class="relative">
              <span class="absolute top-1/2 left-2 -translate-y-1/2 font-mono text-[11.5px] text-muted-foreground">
                #
              </span>
              <Input
                aria-label="Handle"
                value={draft().handle}
                onInput={(e) =>
                  setDraft({
                    ...draft(),
                    handle: normalizeHandle(e.currentTarget.value),
                  })
                }
                placeholder="review"
                class="h-8 pl-5 font-mono text-[11.5px]"
              />
            </div>
            {handleErr() ? (
              <span class="text-[10px] text-destructive">{handleErr()}</span>
            ) : null}
          </div>
          <div class="flex flex-1 flex-col gap-1">
            <Label>Name</Label>
            <Input
              aria-label="Name"
              value={draft().name}
              onInput={(e) =>
                setDraft({ ...draft(), name: e.currentTarget.value })
              }
              placeholder="e.g. Pre-merge review checklist"
              class="h-8 text-[12px]"
            />
          </div>
        </div>
        <div class="flex flex-col gap-1">
          <Label>Description</Label>
          <Input
            aria-label="Description"
            value={draft().description}
            onInput={(e) =>
              setDraft({ ...draft(), description: e.currentTarget.value })
            }
            placeholder="One line — shown in the # picker"
            class="h-8 text-[12px]"
          />
        </div>
        <div class="flex flex-col gap-1">
          <Label>Content</Label>
          <Textarea
            aria-label="Content"
            value={draft().content}
            onInput={(e) =>
              setDraft({ ...draft(), content: e.currentTarget.value })
            }
            placeholder="Inserted into the prompt as a <snippet> block when you use #handle."
            class="min-h-40 resize-y font-mono text-[11.5px] leading-relaxed"
          />
        </div>
      </div>
      <EditorActions
        canSave={canSave()}
        onSave={() => props.onSave(draft())}
        onClose={props.onClose}
      />
    </Dialog>
  );
}

function EditorActions(props: {
  canSave: boolean;
  onSave: () => Promise<unknown>;
  onClose: () => void;
}) {
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal("");
  async function save() {
    if (!props.canSave || saving()) return;
    setSaving(true);
    setError("");
    try {
      await props.onSave();
      props.onClose();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setSaving(false);
    }
  }
  return (
    <>
      <Show when={error()}>
        <p role="alert" class="text-[11px] text-destructive">
          {error()}
        </p>
      </Show>
      <div class="flex justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={props.onClose}>
          Cancel
        </Button>
        <Button
          size="sm"
          disabled={!props.canSave || saving()}
          onClick={() => void save()}
        >
          Save
        </Button>
      </div>
    </>
  );
}

function CustomInstructionsBlock(props: { value: string }) {
  const form = useSettings();
  const [draft, setDraft] = createSignal<string | undefined>(undefined);
  const text = () => draft() ?? props.value;
  return (
    <div class="flex flex-col gap-2">
      <div class="flex items-center justify-between">
        <Label>Custom instructions</Label>
        <Show when={text() || draft() !== undefined}>
          <Button
            size="xs"
            onClick={() => {
              const value = text();
              form.submit(async () => {
                await form.update(
                  { customInstructions: value },
                  undefined,
                  null,
                );
                if (draft() === value) setDraft(undefined);
              });
            }}
          >
            Save
          </Button>
        </Show>
      </div>
      <Textarea
        aria-label="Custom instructions"
        value={text()}
        onInput={(e) => setDraft(e.currentTarget.value)}
        placeholder="e.g. Always reply in concise bullet points. Prefer pnpm over npm. My machine is an M-series Mac."
        class="min-h-[100px] resize-y bg-card/60 font-sans text-[12px] leading-relaxed border border-border"
      />
    </div>
  );
}
function Label(props: { children: Element }) {
  return (
    <span class="text-[11px] font-medium tracking-tight text-muted-foreground">
      {props.children}
    </span>
  );
}

function parseKeyValueLines(raw: string, separator: "=" | ":") {
  const record: Record<string, string> = {};
  for (const line of raw.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const index = trimmed.indexOf(separator);
    if (index <= 0) continue;
    const key = trimmed.slice(0, index).trim();
    const value = trimmed.slice(index + 1).trim();
    if (key) record[key] = value;
  }
  return record;
}

function formatKeyValueLines(
  record: Record<string, string>,
  separator: "=" | ":",
) {
  return Object.entries(record)
    .map(([key, value]) =>
      separator === "=" ? `${key}=${value}` : `${key}: ${value}`,
    )
    .join("\n");
}

function generateMcpId(name: string, existingIds: readonly string[]) {
  const base =
    name
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 40) || "mcp-server";
  if (!existingIds.includes(base)) return base;
  let suffix = 2;
  while (existingIds.includes(`${base}-${suffix}`)) suffix += 1;
  return `${base}-${suffix}`;
}

function McpServerEditorDialog(props: {
  server: McpServer;
  isNew: boolean;
  existingIds: readonly string[];
  onClose: () => void;
  onSave: (server: McpServer) => Promise<unknown>;
}) {
  const initialTransport = untrack(() => props.server.transport);
  const [name, setName] = createSignal(untrack(() => props.server.name));
  const [enabled, setEnabled] = createSignal(
    untrack(() => props.server.enabled),
  );
  const [kind, setKind] = createSignal<"stdio" | "http">(initialTransport.kind);
  const [command, setCommand] = createSignal(
    initialTransport.kind === "stdio" ? initialTransport.command : "",
  );
  const [argsText, setArgsText] = createSignal(
    initialTransport.kind === "stdio" ? initialTransport.args.join(" ") : "",
  );
  const [envText, setEnvText] = createSignal(
    initialTransport.kind === "stdio"
      ? formatKeyValueLines(initialTransport.env, "=")
      : "",
  );
  const [url, setUrl] = createSignal(
    initialTransport.kind === "http" ? initialTransport.url : "",
  );
  const [headersText, setHeadersText] = createSignal(
    initialTransport.kind === "http"
      ? formatKeyValueLines(initialTransport.headers, ":")
      : "",
  );

  const canSave = () => {
    if (!name().trim()) return false;
    return kind() === "stdio"
      ? command().trim().length > 0
      : url().trim().length > 0;
  };

  function build(): McpServer {
    const serverName = name().trim();
    const id = props.isNew
      ? generateMcpId(serverName, props.existingIds)
      : props.server.id;
    const args = argsText()
      .split(/\s+/)
      .map((part) => part.trim())
      .filter(Boolean);
    return {
      id,
      name: serverName,
      enabled: enabled(),
      transport:
        kind() === "stdio"
          ? {
              kind: "stdio",
              command: command().trim(),
              args,
              env: parseKeyValueLines(envText(), "="),
            }
          : {
              kind: "http",
              url: url().trim(),
              headers: parseKeyValueLines(headersText(), ":"),
            },
    };
  }

  return (
    <Dialog
      title={props.isNew ? "Add MCP server" : "Edit MCP server"}
      onDismiss={props.onClose}
    >
      <div class="flex flex-col gap-3">
        <div class="flex flex-col gap-1">
          <Label>Name</Label>
          <Input
            aria-label="Server name"
            value={name()}
            onInput={(e) => setName(e.currentTarget.value)}
            placeholder="e.g. Filesystem or Docs"
          />
        </div>
        <div class="flex items-center justify-between gap-2">
          <div class="flex items-center gap-1.5">
            <Button
              type="button"
              size="xs"
              variant={kind() === "stdio" ? "secondary" : "outline"}
              onClick={() => setKind("stdio")}
            >
              Stdio
            </Button>
            <Button
              type="button"
              size="xs"
              variant={kind() === "http" ? "secondary" : "outline"}
              onClick={() => setKind("http")}
            >
              HTTP
            </Button>
          </div>
          <label class="flex items-center gap-1.5 text-[11px] text-foreground">
            <input
              type="checkbox"
              aria-label="Enabled"
              checked={enabled()}
              onChange={(e) => setEnabled(e.currentTarget.checked)}
            />
            Enabled
          </label>
        </div>

        <Show
          when={kind() === "stdio"}
          fallback={
            <>
              <div class="flex flex-col gap-1">
                <Label>Server URL</Label>
                <Input
                  aria-label="Server URL"
                  value={url()}
                  onInput={(e) => setUrl(e.currentTarget.value)}
                  placeholder="https://example.com/mcp"
                  class="font-mono text-[11.5px]"
                />
              </div>
              <div class="flex flex-col gap-1">
                <Label>Headers (optional, Key: Value per line)</Label>
                <Textarea
                  aria-label="HTTP headers"
                  value={headersText()}
                  onInput={(e) => setHeadersText(e.currentTarget.value)}
                  placeholder="Authorization: Bearer ..."
                  class="min-h-20 resize-y font-mono text-[11px]"
                />
              </div>
            </>
          }
        >
          <div class="flex flex-col gap-1">
            <Label>Command</Label>
            <Input
              aria-label="Command"
              value={command()}
              onInput={(e) => setCommand(e.currentTarget.value)}
              placeholder="npx"
              class="font-mono text-[11.5px]"
            />
          </div>
          <div class="flex flex-col gap-1">
            <Label>Arguments (space-separated)</Label>
            <Input
              aria-label="Arguments"
              value={argsText()}
              onInput={(e) => setArgsText(e.currentTarget.value)}
              placeholder="-y @modelcontextprotocol/server-everything"
              class="font-mono text-[11.5px]"
            />
          </div>
          <div class="flex flex-col gap-1">
            <Label>Environment variables (KEY=VALUE per line)</Label>
            <Textarea
              aria-label="Environment variables"
              value={envText()}
              onInput={(e) => setEnvText(e.currentTarget.value)}
              placeholder="API_TOKEN=..."
              class="min-h-20 resize-y font-mono text-[11px]"
            />
          </div>
        </Show>
      </div>
      <EditorActions
        canSave={canSave()}
        onSave={() => props.onSave(build())}
        onClose={props.onClose}
      />
    </Dialog>
  );
}
