import {
  type CheckpointInfo_Serialize,
  commands,
  type DiskUsage,
  type RemoveBlocker,
  type RestoreRefusal,
  type TaskRecord_Serialize,
  type WorktreeEntry_Serialize,
  type WorktreeRemoveReport_Serialize,
  type WorkspaceEnv,
} from "@/core/commands";
import { notifyRepositoryChanged } from "@/core/gitChanges";
import { Button } from "@/ui/button";
import { Dialog } from "@/ui/dialog";
import { Icon } from "@/ui/Icon";
import { Input } from "@/ui/input";
import { Spinner } from "@/ui/spinner";
import {
  Folder01Icon,
  FolderGitTwoIcon,
  GitBranchIcon,
  Refresh01Icon,
} from "@hugeicons/core-free-icons";
import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";

type Props = {
  repoRoot: string;
  workspace: WorkspaceEnv | null;
  onOpenTerminal?: (path: string) => void;
  onDismiss: () => void;
};

type CheckpointTarget = {
  path: string;
  taskId: string;
  label: string;
};

type Blocker = {
  kind: "archive" | "remove" | "restore";
  id: string;
  label: string;
  message: string;
};

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024)
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function summarizeRemovalBlocker(
  report: WorktreeRemoveReport_Serialize,
): string {
  const parts: string[] = [];
  if (report.dirtyTotal > 0) parts.push(`${report.dirtyTotal} modified files`);
  if (report.untrackedCount > 0)
    parts.push(`${report.untrackedCount} untracked files`);
  if (report.unmergedCommits > 0)
    parts.push(`${report.unmergedCommits} unmerged commits`);
  for (const blocker of report.blockers) {
    const label = describeBlocker(blocker);
    if (label && !parts.includes(label)) parts.push(label);
  }
  return parts.length
    ? `Blocked (${parts.join(", ")}). Force to discard.`
    : "Worktree has uncommitted or unmerged changes. Force to discard.";
}

function describeBlocker(blocker: RemoveBlocker): string {
  switch (blocker) {
    case "dirty":
      return "modified files";
    case "unmerged":
      return "unmerged commits";
    case "locked":
      return "worktree locked";
    case "ignored":
      return "ignored files";
    case "inconclusive":
      return "incomplete safety check";
  }
}

function summarizeRefusal(
  refusal: RestoreRefusal | null | undefined,
  dirtyTotal: number,
): string {
  if (refusal === "changedSinceLatest") {
    return `Restore blocked: ${dirtyTotal} file${dirtyTotal === 1 ? "" : "s"} changed since latest checkpoint. Force to overwrite.`;
  }
  return dirtyTotal > 0
    ? `Restore blocked by ${dirtyTotal} modified files since the last snapshot. Force to overwrite.`
    : "Restore blocked. Force to overwrite local changes.";
}

function checkpointTaskIdForPath(path: string, isMain: boolean): string {
  if (isMain) return "workspace";
  const leaf =
    path
      .split(/[\\/]/)
      .filter(Boolean)
      .at(-1)
      ?.replace(/[^A-Za-z0-9._-]/g, "-") ?? "worktree";
  return leaf || "worktree";
}

