import { commands } from "@/core/commands";
import { IS_MAC } from "@/core/platform";
import {
  TerminalPane,
  type TerminalPaneHandle,
} from "@/features/terminal/TerminalPane";
import { Button } from "@/ui/button";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { createSignal, onSettled } from "solid-js";

export function QuickTerminal(props: { initialCwd?: string }) {
  const [cwd, setCwd] = createSignal(props.initialCwd);
  const [focused, setFocused] = createSignal(true);
  let handle: TerminalPaneHandle | null = null;

  function hideWindow() {
    setFocused(false);
    if (isTauri()) {
      void getCurrentWindow().hide().catch(console.error);
    }
  }

  onSettled(() => {
    const onFocus = () => {
      setFocused(true);
      handle?.focus();
    };
    const onBlur = () => setFocused(false);
    const onKeyDown = (event: KeyboardEvent) => {
      const toggleCombo =
        event.ctrlKey &&
        !event.metaKey &&
        !event.altKey &&
        (event.code === "Backquote" || event.key === "`");
      const closeCombo =
        IS_MAC &&
        event.metaKey &&
        !event.ctrlKey &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "w";
      if (!toggleCombo && !closeCombo) return;
      event.preventDefault();
      hideWindow();
    };
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    window.addEventListener("keydown", onKeyDown, true);

    let unlisten: (() => void) | undefined;
    let active = true;
    if (isTauri()) {
      void listen("terux:quick-terminal-shown", () => {
        if (!active) return;
        setFocused(true);
        requestAnimationFrame(() => handle?.focus());
      })
        .then((stop) => {
          if (active) unlisten = stop;
          else stop();
        })
        .catch(console.error);
    }
    return () => {
      active = false;
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("keydown", onKeyDown, true);
      unlisten?.();
    };
  });

  return (
    <div class="flex h-screen flex-col overflow-hidden bg-background text-foreground border border-border/70">
      <header
        data-tauri-drag-region=""
        class="flex h-[30px] shrink-0 items-center justify-between gap-2 border-b border-border/60 bg-card/80 px-2.5 text-[11px] select-none"
      >
        <div data-tauri-drag-region="" class="flex min-w-0 items-center gap-2">
          <span class="font-medium text-foreground">Quick Terminal</span>
          <span class="truncate font-mono text-[10.5px] text-muted-foreground">
            {cwd() ?? "Home"}
          </span>
        </div>
        <div class="flex items-center gap-1">
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onClick={() =>
              void commands.windowNew(cwd() ?? null).catch(console.error)
            }
          >
            New Window
          </Button>
          <Button type="button" size="xs" variant="ghost" onClick={hideWindow}>
            Hide
          </Button>
        </div>
      </header>
      <div class="relative min-h-0 flex-1">
        <TerminalPane
          leafId={1}
          visible={true}
          focused={focused()}
          initialCwd={props.initialCwd}
          registerHandle={(_, next) => {
            handle = next;
          }}
          onCwd={(_, next) => setCwd(next)}
          onExit={hideWindow}
        />
      </div>
    </div>
  );
}
