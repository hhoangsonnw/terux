import {
  type AgentEntity_Serialize,
  commands,
  type ProjectView,
  type SpaceMeta_Serialize,
  type TaskArchive_Serialize,
  type TaskRecord_Serialize,
  type WorktreeEntry_Serialize,
} from "@/core/commands";
import {
  type OrchestrationAgentTree_Serialize,
  commands as projectsCommands,
} from "@/core/projectsBindings";
import { ProjectsView } from "@/features/projects/ProjectsView";
import { workspaceAction } from "@/features/tabs/workspaceAction";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { mockAgentsSignal } = vi.hoisted(() => ({
  mockAgentsSignal: {
    value: undefined as Record<string, AgentEntity_Serialize> | undefined,
  },
}));

vi.mock("@tauri-apps/plugin-opener", () => ({
  revealItemInDir: vi.fn().mockResolvedValue(null),
}));

vi.mock("@/features/tabs/workspaceAction", () => ({
  workspaceAction: vi.fn().mockResolvedValue(null),
}));

vi.mock("@/features/terminal/terminalAgents", () => ({
  useTerminalAgents: () => () => mockAgentsSignal.value,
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
  mockAgentsSignal.value = undefined;
});

afterEach(() => {
  cleanup();
  mockAgentsSignal.value = undefined;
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
      .spyOn(projectsCommands, "projectAddLocal")
      .mockResolvedValue(sampleProject);
    vi.spyOn(commands, "gitWorktreeList").mockResolvedValue([mainWorktree]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([]);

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
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([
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

  it("renders nested AI sessions, subagents, child workers, hook hint, and focuses clicked panes", async () => {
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
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([]);

    const treePayload: OrchestrationAgentTree_Serialize = {
      panes: [
        { paneId: 12, tabId: 11, spaceId: "sp-main", title: null },
        { paneId: 33, tabId: 22, spaceId: "sp-child", title: null },
      ],
      workers: [
        {
          workerId: "wkr_child",
          runId: "run_1",
          dispatchId: "dsp_child",
          paneId: 33,
          parentPaneId: 12,
          tabId: 22,
          spaceId: "sp-child",
          worktreePath: "/worktrees/feat-x",
          agent: "codex",
          taskId: "task_1",
          taskTitle: "Implement API endpoint",
          status: "active",
          updatedAtMs: 0,
        },
      ],
    };
    const treeSpy = vi
      .spyOn(projectsCommands, "orchestrationAgentTree")
      .mockResolvedValue(treePayload);
    const paneSpy = vi
      .spyOn(commands, "workspacePane")
      .mockResolvedValue(null as never);

    mockAgentsSignal.value = {
      "1": {
        ptyId: 1,
        leafId: 12,
        tabId: 11,
        activity: null,
        managed: null,
        session: {
          ptyId: 1,
          paneId: 12,
          agent: "claude",
          state: "needs-input",
          waitingReason: null,
          sessionId: "sess-1",
          transcriptPath: null,
          cwd: "/repos/terux",
          lastMessage: null,
          lastPrompt: null,
          currentTool: null,
          runningTools: {},
          subagents: {
            sub1: {
              id: "sub1",
              type: "Explore",
              state: "running",
              startedAt: 100,
              endedAt: null,
              message: "Reading routes",
            },
          },
          pendingPermissions: [],
          turn: 2,
          provenance: "hook",
          startedAt: 100,
          updatedAt: 200,
          stateSince: 200,
          attentionSince: 200,
        },
      },
      "2": {
        ptyId: 2,
        leafId: 33,
        tabId: 22,
        activity: null,
        managed: null,
        session: {
          ptyId: 2,
          paneId: 33,
          agent: "codex",
          state: "working",
          waitingReason: null,
          sessionId: null,
          transcriptPath: null,
          cwd: "/worktrees/feat-x",
          lastMessage: null,
          lastPrompt: null,
          currentTool: null,
          runningTools: {},
          subagents: {},
          pendingPermissions: [],
          turn: 1,
          provenance: "process",
          startedAt: 150,
          updatedAt: 250,
          stateSince: 150,
          attentionSince: null,
        },
      },
    };

    const spaces = [
      makeSpace("sp-main", "/repos/terux"),
      makeSpace("sp-child", "/worktrees/feat-x"),
    ];

    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={spaces}
        activeSpaceId="sp-main"
        onCloseSpace={vi.fn()}
      />
    ));

    expect(await ui.findByText("Implement API endpoint")).toBeTruthy();
    expect(ui.getByText("primary")).toBeTruthy();
    expect(ui.getByText("1 agent")).toBeTruthy();
    expect(ui.getByText("Claude")).toBeTruthy();
    expect(ui.getByText("Asking")).toBeTruthy();
    expect(ui.getByText("Explore")).toBeTruthy();
    expect(
      ui.getByText("Install agent hooks for live questions and subagents"),
    ).toBeTruthy();
    expect(treeSpy).toHaveBeenCalledTimes(1);

    fireEvent.click(ui.getByRole("button", { name: /Implement API endpoint/ }));
    await vi.waitFor(() => {
      expect(workspaceAction).toHaveBeenNthCalledWith(1, {
        kind: "switchSpace",
        spaceId: "sp-child",
      });
      expect(workspaceAction).toHaveBeenNthCalledWith(2, {
        kind: "focusTab",
        tabId: 22,
      });
      expect(paneSpy).toHaveBeenCalledWith(22, { kind: "focus", leafId: 33 });
    });

    fireEvent.click(ui.getByRole("button", { name: "1 agent" }));
    await vi.waitFor(() => {
      expect(ui.queryByText("Claude")).toBeNull();
    });
    fireEvent.click(ui.getByRole("button", { name: "1 agent" }));
    await vi.waitFor(() => {
      expect(ui.getByText("Claude")).toBeTruthy();
    });
  });

  it("renders AI brand icons, prompt previews, and relative ages for agy and cursor sessions", async () => {
    localStorage.setItem(
      "terax.projects.expanded",
      JSON.stringify([sampleProject.id]),
    );
    vi.spyOn(commands, "projectList").mockResolvedValue({
      projects: [sampleProject],
      cloneDir: "/Users/dev/Terux/Projects",
    });
    vi.spyOn(commands, "gitWorktreeList").mockResolvedValue([mainWorktree]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([]);

    const recentMs = Date.now() - 8 * 3_600_000;
    vi.spyOn(projectsCommands, "orchestrationAgentTree").mockResolvedValue({
      panes: [
        { paneId: 10, tabId: 1, spaceId: "sp-main", title: "zsh" },
        { paneId: 20, tabId: 2, spaceId: "sp-main", title: "Using interview" },
      ],
      workers: [],
    });

    mockAgentsSignal.value = {
      "1": {
        ptyId: 1,
        leafId: 10,
        tabId: 1,
        activity: null,
        managed: null,
        session: {
          ptyId: 1,
          paneId: 10,
          agent: "claude",
          state: "done",
          waitingReason: null,
          sessionId: null,
          transcriptPath: null,
          cwd: "/repos/terux",
          lastMessage: null,
          lastPrompt: "Refactor queue",
          currentTool: null,
          runningTools: {},
          subagents: {},
          pendingPermissions: [],
          turn: 1,
          provenance: "hook",
          startedAt: recentMs,
          updatedAt: recentMs,
          stateSince: recentMs,
          attentionSince: null,
        },
      },
      "2": {
        ptyId: 2,
        leafId: 20,
        tabId: 2,
        activity: null,
        managed: null,
        session: {
          ptyId: 2,
          paneId: 20,
          agent: "agy",
          state: "done",
          waitingReason: null,
          sessionId: null,
          transcriptPath: null,
          cwd: "/repos/terux",
          lastMessage: null,
          lastPrompt: null,
          currentTool: null,
          runningTools: {},
          subagents: {},
          pendingPermissions: [],
          turn: 1,
          provenance: "process",
          startedAt: recentMs,
          updatedAt: recentMs,
          stateSince: recentMs,
          attentionSince: null,
        },
      },
    };

    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={[makeSpace("sp-main", "/repos/terux")]}
        activeSpaceId="sp-main"
        onCloseSpace={vi.fn()}
      />
    ));

    expect(await ui.findByText("2 agents")).toBeTruthy();
    expect(ui.getByText("Refactor queue")).toBeTruthy();
    expect(ui.getByText("Using interview")).toBeTruthy();
    expect(ui.getAllByText("8h")).toHaveLength(2);
    expect(document.querySelector('[data-agent="claude"]')).toBeTruthy();
    expect(document.querySelector('[data-agent="agy"]')).toBeTruthy();
    expect(
      ui.queryByText("Install agent hooks for live questions and subagents"),
    ).toBeNull();
  });

  it("creates a manual worktree from the project New worktree action", async () => {
    localStorage.setItem(
      "terax.projects.expanded",
      JSON.stringify([sampleProject.id]),
    );
    vi.spyOn(commands, "projectList").mockResolvedValue({
      projects: [sampleProject],
      cloneDir: "/Users/dev/Terux/Projects",
    });
    vi.spyOn(commands, "gitWorktreeList")
      .mockResolvedValueOnce([mainWorktree])
      .mockResolvedValueOnce([mainWorktree, featWorktree]);
    vi.spyOn(commands, "taskWorktreeList")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([activeTask]);
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "orchestrationAgentTree").mockResolvedValue({
      panes: [],
      workers: [],
    });

    const createSpy = vi
      .spyOn(commands, "taskWorktreeCreate")
      .mockResolvedValue({
        task: activeTask,
        env: {},
        setupScript: "",
        copied: [],
        shared: [],
        skipped: [],
        includeTruncated: false,
      });

    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={[]}
        activeSpaceId={null}
        onCloseSpace={vi.fn()}
      />
    ));

    const newButton = await ui.findByRole("button", { name: "New worktree" });
    fireEvent.click(newButton);
    flush();

    const nameInput = await ui.findByLabelText("New worktree name");
    const baseInput = ui.getByLabelText("Base branch (optional)");
    fireEvent.input(nameInput, { target: { value: "feat-x" } });
    fireEvent.input(baseInput, { target: { value: "main" } });
    flush();
    await vi.waitFor(() => {
      expect(
        (ui.getByRole("button", { name: "Create" }) as HTMLButtonElement)
          .disabled,
      ).toBe(false);
    });
    fireEvent.submit(nameInput.closest("form") as HTMLFormElement);

    await vi.waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith(
        "/repos/terux",
        { name: "feat-x", base: { kind: "branch", name: "main" } },
        null,
      );
      expect(workspaceAction).toHaveBeenCalledWith({
        kind: "createSpace",
        name: "feat-x",
        root: "/worktrees/feat-x",
        env: { kind: "local" },
        projectId: "p-1234",
      });
    });
  });

  it("right-clicking a worktree allows deleting non-main worktrees and never main", async () => {
    localStorage.setItem(
      "terax.projects.expanded",
      JSON.stringify([sampleProject.id]),
    );
    vi.spyOn(commands, "projectList").mockResolvedValue({
      projects: [sampleProject],
      cloneDir: "/Users/dev/Terux/Projects",
    });
    vi.spyOn(commands, "gitWorktreeList")
      .mockResolvedValueOnce([mainWorktree, featWorktree])
      .mockResolvedValueOnce([mainWorktree]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([activeTask]);
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "orchestrationAgentTree").mockResolvedValue({
      panes: [],
      workers: [],
    });

    const removeSpy = vi
      .spyOn(commands, "gitWorktreeRemove")
      .mockResolvedValueOnce({
        removed: false,
        path: featWorktree.path,
        branch: featWorktree.branch,
        dirtyTotal: 1,
        dirtyFiles: [],
        untrackedCount: 0,
        unmergedCommits: 0,
        blockers: ["dirty"],
        ignoredFiles: [],
        ignoredTotal: 0,
        ignoredRegenerable: 0,
        ignoredIdentical: 0,
        inconclusive: [],
        lockReason: null,
      })
      .mockResolvedValueOnce({
        removed: true,
        path: featWorktree.path,
        branch: featWorktree.branch,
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
      });

    const onCloseSpace = vi.fn();
    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={[makeSpace("sp-feat", "/worktrees/feat-x")]}
        activeSpaceId={null}
        onCloseSpace={onCloseSpace}
      />
    ));

    const mainBtn = await ui.findByRole("button", { name: /main/ });
    fireEvent.contextMenu(mainBtn.closest(".group\\/wt") as HTMLElement);
    flush();

    const mainMenu = await screen.findByRole("menu", {
      name: "Worktree actions for main",
    });
    expect(
      within(mainMenu).getByRole("menuitem", { name: "New worktree" }),
    ).toBeTruthy();
    expect(
      within(mainMenu).queryByRole("menuitem", { name: "Delete worktree" }),
    ).toBeNull();
    expect(
      within(mainMenu).queryByRole("menuitem", { name: "Archive worktree" }),
    ).toBeNull();

    fireEvent.keyDown(mainMenu, { key: "Escape" });
    flush();

    const featBtn = ui.getByRole("button", { name: /task\/feat-x/ });
    fireEvent.contextMenu(featBtn.closest(".group\\/wt") as HTMLElement);
    flush();

    const featMenu = await screen.findByRole("menu", {
      name: "Worktree actions for feat-x",
    });
    fireEvent.click(
      within(featMenu).getByRole("menuitem", { name: "Delete worktree" }),
    );
    flush();

    const confirmDialog = await screen.findByRole("alertdialog", {
      name: "Delete worktree feat-x?",
    });
    fireEvent.click(
      within(confirmDialog).getByRole("button", { name: "Delete worktree" }),
    );

    const forceDialog = await screen.findByRole("alertdialog", {
      name: /Force remove task\/feat-x\?/,
    });
    fireEvent.click(
      within(forceDialog).getByRole("button", { name: "Force remove" }),
    );

    await vi.waitFor(() => {
      expect(removeSpy).toHaveBeenNthCalledWith(
        1,
        "/repos/terux",
        "/worktrees/feat-x",
        false,
        null,
      );
      expect(removeSpy).toHaveBeenNthCalledWith(
        2,
        "/repos/terux",
        "/worktrees/feat-x",
        true,
        null,
      );
      expect(onCloseSpace).toHaveBeenCalledWith("sp-feat");
    });
  });
});
