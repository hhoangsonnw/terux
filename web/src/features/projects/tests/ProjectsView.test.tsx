import {
  commands,
  type ProjectView,
  type SpaceMeta_Serialize,
  type TaskArchive_Serialize,
  type TaskRecord_Serialize,
  type WorktreeEntry_Serialize,
} from "@/core/commands";
import { ProjectsView } from "@/features/projects/ProjectsView";
import { workspaceAction } from "@/features/tabs/workspaceAction";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/plugin-opener", () => ({
  revealItemInDir: vi.fn().mockResolvedValue(null),
}));

vi.mock("@/features/tabs/workspaceAction", () => ({
  workspaceAction: vi.fn().mockResolvedValue(null),
}));

const sampleProject: ProjectView = {
  id: "p-1234",
  name: "terux",
  root: "/repos/terux",
  addedAt: 1000,
  exists: true,
};

const mainWorktree: WorktreeEntry_Serialize = {
  path: "/repos/terux",
  branch: "main",
  head: "aaa",
  detached: false,
  bare: false,
  locked: false,
  lockReason: null,
  prunable: false,
  prunableReason: null,
  isMain: true,
  exists: true,
};

const featWorktree: WorktreeEntry_Serialize = {
  path: "/worktrees/feat-x",
  branch: "task/feat-x",
  head: "bbb",
  detached: false,
  bare: false,
  locked: false,
  lockReason: null,
  prunable: false,
  prunableReason: null,
  isMain: false,
  exists: true,
};

const activeTask: TaskRecord_Serialize = {
  id: "task-x",
  name: "feat-x",
  root: "/repos/terux",
  path: "/worktrees/feat-x",
  branch: "task/feat-x",
  status: "active",
  port: 4100,
  portCount: 1,
  snapshot: null,
  archiveScript: "",
  include: [],
  shared: [],
  sharedLinks: {},
};

function makeSpace(id: string, root: string): SpaceMeta_Serialize {
  return {
    id,
    name: id,
    root,
    env: { kind: "local" },
    createdAt: null,
    updatedAt: null,
  };
}

beforeEach(() => {
  localStorage.clear();
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.mocked(workspaceAction).mockClear();
});

