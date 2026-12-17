import {
  commands,
  type ReplaceReport,
  type WorkspaceEnv,
} from "@/core/commands";
import { Button } from "@/ui/button";
import { Dialog } from "@/ui/dialog";
import { Input } from "@/ui/input";
import { Spinner } from "@/ui/spinner";
import { createSignal, For, onCleanup, Show } from "solid-js";

type Props = {
  root: string;
  workspace: WorkspaceEnv | null;
  onOpenFile: (path: string) => void;
  onDismiss: () => void;
};

function parseGlobs(raw: string): string[] {
  return raw
    .split(",")
    .map((part) => part.trim())
    .filter(Boolean);
}

export function ReplaceDialog(props: Props) {
  const [query, setQuery] = createSignal("");
  const [replacement, setReplacement] = createSignal("");
  const [globs, setGlobs] = createSignal("");
  const [regex, setRegex] = createSignal(false);
  const [caseSensitive, setCaseSensitive] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [report, setReport] = createSignal<ReplaceReport | null>(null);

  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });

  async function run(dryRun: boolean) {
    const trimmed = query();
    if (!trimmed || busy()) return;
    setBusy(true);
    setError(null);
    try {
      const result = await commands.fsReplaceInFiles(
        props.root,
        trimmed,
        replacement(),
        regex(),
        caseSensitive(),
        parseGlobs(globs()),
        dryRun,
        props.workspace,
      );
      if (mounted) setReport(result);
    } catch (cause) {
      if (mounted) setError(String(cause));
    } finally {
      if (mounted) setBusy(false);
    }
  }

  return (
    <Dialog
      title="Find and Replace in Files"
      wide
      showCloseButton
      onDismiss={props.onDismiss}
    >
      <div class="flex max-h-[70vh] flex-col gap-3 text-xs">
        <form
          onSubmit={(event) => {
            event.preventDefault();
            void run(true);
          }}
          class="space-y-2"
        >
          <div class="flex items-center gap-2">
            <Input
              aria-label="Find"
              placeholder="Find text or pattern..."
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
              class="h-8 flex-1 text-xs"
            />
            <Button
              type="button"
              size="xs"
              variant={caseSensitive() ? "secondary" : "outline"}
              aria-pressed={caseSensitive() ? "true" : "false"}
              onClick={() => setCaseSensitive((v) => !v)}
              title="Match case"
            >
              Aa
            </Button>
            <Button
              type="button"
              size="xs"
              variant={regex() ? "secondary" : "outline"}
              aria-pressed={regex() ? "true" : "false"}
              onClick={() => setRegex((v) => !v)}
              title="Use regular expression"
            >
              .*
            </Button>
          </div>
          <Input
            aria-label="Replace with"
            placeholder="Replace with..."
            value={replacement()}
            onInput={(e) => setReplacement(e.currentTarget.value)}
            class="h-8 text-xs"
          />
          <div class="flex items-center gap-2">
            <Input
              aria-label="Include globs"
              placeholder="Filter globs (optional, e.g. **/*.ts, src/**)"
              value={globs()}
              onInput={(e) => setGlobs(e.currentTarget.value)}
              class="h-8 flex-1 text-xs"
            />
            <Button
              type="submit"
              size="sm"
              variant="outline"
              disabled={!query() || busy()}
            >
              Preview
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={!query() || busy()}
              onClick={() => void run(false)}
            >
              Replace All
            </Button>
          </div>
        </form>

        <Show when={busy()}>
          <div
            role="status"
            class="flex items-center gap-2 text-[11px] text-muted-foreground"
          >
            <Spinner class="size-3" />
            <span>Searching workspace...</span>
          </div>
        </Show>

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

        <Show when={report()}>
          {(res) => (
            <div class="flex min-h-0 flex-1 flex-col gap-2">
              <div class="text-[11px] text-muted-foreground">
                {res().applied
                  ? `Replaced ${res().totalMatches} matches across ${res().filesChanged} files.`
                  : `${res().totalMatches} matches across ${res().files.length} files${res().truncated ? " (truncated)" : ""}.`}
              </div>
              <Show
                when={res().files.length}
                fallback={
                  <p class="rounded-md border border-dashed border-border/60 py-4 text-center text-[11px] text-muted-foreground">
                    No matching files found.
                  </p>
                }
              >
                <div class="max-h-72 space-y-1 overflow-y-auto pr-0.5">
                  <For each={res().files} keyed={(item) => item.path}>
                    {(item) => (
                      <button
                        type="button"
                        onClick={() => {
                          props.onOpenFile(item().path);
                          props.onDismiss();
                        }}
                        class="flex w-full flex-col gap-0.5 rounded-md border border-border/50 bg-card/40 px-2.5 py-1.5 text-left hover:bg-accent/60"
                      >
                        <div class="flex items-center justify-between gap-2">
                          <span class="truncate font-medium text-foreground">
                            {item().rel}
                          </span>
                          <span class="shrink-0 rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                            {item().matches}
                          </span>
                        </div>
                        <span class="truncate font-mono text-[10.5px] text-muted-foreground">
                          {item().preview}
                        </span>
                      </button>
                    )}
                  </For>
                </div>
              </Show>
            </div>
          )}
        </Show>
      </div>
    </Dialog>
  );
}
