import {
  commands,
  type SshHostEntry_Serialize as SshHostEntry,
  type WorkspaceEnv,
} from "@/core/commands";
import { Button } from "@/ui/button";
import { Dialog } from "@/ui/dialog";
import { Icon } from "@/ui/Icon";
import { Input } from "@/ui/input";
import { Spinner } from "@/ui/spinner";
import { Delete02Icon } from "@hugeicons/core-free-icons";
import { createSignal, For, onSettled, Show } from "solid-js";

type Props = {
  onConnect: (
    env: WorkspaceEnv,
    remoteCwd: string | null,
    label: string,
  ) => void;
  onDismiss: () => void;
};

function formatHostLabel(
  host: string,
  user?: string | null,
  port?: number | null,
) {
  const target = user ? `${user}@${host}` : host;
  return port && port !== 22 ? `${target}:${port}` : target;
}

export function SshConnectDialog(props: Props) {
  const [hosts, setHosts] = createSignal<SshHostEntry[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [host, setHost] = createSignal("");
  const [user, setUser] = createSignal("");
  const [port, setPort] = createSignal("");
  const [remoteCwd, setRemoteCwd] = createSignal("");
  const [saveHost, setSaveHost] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  let active = true;
  onSettled(() => {
    void (commands.sshListHosts?.() ?? Promise.resolve([]))
      .then((list) => {
        if (active) setHosts(list);
      })
      .catch((cause) => {
        if (active) setError(String(cause));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  });

  function connectEntry(entry: SshHostEntry) {
    props.onConnect(
      {
        kind: "ssh",
        host: entry.host,
        user: entry.user ?? "",
        port: entry.port ?? 0,
      },
      entry.remoteCwd ?? null,
      entry.label || formatHostLabel(entry.host, entry.user, entry.port),
    );
    props.onDismiss();
  }

  async function removeSavedHost(id: string) {
    setError(null);
    try {
      const next = await commands.sshDeleteHost(id);
      if (active) setHosts(next);
    } catch (cause) {
      if (active) setError(String(cause));
    }
  }

  async function submitForm(event: Event) {
    event.preventDefault();
    const trimmedHost = host().trim();
    if (!trimmedHost || busy()) return;
    const trimmedUser = user().trim() || null;
    const trimmedPort = port().trim();
    let parsedPort: number | null = null;
    if (trimmedPort) {
      const num = Number(trimmedPort);
      if (!Number.isInteger(num) || num < 1 || num > 65535) {
        setError("Port must be a whole number between 1 and 65535.");
        return;
      }
      parsedPort = num;
    }
    const trimmedDir = remoteCwd().trim() || null;
    const label = formatHostLabel(trimmedHost, trimmedUser, parsedPort);

    setBusy(true);
    setError(null);
    try {
      if (saveHost()) {
        const next = await commands.sshSaveHost({
          id: "",
          label,
          host: trimmedHost,
          user: trimmedUser,
          port: parsedPort,
          remoteCwd: trimmedDir,
          source: "saved",
        });
        if (active) setHosts(next);
      }
      props.onConnect(
        {
          kind: "ssh",
          host: trimmedHost,
          user: trimmedUser ?? "",
          port: parsedPort ?? 0,
        },
        trimmedDir,
        label,
      );
      props.onDismiss();
    } catch (cause) {
      if (active) setError(String(cause));
    } finally {
      if (active) setBusy(false);
    }
  }

  return (
    <Dialog
      title="Connect to SSH Host"
      wide
      showCloseButton
      onDismiss={props.onDismiss}
    >
      <div class="flex max-h-[70vh] flex-col gap-3 text-xs">
        <Show when={error()}>
          {(msg) => (
            <div
              role="alert"
              class="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive"
            >
              {msg()}
            </div>
          )}
        </Show>

        <div class="flex flex-col gap-1.5">
          <div class="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
            <span>Discovered &amp; Saved Hosts</span>
            <Show when={loading()}>
              <Spinner class="size-3" />
            </Show>
          </div>
          <Show
            when={hosts().length}
            fallback={
              <p class="rounded-md border border-dashed border-border/60 py-3 text-center text-[11px] text-muted-foreground">
                {loading()
                  ? "Scanning ~/.ssh/config..."
                  : "No hosts found in ~/.ssh/config or saved list."}
              </p>
            }
          >
            <div class="max-h-44 space-y-1 overflow-y-auto pr-0.5">
              <For each={hosts()}>
                {(entry) => (
                  <div class="flex items-center gap-1.5 rounded-md border border-border/60 bg-card/50 px-2.5 py-1.5 hover:bg-accent/50">
                    <button
                      type="button"
                      class="flex min-w-0 flex-1 items-center justify-between gap-2 text-left"
                      onClick={() => connectEntry(entry)}
                    >
                      <div class="min-w-0">
                        <div class="truncate font-medium text-foreground">
                          {entry.label}
                        </div>
                        <div class="truncate font-mono text-[10.5px] text-muted-foreground">
                          {formatHostLabel(entry.host, entry.user, entry.port)}
                          {entry.remoteCwd ? ` · ${entry.remoteCwd}` : ""}
                        </div>
                      </div>
                      <span class="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                        {entry.source === "config" ? "ssh config" : "saved"}
                      </span>
                    </button>
                    <Show when={entry.source === "saved"}>
                      <Button
                        type="button"
                        size="icon"
                        variant="ghost"
                        class="size-6 shrink-0 text-muted-foreground hover:text-destructive"
                        title={`Delete ${entry.label}`}
                        aria-label={`Delete ${entry.label}`}
                        onClick={() => void removeSavedHost(entry.id)}
                      >
                        <Icon
                          icon={Delete02Icon}
                          size={12}
                          strokeWidth={1.75}
                        />
                      </Button>
                    </Show>
                  </div>
                )}
              </For>
            </div>
          </Show>
        </div>

        <form
          onSubmit={(e) => void submitForm(e)}
          class="space-y-2 border-t border-border/60 pt-2.5"
        >
          <div class="text-[11px] font-medium text-muted-foreground">
            New Connection
          </div>
          <div class="grid grid-cols-3 gap-2">
            <Input
              aria-label="Host"
              placeholder="Host or alias (e.g. prod)"
              value={host()}
              onInput={(e) => setHost(e.currentTarget.value)}
              class="col-span-2 h-8 text-xs"
            />
            <Input
              aria-label="Port"
              placeholder="Port (22)"
              value={port()}
              onInput={(e) => setPort(e.currentTarget.value)}
              class="h-8 text-xs"
            />
          </div>
          <div class="grid grid-cols-2 gap-2">
            <Input
              aria-label="User"
              placeholder="User (optional)"
              value={user()}
              onInput={(e) => setUser(e.currentTarget.value)}
              class="h-8 text-xs"
            />
            <Input
              aria-label="Remote directory"
              placeholder="Remote directory (optional)"
              value={remoteCwd()}
              onInput={(e) => setRemoteCwd(e.currentTarget.value)}
              class="h-8 text-xs"
            />
          </div>
          <div class="flex items-center justify-between gap-2 pt-1">
            <label class="flex items-center gap-1.5 text-[11px] text-foreground">
              <input
                type="checkbox"
                aria-label="Save host"
                checked={saveHost()}
                onChange={(e) => setSaveHost(e.currentTarget.checked)}
              />
              Save host
            </label>
            <div class="flex items-center gap-2">
              <Button
                type="button"
                size="sm"
                variant="ghost"
                onClick={props.onDismiss}
              >
                Cancel
              </Button>
              <Button
                type="submit"
                size="sm"
                disabled={!host().trim() || busy()}
              >
                Connect
              </Button>
            </div>
          </div>
        </form>
      </div>
    </Dialog>
  );
}