describe("ProjectsView", () => {
  it("renders empty state and adds a local repository folder", async () => {
    const projectList = vi
      .spyOn(commands, "projectList")
      .mockResolvedValueOnce({
        projects: [],
        cloneDir: "/Users/dev/Terux/Projects",
      })
      .mockResolvedValueOnce({
        projects: [sampleProject],
        cloneDir: "/Users/dev/Terux/Projects",
      });
    const fsPickPaths = vi
      .spyOn(commands, "fsPickPaths")
      .mockResolvedValue(["/repos/terux"]);
    const projectAddLocal = vi
      .spyOn(commands, "projectAddLocal")
      .mockResolvedValue(sampleProject);
    vi.spyOn(commands, "gitWorktreeList").mockResolvedValue([mainWorktree]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([]);
    vi.spyOn(commands, "projectWorktreeStats").mockResolvedValue([]);

    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={[]}
        activeSpaceId={null}
        onCloseSpace={vi.fn()}
      />
    ));

    await ui.findByText("No projects yet");
    const addButtons = ui.getAllByRole("button", { name: "Add folder" });
    fireEvent.click(addButtons[0]);

    await vi.waitFor(() => {
      expect(fsPickPaths).toHaveBeenCalledWith("folder", null);
      expect(projectAddLocal).toHaveBeenCalledWith("/repos/terux");
      expect(projectList).toHaveBeenCalledTimes(2);
    });
    expect(await ui.findByText("terux")).toBeTruthy();
  });

  it("shows stats on expanded rows, creates/switches spaces, and force-archives blocked tasks", async () => {
    localStorage.setItem(
      "terax.projects.expanded",
      JSON.stringify([sampleProject.id]),
    );
    vi.spyOn(commands, "projectList").mockResolvedValue({
      projects: [sampleProject],
      cloneDir: "/Users/dev/Terux/Projects",
    });
    vi.spyOn(commands, "gitWorktreeList").mockResolvedValue([
      mainWorktree,
      featWorktree,
    ]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([activeTask]);
    vi.spyOn(commands, "projectWorktreeStats").mockResolvedValue([
      { path: "/repos/terux", files: 2, added: 5, removed: 1, error: null },
      {
        path: "/worktrees/feat-x",
        files: 0,
        added: 0,
        removed: 0,
        error: null,
      },
    ]);

    const archiveSpy = vi
      .spyOn(commands, "taskWorktreeArchive")
      .mockResolvedValueOnce({
        task: activeTask,
        snapshot: {
          reference: "refs/terax/tasks/task-x",
          commit: "deadbeef",
          parent: "cafebabe",
          capturesIgnoredFiles: false,
        },
        removal: {
          removed: false,
          path: activeTask.path,
          branch: activeTask.branch,
          dirtyTotal: 2,
          dirtyFiles: [],
          untrackedCount: 0,
          unmergedCommits: 1,
          blockers: ["dirty", "unmerged"],
          ignoredFiles: [],
          ignoredTotal: 0,
          ignoredRegenerable: 0,
          ignoredIdentical: 0,
          inconclusive: [],
          lockReason: null,
        },
        archiveScript: "",
        sharedRestoreFailures: [],
      } as TaskArchive_Serialize)
      .mockResolvedValueOnce({
        task: { ...activeTask, status: "archived" },
        snapshot: {
          reference: "refs/terax/tasks/task-x",
          commit: "deadbeef",
          parent: "cafebabe",
          capturesIgnoredFiles: false,
        },
        removal: {
          removed: true,
          path: activeTask.path,
          branch: activeTask.branch,
          dirtyTotal: 0,
          dirtyFiles: [],
          untrackedCount: 0,
          unmergedCommits: 0,
          blockers: [],
          ignoredFiles: [],
          ignoredTotal: 0,
          ignoredRegenerable: 0,
          ignoredIdentical: 0,
          inconclusive: [],
          lockReason: null,
        },
        archiveScript: "",
        sharedRestoreFailures: [],
      } as TaskArchive_Serialize);

    const onCloseSpace = vi.fn();
    const spaces = [makeSpace("sp-feat", "/worktrees/feat-x")];

    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={spaces}
        activeSpaceId="sp-feat"
        onCloseSpace={onCloseSpace}
      />
    ));

    expect(await ui.findByText("+5")).toBeTruthy();
    expect(ui.getByText("-1")).toBeTruthy();
    expect(ui.getByLabelText("Uncommitted changes")).toBeTruthy();

    fireEvent.click(ui.getByRole("button", { name: /main/ }));
    await vi.waitFor(() => {
      expect(workspaceAction).toHaveBeenCalledWith({
        kind: "createSpace",
        name: "main",
        root: "/repos/terux",
        env: { kind: "local" },
        projectId: "p-1234",
      });
    });

    fireEvent.click(ui.getByRole("button", { name: /task\/feat-x/ }));
    await vi.waitFor(() => {
      expect(workspaceAction).toHaveBeenCalledWith({
        kind: "switchSpace",
        spaceId: "sp-feat",
      });
    });

    fireEvent.click(ui.getByRole("button", { name: "Archive" }));
    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByText(/Blocked \(2 modified files/)).toBeTruthy();
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Force archive" }),
    );

    await vi.waitFor(() => {
      expect(archiveSpy).toHaveBeenNthCalledWith(
        1,
        "/repos/terux",
        "task-x",
        false,
        null,
      );
      expect(archiveSpy).toHaveBeenNthCalledWith(
        2,
        "/repos/terux",
        "task-x",
        true,
        null,
      );
      expect(onCloseSpace).toHaveBeenCalledWith("sp-feat");
    });
  });
});