export function WorktreesDialog(props: Props) {
  const [name, setName] = createSignal("");
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [notice, setNotice] = createSignal<string | null>(null);
  const [tasks, setTasks] = createSignal<TaskRecord_Serialize[]>([]);
  const [worktrees, setWorktrees] = createSignal<WorktreeEntry_Serialize[]>([]);
  const [checkpoints, setCheckpoints] = createSignal<
    CheckpointInfo_Serialize[]
  >([]);
  const [loadingCheckpoints, setLoadingCheckpoints] = createSignal(false);
  const [diskUsage, setDiskUsage] = createSignal<Record<string, DiskUsage>>({});
  const [blocker, setBlocker] = createSignal<Blocker | null>(null);
  const [target, setTarget] = createSignal<CheckpointTarget>({
    path: props.repoRoot,
    taskId: "workspace",
    label: "Current worktree",
  });

  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });

  async function loadCheckpoints(next: CheckpointTarget) {
    setLoadingCheckpoints(true);
    try {
      const items = await commands.gitCheckpointList(
        next.path,
        next.taskId,
        props.workspace,
      );
      if (
        mounted &&
        target().path === next.path &&
        target().taskId === next.taskId
      ) {
        setCheckpoints([...items].sort((a, b) => b.turn - a.turn));
      }
    } catch (cause) {
      if (mounted) setError(String(cause));
    } finally {
      if (mounted) setLoadingCheckpoints(false);
    }
  }

  async function loadWorktrees() {
    setLoading(true);
    setError(null);
    try {
      const gitList = await commands.gitWorktreeList(
        props.repoRoot,
        props.workspace,
      );
      let taskList: TaskRecord_Serialize[] = [];
      if (props.workspace?.kind !== "wsl") {
        try {
          taskList = await commands.taskWorktreeList(
            props.repoRoot,
            props.workspace,
          );
        } catch {
          taskList = [];
        }
      }
      if (!mounted) return;
      setWorktrees(gitList);
      setTasks(taskList);
      const current = target();
      const matchingTask = taskList.find((t) => t.path === current.path);
      if (matchingTask && current.taskId !== matchingTask.id) {
        const updated = {
          path: matchingTask.path,
          taskId: matchingTask.id,
          label: matchingTask.name,
        };
        setTarget(updated);
        await loadCheckpoints(updated);
      } else {
        await loadCheckpoints(current);
      }
    } catch (cause) {
      if (mounted) setError(String(cause));
    } finally {
      if (mounted) setLoading(false);
    }
  }

  onSettled(() => {
    void loadWorktrees();
  });

  function selectTarget(next: CheckpointTarget) {
    setTarget(next);
    setBlocker(null);
    void loadCheckpoints(next);
  }

  async function runAction(
    label: string,
    action: () => Promise<string | null | undefined>,
  ) {
    if (busy()) return;
    setBusy(label);
    setError(null);
    setNotice(null);
    try {
      const result = await action();
      if (mounted && result) setNotice(result);
    } catch (cause) {
      if (mounted) setError(String(cause));
    } finally {
      if (mounted) setBusy(null);
    }
  }

  function createTask(event: SubmitEvent) {
    event.preventDefault();
    const trimmed = name().trim();
    if (!trimmed) return;
    setBlocker(null);
    void runAction("Creating worktree...", async () => {
      const created = await commands.taskWorktreeCreate(
        props.repoRoot,
        { name: trimmed, base: { kind: "current" } },
        props.workspace,
      );
      if (!mounted) return;
      setName("");
      notifyRepositoryChanged(props.repoRoot, props.workspace);
      const nextTarget: CheckpointTarget = {
        path: created.task.path,
        taskId: created.task.id,
        label: created.task.name,
      };
      setTarget(nextTarget);
      await loadWorktrees();
      return `Created worktree ${created.task.name} (${created.task.branch})`;
    });
  }

  function archiveTask(task: TaskRecord_Serialize, force = false) {
    setBlocker(null);
    void runAction(force ? "Force archiving..." : "Archiving...", async () => {
      const result = await commands.taskWorktreeArchive(
        props.repoRoot,
        task.id,
        force,
        props.workspace,
      );
      if (!mounted) return;
      if (!result.removal.removed) {
        setBlocker({
          kind: "archive",
          id: task.id,
          label: task.name,
          message: summarizeRemovalBlocker(result.removal),
        });
        return null;
      }
      if (target().path === task.path) {
        setTarget({
          path: props.repoRoot,
          taskId: "workspace",
          label: "Current worktree",
        });
      }
      notifyRepositoryChanged(props.repoRoot, props.workspace);
      await loadWorktrees();
      return `Archived worktree ${task.name}`;
    });
  }

  function restoreTask(task: TaskRecord_Serialize) {
    setBlocker(null);
    void runAction("Restoring worktree...", async () => {
      const restored = await commands.taskWorktreeRestore(
        props.repoRoot,
        task.id,
        null,
        props.workspace,
      );
      if (!mounted) return;
      notifyRepositoryChanged(props.repoRoot, props.workspace);
      setTarget({
        path: restored.task.path,
        taskId: restored.task.id,
        label: restored.task.name,
      });
      await loadWorktrees();
      return `Restored worktree ${restored.task.name}`;
    });
  }

  function checkUsage(task: TaskRecord_Serialize) {
    void runAction("Calculating size...", async () => {
      const usage = await commands.taskWorktreeDiskUsage(
        props.repoRoot,
        task.id,
        props.workspace,
      );
      if (mounted) {
        setDiskUsage((prev) => ({ ...prev, [task.id]: usage }));
      }
      return null;
    });
  }

  function removeGitWorktree(entry: WorktreeEntry_Serialize, force = false) {
    setBlocker(null);
    void runAction(force ? "Force removing..." : "Removing...", async () => {
      const report = await commands.gitWorktreeRemove(
        props.repoRoot,
        entry.path,
        force,
        props.workspace,
      );
      if (!mounted) return;
      if (!report.removed) {
        setBlocker({
          kind: "remove",
          id: entry.path,
          label: entry.branch ?? entry.path,
          message: summarizeRemovalBlocker(report),
        });
        return null;
      }
      if (target().path === entry.path) {
        setTarget({
          path: props.repoRoot,
          taskId: "workspace",
          label: "Current worktree",
        });
      }
      notifyRepositoryChanged(props.repoRoot, props.workspace);
      await loadWorktrees();
      return `Removed worktree ${entry.branch ?? entry.path}`;
    });
  }

  function pruneWorktrees() {
    setBlocker(null);
    void runAction("Pruning worktrees...", async () => {
      const report = await commands.gitWorktreePrune(
        props.repoRoot,
        props.workspace,
      );
      if (!mounted) return;
      await loadWorktrees();
      return report.pruned.length
        ? `Pruned ${report.pruned.length} stale worktrees`
        : "No stale worktrees to prune";
    });
  }

  function createCheckpoint() {
    const current = target();
    setBlocker(null);
    void runAction("Saving checkpoint...", async () => {
      const nextTurn =
        checkpoints().reduce((max, item) => Math.max(max, item.turn), 0) + 1;
      const created = await commands.gitCheckpointCreate(
        current.path,
        current.taskId,
        nextTurn,
        props.workspace,
      );
      if (!mounted) return;
      await loadCheckpoints(current);
      return `Saved checkpoint #${created.turn} (${created.commit.slice(0, 7)})`;
    });
  }

  function restoreCheckpoint(
    checkpoint: CheckpointInfo_Serialize,
    force = false,
  ) {
    const current = target();
    setBlocker(null);
    void runAction(
      force ? "Force restoring..." : "Restoring checkpoint...",
      async () => {
        const report = await commands.gitCheckpointRestore(
          current.path,
          checkpoint.ref,
          force,
          props.workspace,
        );
        if (!mounted) return;
        if (!report.restored) {
          setBlocker({
            kind: "restore",
            id: checkpoint.ref,
            label: `#${checkpoint.turn}`,
            message: summarizeRefusal(report.refusal, report.dirtyTotal),
          });
          return null;
        }
        notifyRepositoryChanged(current.path, props.workspace);
        await loadCheckpoints(current);
        return `Restored checkpoint #${checkpoint.turn}`;
      },
    );
  }

  function pruneCheckpoints() {
    const current = target();
    setBlocker(null);
    void runAction("Pruning checkpoints...", async () => {
      const removed = await commands.gitCheckpointPrune(
        current.path,
        current.taskId,
        props.workspace,
      );
      if (!mounted) return;
      await loadCheckpoints(current);
      return removed > 0
        ? `Pruned ${removed} checkpoints`
        : "No checkpoints to prune";
    });
  }

  function forceBlockedAction() {
    const current = blocker();
    if (!current) return;
    if (current.kind === "archive") {
      const task = tasks().find((item) => item.id === current.id);
      if (task) archiveTask(task, true);
    } else if (current.kind === "remove") {
      const entry = worktrees().find((item) => item.path === current.id);
      if (entry) removeGitWorktree(entry, true);
    } else {
      const cp = checkpoints().find((item) => item.ref === current.id);
      if (cp) restoreCheckpoint(cp, true);
    }
  }

  const taskPaths = () => new Set(tasks().map((t) => t.path));
  const extraWorktrees = () =>
    worktrees().filter((entry) => !taskPaths().has(entry.path));

  return (
    <Dialog
      title="Worktrees & Checkpoints"
      description={
        <span>
          Run isolated worktrees in parallel tabs and snapshot or restore code
          states without touching HEAD.
        </span>
      }
      wide
      showCloseButton
      onDismiss={props.onDismiss}
    >
      <div class="flex max-h-[70vh] flex-col gap-3 overflow-y-auto pr-0.5 text-xs">
        <Show when={props.workspace?.kind !== "wsl"}>
          <form onSubmit={createTask} class="flex items-center gap-2">
            <Input
              aria-label="New worktree name"
              placeholder="New task worktree name (e.g. feat-auth)"
              value={name()}
              onInput={(e) => setName(e.currentTarget.value)}
              disabled={!!busy()}
              class="h-8 flex-1 text-xs"
            />
            <Button
              type="submit"
              size="sm"
              disabled={!name().trim() || !!busy()}
            >
              Create
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={!!busy()}
              onClick={pruneWorktrees}
              title="Prune stale git worktree registrations"
            >
              Prune
            </Button>
            <Button
              type="button"
              size="icon-sm"
              variant="ghost"
              aria-label="Refresh worktrees"
              disabled={!!busy()}
              onClick={() => void loadWorktrees()}
            >
              <Icon icon={Refresh01Icon} size={13} />
            </Button>
          </form>
        </Show>

        <Show when={busy()}>
          {(label) => (
            <div
              role="status"
              class="flex items-center gap-2 rounded-md bg-muted/50 px-2.5 py-1.5 text-[11px] text-muted-foreground"
            >
              <Spinner class="size-3" />
              <span>{label()}</span>
            </div>
          )}
        </Show>

        <Show when={error()}>
          {(message) => (
            <div
              role="alert"
              class="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive"
            >
              {message()}
            </div>
          )}
        </Show>

        <Show when={notice()}>
          {(message) => (
            <div
              role="status"
              class="rounded-md border border-border/70 bg-muted/40 px-2.5 py-1.5 text-[11px] text-foreground"
            >
              {message()}
            </div>
          )}
        </Show>

        <Show when={blocker()}>
          {(item) => (
            <div
              role="alert"
              class="flex items-center justify-between gap-2 rounded-md border border-amber-500/40 bg-amber-500/10 px-2.5 py-2 text-[11px]"
            >
              <span class="min-w-0 flex-1 text-foreground">
                {item().message}
              </span>
              <div class="flex shrink-0 items-center gap-1.5">
                <Button
                  size="xs"
                  variant="destructive"
                  disabled={!!busy()}
                  onClick={forceBlockedAction}
                >
                  {item().kind === "archive"
                    ? "Force Archive"
                    : item().kind === "remove"
                      ? "Force Remove"
                      : "Force Restore"}
                </Button>
                <Button
                  size="xs"
                  variant="ghost"
                  onClick={() => setBlocker(null)}
                >
                  Dismiss
                </Button>
              </div>
            </div>
          )}
        </Show>

        <div class="space-y-1.5">
          <div class="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
            <Icon icon={FolderGitTwoIcon} size={13} />
            <span>Worktrees</span>
          </div>
          <Show
            when={!loading()}
            fallback={
              <div class="flex items-center gap-2 py-3 text-[11px] text-muted-foreground">
                <Spinner class="size-3" />
                <span>Loading worktrees...</span>
              </div>
            }
          >
            <div class="space-y-1.5">
              <For each={tasks()} keyed={(item) => item.id}>
                {(task) => {
                  const selected = () => target().path === task().path;
                  const usage = () => diskUsage()[task().id];
                  return (
                    <div
                      class={[
                        "flex flex-wrap items-center justify-between gap-2 rounded-lg border px-2.5 py-2",
                        selected()
                          ? "border-primary/50 bg-primary/[0.05]"
                          : "border-border/60 bg-card/40",
                      ]}
                    >
                      <div class="min-w-0 flex-1">
                        <div class="flex items-center gap-1.5">
                          <Icon icon={GitBranchIcon} size={12} />
                          <span class="truncate font-medium text-foreground">
                            {task().name}
                          </span>
                          <span class="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                            {task().branch}
                          </span>
                          <span class="rounded border border-border/60 px-1 py-0.5 text-[10px] uppercase text-muted-foreground">
                            {task().status}
                          </span>
                          <Show when={task().port > 0}>
                            <span class="font-mono text-[10px] text-muted-foreground">
                              :{task().port}
                            </span>
                          </Show>
                          <Show when={usage()}>
                            {(info) => (
                              <span class="font-mono text-[10px] text-muted-foreground">
                                {formatBytes(info().bytes)}
                              </span>
                            )}
                          </Show>
                        </div>
                        <div class="mt-0.5 truncate font-mono text-[10.5px] text-muted-foreground">
                          {task().path}
                        </div>
                      </div>
                      <div class="flex shrink-0 items-center gap-1">
                        <Show
                          when={task().status === "active"}
                          fallback={
                            <Button
                              size="xs"
                              variant="outline"
                              disabled={!!busy()}
                              onClick={() => restoreTask(task())}
                            >
                              Restore
                            </Button>
                          }
                        >
                          <Button
                            size="xs"
                            variant="outline"
                            disabled={!props.onOpenTerminal}
                            onClick={() => props.onOpenTerminal?.(task().path)}
                          >
                            Terminal
                          </Button>
                          <Button
                            size="xs"
                            variant={selected() ? "secondary" : "ghost"}
                            onClick={() =>
                              selectTarget({
                                path: task().path,
                                taskId: task().id,
                                label: task().name,
                              })
                            }
                          >
                            Checkpoints
                          </Button>
                          <Button
                            size="xs"
                            variant="ghost"
                            disabled={!!busy()}
                            onClick={() => checkUsage(task())}
                          >
                            Size
                          </Button>
                          <Button
                            size="xs"
                            variant="ghost"
                            disabled={!!busy()}
                            onClick={() => archiveTask(task(), false)}
                          >
                            Archive
                          </Button>
                        </Show>
                      </div>
                    </div>
                  );
                }}
              </For>

              <For each={extraWorktrees()} keyed={(item) => item.path}>
                {(entry) => {
                  const selected = () => target().path === entry().path;
                  const label = () =>
                    entry().isMain
                      ? "Current worktree"
                      : (entry().branch ?? entry().path);
                  return (
                    <div
                      class={[
                        "flex flex-wrap items-center justify-between gap-2 rounded-lg border px-2.5 py-2",
                        selected()
                          ? "border-primary/50 bg-primary/[0.05]"
                          : "border-border/60 bg-card/40",
                      ]}
                    >
                      <div class="min-w-0 flex-1">
                        <div class="flex items-center gap-1.5">
                          <Icon icon={Folder01Icon} size={12} />
                          <span class="truncate font-medium text-foreground">
                            {entry().branch ??
                              (entry().detached ? "detached" : "worktree")}
                          </span>
                          <Show when={entry().isMain}>
                            <span class="rounded bg-muted px-1.5 py-0.5 text-[10px] uppercase text-muted-foreground">
                              main
                            </span>
                          </Show>
                        </div>
                        <div class="mt-0.5 truncate font-mono text-[10.5px] text-muted-foreground">
                          {entry().path}
                        </div>
                      </div>
                      <div class="flex shrink-0 items-center gap-1">
                        <Button
                          size="xs"
                          variant="outline"
                          disabled={!props.onOpenTerminal || !entry().exists}
                          onClick={() => props.onOpenTerminal?.(entry().path)}
                        >
                          Terminal
                        </Button>
                        <Button
                          size="xs"
                          variant={selected() ? "secondary" : "ghost"}
                          disabled={!entry().exists}
                          onClick={() =>
                            selectTarget({
                              path: entry().path,
                              taskId: checkpointTaskIdForPath(
                                entry().path,
                                entry().isMain,
                              ),
                              label: label(),
                            })
                          }
                        >
                          Checkpoints
                        </Button>
                        <Show when={!entry().isMain}>
                          <Button
                            size="xs"
                            variant="ghost"
                            disabled={!!busy()}
                            onClick={() => removeGitWorktree(entry(), false)}
                          >
                            Remove
                          </Button>
                        </Show>
                      </div>
                    </div>
                  );
                }}
              </For>
            </div>
          </Show>
        </div>

        <div class="space-y-1.5 border-t border-border/50 pt-3">
          <div class="flex items-center justify-between gap-2">
            <div class="min-w-0 truncate text-[11px] font-medium text-muted-foreground">
              Checkpoints: <span class="text-foreground">{target().label}</span>
            </div>
            <div class="flex shrink-0 items-center gap-1.5">
              <Button
                size="xs"
                variant="outline"
                disabled={!!busy() || loadingCheckpoints()}
                onClick={pruneCheckpoints}
              >
                Prune
              </Button>
              <Button
                size="xs"
                disabled={!!busy() || loadingCheckpoints()}
                onClick={createCheckpoint}
              >
                Save Checkpoint
              </Button>
            </div>
          </div>
          <Show
            when={!loadingCheckpoints()}
            fallback={
              <div class="flex items-center gap-2 py-2 text-[11px] text-muted-foreground">
                <Spinner class="size-3" />
                <span>Loading checkpoints...</span>
              </div>
            }
          >
            <Show
              when={checkpoints().length}
              fallback={
                <p class="rounded-md border border-dashed border-border/60 px-3 py-3 text-center text-[11px] text-muted-foreground">
                  No checkpoints saved for this worktree yet. Click Save
                  Checkpoint before risky changes.
                </p>
              }
            >
              <div class="space-y-1">
                <For each={checkpoints()} keyed={(cp) => cp.ref}>
                  {(cp) => (
                    <div class="flex items-center justify-between gap-2 rounded-md border border-border/50 bg-card/30 px-2.5 py-1.5">
                      <div class="flex min-w-0 items-center gap-2">
                        <span class="font-mono font-semibold text-foreground">
                          #{cp().turn}
                        </span>
                        <span class="font-mono text-[10.5px] text-muted-foreground">
                          {cp().commit.slice(0, 7)}
                        </span>
                        <span class="truncate text-[10.5px] text-muted-foreground">
                          {new Date(cp().createdAtSecs * 1000).toLocaleString()}
                        </span>
                      </div>
                      <Button
                        size="xs"
                        variant="outline"
                        disabled={!!busy()}
                        onClick={() => restoreCheckpoint(cp(), false)}
                      >
                        Restore
                      </Button>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </Show>
        </div>
      </div>
    </Dialog>
  );
}
