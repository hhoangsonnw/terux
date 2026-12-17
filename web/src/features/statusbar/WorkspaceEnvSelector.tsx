import { MenuItem, MenuSeparator } from "@/ui/menu-items";
import {
  commands,
  type SshHostEntry_Serialize as SshHostEntry,
  type WorkspaceEnv,
  type WslDistro,
} from "@/core/commands";
import { IS_WINDOWS } from "@/core/platform";
import { DropdownMenu } from "@/ui/menu-popup";
import { Icon } from "@/ui/Icon";
import { Refresh01Icon, ServerStack03Icon } from "@hugeicons/core-free-icons";
import { createSignal, For, onCleanup, Show } from "solid-js";

export function WorkspaceEnvSelector(props: {
  environment?: WorkspaceEnv | null;
  onSelect: (env: WorkspaceEnv) => void;
  onOpenSsh?: () => void;
}) {
  const [distros, setDistros] = createSignal<WslDistro[]>([]);
  const [sshHosts, setSshHosts] = createSignal<SshHostEntry[]>([]);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal(false);
  let active = true;
  onCleanup(() => {
    active = false;
  });

  async function refresh() {
    if (loading()) return;
    setLoading(true);
    setError(false);
    try {
      const [nextDistros, nextSsh] = await Promise.all([
        IS_WINDOWS ? commands.wslListDistros() : Promise.resolve([]),
        commands.sshListHosts?.().catch(() => []) ?? Promise.resolve([]),
      ]);
      if (active) {
        setDistros(nextDistros);
        setSshHosts(nextSsh);
      }
    } catch {
      if (active) setError(true);
    } finally {
      if (active) setLoading(false);
    }
  }
  const label = () => {
    const environment = props.environment;
    if (environment?.kind === "wsl") return `WSL: ${environment.distro}`;
    if (environment?.kind === "ssh") {
      return `SSH: ${environment.user ? `${environment.user}@` : ""}${environment.host}`;
    }
    return IS_WINDOWS ? "Windows" : "Local";
  };

  return (
    <DropdownMenu
      label="Workspace environment"
      side="top"
      class="[--menu-content-min-width:12rem]"
      onOpen={() => {
        if (!distros().length && !sshHosts().length) void refresh();
      }}
      trigger={(trigger) => (
        <button
          type="button"
          title="Workspace environment"
          aria-label="Workspace environment"
          aria-haspopup="menu"
          aria-expanded={trigger.open() ? "true" : "false"}
          aria-controls={trigger.open() ? trigger.id : undefined}
          class="flex h-6 shrink-0 items-center gap-1 rounded-sm px-1.5 text-[11px] text-muted-foreground outline-none hover:bg-accent hover:text-foreground focus-visible:bg-accent aria-expanded:bg-accent aria-expanded:text-foreground"
          id={trigger.triggerId}
          onKeyDown={trigger.onKeyDown}
          onClick={trigger.toggle}
        >
          <Icon icon={ServerStack03Icon} size={13} strokeWidth={1.75} />
          <span class="max-w-28 truncate">{label()}</span>
        </button>
      )}
    >
      {() => (
        <>
          <MenuItem onSelect={() => props.onSelect({ kind: "local" })}>
            {IS_WINDOWS ? "Windows Local" : "Local"}
          </MenuItem>
          <Show when={IS_WINDOWS}>
            <MenuSeparator />
            <Show
              when={distros().length}
              fallback={
                <MenuItem disabled>
                  {loading()
                    ? "Loading WSL distros..."
                    : error()
                      ? "WSL unavailable"
                      : "No WSL distros found"}
                </MenuItem>
              }
            >
              <For each={distros()}>
                {(distro) => (
                  <MenuItem
                    onSelect={() =>
                      props.onSelect({ kind: "wsl", distro: distro.name })
                    }
                  >
                    WSL: {distro.name}
                  </MenuItem>
                )}
              </For>
            </Show>
          </Show>
          <Show when={sshHosts().length}>
            <MenuSeparator />
            <For each={sshHosts()}>
              {(entry) => (
                <MenuItem
                  onSelect={() =>
                    props.onSelect({
                      kind: "ssh",
                      host: entry.host,
                      user: entry.user ?? "",
                      port: entry.port ?? 0,
                    })
                  }
                >
                  SSH: {entry.label}
                </MenuItem>
              )}
            </For>
          </Show>
          <Show when={props.onOpenSsh}>
            {(openSsh) => (
              <>
                <MenuSeparator />
                <MenuItem onSelect={() => openSsh()()}>
                  Connect SSH host...
                </MenuItem>
              </>
            )}
          </Show>
          <MenuSeparator />
          <MenuItem onSelect={() => void refresh()} disabled={loading()}>
            <Icon icon={Refresh01Icon} size={13} strokeWidth={1.75} /> Refresh
          </MenuItem>
        </>
      )}
    </DropdownMenu>
  );
}
