import {
  commands,
  type TaskRecord_Serialize,
  type WorktreeEntry_Serialize,
} from "@/core/commands";
import { onRepositoryChanged } from "@/core/gitChanges";
import { WorktreesDialog } from "@/features/source-control/WorktreesDialog";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

const activeTask: TaskRecord_Serialize = {
  id: "task-1",
  name: "feat-auth",
  root: "/repo",
  path: "/worktrees/feat-auth",
  branch: "task/feat-auth",
  status: "active",
  port: 4100,
  portCount: 1,
  snapshot: null,
  archiveScript: "",
  include: [],
  shared: [],
  sharedLinks: {},
};

const archivedTask: TaskRecord_Serialize = {
  id: "task-2",
  name: "old-fix",
  root: "/repo",
  path: "/worktrees/old-fix",
  branch: "task/old-fix",
  status: "archived",
  port: 0,
  portCount: 0,
  snapshot: {
    reference: "refs/terax/tasks/task-2",
    commit: "deadbeef1234",
    parent: "cafebabe5678",
    capturesIgnoredFiles: false,
  },
  archiveScript: "",
  include: [],
  shared: [],
  sharedLinks: {},
};

const mainEntry: WorktreeEntry_Serialize = {
  path: "/repo",
  branch: "main",
  head: "abc1234",
  detached: false,
  bare: false,
  locked: false,
  lockReason: null,
  prunable: false,
  prunableReason: null,
  isMain: true,
  exists: true,
};

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("WorktreesDialog", () => {
  it("lists worktrees, creates a task worktree, handles archive blockers, and manages checkpoints", async () => {
    const gitWorktreeList = vi
      .spyOn(commands, "gitWorktreeList")
      .mockResolvedValue([mainEntry]);
    const taskWorktreeList = vi
      .spyOn(commands, "taskWorktreeList")
      .mockResolvedValue([activeTask, archivedTask]);
    const gitCheckpointList = vi
      .spyOn(commands, "gitCheckpointList")
      .mockResolvedValue([
        {
          ref: "refs/terax/checkpoints/workspace/1",
          taskId: "workspace",
          turn: 1,
          commit: "abcdef123456",
          tree: "111111",
          parent: "000000",
          createdAtSecs: 1_700_000_000,
        },
      ]);
    const createdTask: TaskRecord_Serialize = {
      ...activeTask,
      id: "task-3",
      name: "api-v2",
      path: "/worktrees/api-v2",
      branch: "api-v2",
    };
    const taskWorktreeCreate = vi
      .spyOn(commands, "taskWorktreeCreate")
      .mockResolvedValue({
        task: createdTask,
        env: {},
        setupScript: "",
        copied: [],
        shared: [],
        skipped: [],
        includeTruncated: false,
      });
    const taskWorktreeArchive = vi
      .spyOn(commands, "taskWorktreeArchive")
      .mockResolvedValueOnce({
        task: activeTask,
        snapshot: {
          reference: "refs/terax/tasks/task-1",
          commit: "112233",
          parent: "001122",
          capturesIgnoredFiles: false,
        },
        removal: {
          removed: false,
          path: activeTask.path,
          branch: activeTask.branch,
          blockers: ["dirty"],
          dirtyFiles: [],
          dirtyTotal: 2,
          untrackedCount: 0,
          unmergedCommits: 0,
          ignoredFiles: [],
          ignoredTotal: 0,
          ignoredRegenerable: 0,
          ignoredIdentical: 0,
          inconclusive: [],
          lockReason: null,
        },
        archiveScript: "",
        sharedRestoreFailures: [],
      })
      .mockResolvedValueOnce({
        task: { ...activeTask, status: "archived" },
        snapshot: {
          reference: "refs/terax/tasks/task-1",
          commit: "112233",
          parent: "001122",
          capturesIgnoredFiles: false,
        },
        removal: {
          removed: true,
          path: activeTask.path,
          branch: activeTask.branch,
          blockers: [],
          dirtyFiles: [],
          dirtyTotal: 0,
          untrackedCount: 0,
          unmergedCommits: 0,
          ignoredFiles: [],
          ignoredTotal: 0,
          ignoredRegenerable: 0,
          ignoredIdentical: 0,
          inconclusive: [],
          lockReason: null,
        },
        archiveScript: "",
        sharedRestoreFailures: [],
      });
    const taskWorktreeRestore = vi
      .spyOn(commands, "taskWorktreeRestore")
      .mockResolvedValue({
        task: { ...archivedTask, status: "active" },
        env: {},
        setupScript: "",
        copied: [],
        shared: [],
        skipped: [],
        includeTruncated: false,
      });
    const gitCheckpointCreate = vi
      .spyOn(commands, "gitCheckpointCreate")
      .mockResolvedValue({
        consistent: true,
        passes: 1,
        warnings: [],
        unstablePaths: [],
        limits: {
          atomic: false,
          capturesIgnoredFiles: false,
          capturesSubmoduleContents: false,
          capturesIndexState: true,
        },
        durationMs: 12,
        ref: "refs/terax/checkpoints/workspace/2",
        taskId: "workspace",
        turn: 2,
        commit: "fedcba987654",
        tree: "222222",
        parent: "abcdef123456",
        createdAtSecs: 1_700_000_100,
      });
    const gitCheckpointRestore = vi
      .spyOn(commands, "gitCheckpointRestore")
      .mockResolvedValueOnce({
        restored: false,
        refusal: "changedSinceLatest",
        latestRef: "refs/terax/checkpoints/workspace/1",
        baselineRef: "refs/terax/checkpoints/workspace/1",
        dirty: [],
        dirtyTotal: 3,
        written: 0,
        removed: 0,
        skipped: [],
        headMoved: false,
        indexSynced: true,
        consistent: true,
        unstablePaths: [],
        safety: null,
        atomic: false,
      })
      .mockResolvedValueOnce({
        restored: true,
        refusal: null,
        latestRef: "refs/terax/checkpoints/workspace/1",
        baselineRef: "refs/terax/checkpoints/workspace/1",
        dirty: [],
        dirtyTotal: 0,
        written: 1,
        removed: 0,
        skipped: [],
        headMoved: false,
        indexSynced: true,
        consistent: true,
        unstablePaths: [],
        safety: null,
        atomic: false,
      });
    const gitCheckpointPrune = vi
      .spyOn(commands, "gitCheckpointPrune")
      .mockResolvedValue(1);

    const onOpenTerminal = vi.fn();
    const onRepoChanged = vi.fn();
    const unsubscribe = onRepositoryChanged(onRepoChanged);

    try {
      render(() => (
        <WorktreesDialog
          repoRoot="/repo"
          workspace={null}
          onOpenTerminal={onOpenTerminal}
          onDismiss={vi.fn()}
        />
      ));

      const dialog = within(
        await screen.findByRole(
          "dialog",
          { name: "Worktrees & Checkpoints" },
          { timeout: 5000 },
        ),
      );
      await dialog.findByText("feat-auth");
      expect(dialog.getByText("old-fix")).toBeTruthy();
      expect(dialog.getByText("abcdef1")).toBeTruthy();
      expect(gitWorktreeList).toHaveBeenCalledWith("/repo", null);
      expect(taskWorktreeList).toHaveBeenCalledWith("/repo", null);
      expect(gitCheckpointList).toHaveBeenCalledWith(
        "/repo",
        "workspace",
        null,
      );

      // Open terminal for active task worktree
      fireEvent.click(dialog.getAllByRole("button", { name: "Terminal" })[0]);
      expect(onOpenTerminal).toHaveBeenCalledWith("/worktrees/feat-auth");

      // Save checkpoint (#2) then test restore blocker -> Force Restore
      fireEvent.click(dialog.getByRole("button", { name: "Save Checkpoint" }));
      await dialog.findByText(/Saved checkpoint #2/i);
      expect(gitCheckpointCreate).toHaveBeenCalledWith(
        "/repo",
        "workspace",
        2,
        null,
      );

      fireEvent.click(dialog.getAllByRole("button", { name: "Restore" })[1]);
      await dialog.findByText(/3 files changed since latest checkpoint/i);
      fireEvent.click(dialog.getByRole("button", { name: "Force Restore" }));
      await dialog.findByText(/Restored checkpoint #1/i);
      expect(gitCheckpointRestore).toHaveBeenNthCalledWith(
        2,
        "/repo",
        "refs/terax/checkpoints/workspace/1",
        true,
        null,
      );
      expect(onRepoChanged).toHaveBeenCalledWith("/repo", null);

      // Prune checkpoints (button 2nd Prune is checkpoints)
      fireEvent.click(dialog.getAllByRole("button", { name: "Prune" })[1]);
      await dialog.findByText(/Pruned 1 checkpoints/i);
      expect(gitCheckpointPrune).toHaveBeenCalledWith(
        "/repo",
        "workspace",
        null,
      );

      // Archive active task -> blocked -> Force Archive
      fireEvent.click(dialog.getByRole("button", { name: "Archive" }));
      await dialog.findByText(/2 modified files/i);
      fireEvent.click(dialog.getByRole("button", { name: "Force Archive" }));
      await dialog.findByText(/Archived worktree feat-auth/i);
      expect(taskWorktreeArchive).toHaveBeenNthCalledWith(
        2,
        "/repo",
        "task-1",
        true,
        null,
      );

      // Restore archived task
      fireEvent.click(dialog.getAllByRole("button", { name: "Restore" })[0]);
      await dialog.findByText(/Restored worktree old-fix/i);
      expect(taskWorktreeRestore).toHaveBeenCalledWith(
        "/repo",
        "task-2",
        null,
        null,
      );

      // Create new worktree
      const input = dialog.getByRole("textbox", { name: "New worktree name" });
      fireEvent.input(input, { target: { value: "api-v2" } });
      await vi.waitFor(() =>
        expect(
          (dialog.getByRole("button", { name: "Create" }) as HTMLButtonElement)
            .disabled,
        ).toBe(false),
      );
      fireEvent.submit(input.closest("form") as HTMLFormElement);
      await dialog.findByText(/Created worktree api-v2/i);
      expect(taskWorktreeCreate).toHaveBeenCalledWith(
        "/repo",
        { name: "api-v2", base: { kind: "current" } },
        null,
      );
    } finally {
      unsubscribe();
    }
  });
});
