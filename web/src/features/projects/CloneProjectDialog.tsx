import { commands, type ProjectView } from "@/core/commands";
import {
  type CloneProgress_Deserialize,
  commands as projectsCommands,
} from "@/core/projectsBindings";
import { Button } from "@/ui/button";
import { Dialog } from "@/ui/dialog";
import { Input } from "@/ui/input";
import { Progress } from "@/ui/progress";
import { Spinner } from "@/ui/spinner";
import { Channel } from "@tauri-apps/api/core";
import { createSignal, createUniqueId, Show } from "solid-js";
import { normalizePath, repoNameFromUrl } from "./projectModel";

export type CloneProjectDialogProps = {
  defaultCloneDir: string;
  onCloned: (project: ProjectView) => void | Promise<void>;
  onDismiss: () => void;
};

function makeCloneId(): string {
  const id = globalThis.crypto?.randomUUID?.();
  if (id) return id;
  return `clone-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

export function CloneProjectDialog(props: CloneProjectDialogProps) {
  const urlId = createUniqueId();
  const folderId = createUniqueId();
  const [url, setUrl] = createSignal("");
  const [folderName, setFolderName] = createSignal("");
  const [folderEdited, setFolderEdited] = createSignal(false);
  const [location, setLocation] = createSignal(props.defaultCloneDir);
  const [cloning, setCloning] = createSignal(false);
  const [cancelling, setCancelling] = createSignal(false);
  const [activeCloneId, setActiveCloneId] = createSignal<string | null>(null);
  const [progress, setProgress] = createSignal<CloneProgress_Deserialize>();
  const [error, setError] = createSignal<string | null>(null);

  const previewTarget = () => {
    const base = normalizePath(location().trim());
    const name = folderName().trim() || "...";
    if (!base) return name;
    return base === "/" ? `/${name}` : `${base}/${name}`;
  };

  function handleUrlInput(next: string) {
    setUrl(next);
    setError(null);
    if (!folderEdited()) {
      setFolderName(next.trim() ? repoNameFromUrl(next) : "");
    }
  }

  function handleFolderInput(next: string) {
    setFolderEdited(true);
    setFolderName(next);
    setError(null);
  }

  async function browseLocation() {
    if (cloning()) return;
    try {
      const picked = await commands.fsPickPaths(
        "folder",
        location().trim() || null,
      );
      if (picked[0]) {
        setLocation(picked[0]);
        setError(null);
      }
    } catch (cause) {
      setError(String(cause));
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (cloning()) return;
    const cleanUrl = url().trim();
    const cleanFolder = folderName().trim();
    const cleanLocation = location().trim();
    if (!cleanUrl || !cleanFolder || !cleanLocation) {
      setError("Repository URL, folder name, and location are required.");
      return;
    }

    const cloneId = makeCloneId();
    setActiveCloneId(cloneId);
    setCloning(true);
    setCancelling(false);
    setProgress({ phase: "Starting clone...", percent: null });
    setError(null);

    try {
      const channel = new Channel<CloneProgress_Deserialize>((update) => {
        setProgress(update);
      });
      const project = await projectsCommands.projectClone(
        {
          cloneId,
          url: cleanUrl,
          parentDir: cleanLocation,
          folderName: cleanFolder,
        },
        channel,
      );
      await props.onCloned(project);
      props.onDismiss();
    } catch (cause) {
      setError(String(cause));
    } finally {
      setCloning(false);
      setCancelling(false);
      setActiveCloneId(null);
    }
  }

  function handleCancelClick() {
    const cloneId = activeCloneId();
    if (cloning() && cloneId) {
      setCancelling(true);
      void projectsCommands.projectCloneCancel(cloneId).catch(() => {});
      return;
    }
    props.onDismiss();
  }

  return (
    <Dialog
      title="Clone repository"
      onDismiss={() => {
        if (cloning()) {
          handleCancelClick();
          return;
        }
        props.onDismiss();
      }}
      onEscapeKeyDown={(event) => {
        if (!cloning()) return;
        event.preventDefault();
        handleCancelClick();
      }}
      class="w-[26rem]"
    >
      <form class="flex flex-col gap-3" onSubmit={(e) => void submit(e)}>
        <label for={urlId} class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-foreground">Repository URL</span>
          <Input
            id={urlId}
            type="text"
            value={url()}
            placeholder="https://github.com/org/repo.git"
            disabled={cloning()}
            data-dialog-initial-focus
            onInput={(e) => handleUrlInput(e.currentTarget.value)}
            class="h-8 rounded-lg px-2.5 text-xs"
          />
        </label>

        <label for={folderId} class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-foreground">Folder name</span>
          <Input
            id={folderId}
            type="text"
            value={folderName()}
            placeholder="repository"
            disabled={cloning()}
            onInput={(e) => handleFolderInput(e.currentTarget.value)}
            class="h-8 rounded-lg px-2.5 text-xs"
          />
        </label>

        <div class="flex flex-col gap-1 text-xs">
          <span class="font-medium text-foreground">Location</span>
          <div class="flex items-center gap-1.5">
            <Input
              type="text"
              aria-label="Location"
              value={location()}
              disabled={cloning()}
              onInput={(e) => {
                setLocation(e.currentTarget.value);
                setError(null);
              }}
              class="h-8 flex-1 rounded-lg px-2.5 text-xs"
            />
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={cloning()}
              onClick={() => void browseLocation()}
            >
              Browse
            </Button>
          </div>
          <span
            class="truncate font-mono text-[10.5px] text-muted-foreground"
            title={previewTarget()}
          >
            {previewTarget()}
          </span>
        </div>

        <Show when={cloning()}>
          <div class="flex flex-col gap-1.5 rounded-lg border border-border/60 bg-foreground/[0.03] px-2.5 py-2">
            <div class="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
              <span class="flex items-center gap-1.5 truncate">
                <Spinner class="size-3" />
                <span class="truncate">
                  {cancelling()
                    ? "Cancelling..."
                    : (progress()?.phase ?? "Cloning...")}
                </span>
              </span>
              <Show when={progress()?.percent != null}>
                <span class="shrink-0 tabular-nums">
                  {progress()?.percent}%
                </span>
              </Show>
            </div>
            <Progress value={progress()?.percent ?? null} class="h-1.5" />
          </div>
        </Show>

        <Show when={error()}>
          {(message) => (
            <p role="alert" class="text-[11px] text-destructive break-words">
              {message()}
            </p>
          )}
        </Show>

        <div class="flex justify-end gap-2 pt-1">
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={cancelling()}
            onClick={handleCancelClick}
          >
            {cloning()
              ? cancelling()
                ? "Cancelling..."
                : "Cancel clone"
              : "Cancel"}
          </Button>
          <Button
            type="submit"
            size="sm"
            disabled={
              cloning() ||
              !url().trim() ||
              !folderName().trim() ||
              !location().trim()
            }
          >
            Clone
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
