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

const { mockAgentsSignal, mockTauri } = vi.hoisted(() => ({
  mockAgentsSignal: {
    value: undefined as Record<string, AgentEntity_Serialize> | undefined,
    notify: null as (() => void) | null,
  },
  mockTauri: {
    enabled: false,
    listeners: new Map<string, (event: { payload: unknown }) => void>(),
  },
}));

vi.mock("@tauri-apps/api/core", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@tauri-apps/api/core")>();
  return {
    ...actual,
    isTauri: () => mockTauri.enabled,
  };
});

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, cb: (ev: { payload: unknown }) => void) => {
    mockTauri.listeners.set(event, cb);
    return Promise.resolve(() => {
      mockTauri.listeners.delete(event);
    });
  }),
}));

vi.mock("@tauri-apps/plugin-opener", () => ({
  revealItemInDir: vi.fn().mockResolvedValue(null),
}));

vi.mock("@/features/tabs/workspaceAction", () => ({
  workspaceAction: vi.fn().mockResolvedValue(null),
}));

vi.mock("@/features/terminal/terminalAgents", async () => {
  const { createSignal } = await import("solid-js");
  const [tick, setTick] = createSignal(0);
  mockAgentsSignal.notify = () => setTick((n) => n + 1);
  return {
    useTerminalAgents: () => () => {
      tick();
      return mockAgentsSignal.value;
    },
  };
});

const sampleProject: ProjectView = {
  id: "p-1234",
  name: "tetra",
  root: "/repos/tetra",
  addedAt: 1000,
  exists: true,
};

const mainWorktree: WorktreeEntry_Serialize = {
  path: "/repos/tetra",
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
  root: "/repos/tetra",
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
  mockTauri.enabled = false;
  mockTauri.listeners.clear();
});

afterEach(() => {
  cleanup();
  mockAgentsSignal.value = undefined;
  mockTauri.enabled = false;
  mockTauri.listeners.clear();
  vi.restoreAllMocks();
  vi.mocked(workspaceAction).mockClear();
});

describe("ProjectsView", () => {
  it("renders empty state and adds a local repository folder", async () => {
    const projectList = vi
      .spyOn(commands, "projectList")
      .mockResolvedValueOnce({
        projects: [],
        cloneDir: "/Users/dev/Tetra/Projects",
      })
      .mockResolvedValueOnce({
        projects: [sampleProject],
        cloneDir: "/Users/dev/Tetra/Projects",
      });
    const fsPickPaths = vi
      .spyOn(commands, "fsPickPaths")
      .mockResolvedValue(["/repos/tetra"]);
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
      expect(projectAddLocal).toHaveBeenCalledWith("/repos/tetra");
      expect(projectList).toHaveBeenCalledTimes(2);
    });
    expect(await ui.findByText("tetra")).toBeTruthy();
  });

  it("shows stats on expanded rows, creates/switches spaces, and force-archives blocked tasks", async () => {
    localStorage.setItem(
      "terax.projects.expanded",
      JSON.stringify([sampleProject.id]),
    );
    vi.spyOn(commands, "projectList").mockResolvedValue({
      projects: [sampleProject],
      cloneDir: "/Users/dev/Tetra/Projects",
    });
    vi.spyOn(commands, "gitWorktreeList").mockResolvedValue([
      mainWorktree,
      featWorktree,
    ]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([activeTask]);
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([
      { path: "/repos/tetra", files: 2, added: 5, removed: 1, error: null },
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
        root: "/repos/tetra",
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
        "/repos/tetra",
        "task-x",
        false,
        null,
      );
      expect(archiveSpy).toHaveBeenNthCalledWith(
        2,
        "/repos/tetra",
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
      cloneDir: "/Users/dev/Tetra/Projects",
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
          cwd: "/repos/tetra",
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
      makeSpace("sp-main", "/repos/tetra"),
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
      cloneDir: "/Users/dev/Tetra/Projects",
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
          cwd: "/repos/tetra",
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
          cwd: "/repos/tetra",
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
        spaces={[makeSpace("sp-main", "/repos/tetra")]}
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
      cloneDir: "/Users/dev/Tetra/Projects",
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
        "/repos/tetra",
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
      cloneDir: "/Users/dev/Tetra/Projects",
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
        "/repos/tetra",
        "/worktrees/feat-x",
        false,
        null,
      );
      expect(removeSpy).toHaveBeenNthCalledWith(
        2,
        "/repos/tetra",
        "/worktrees/feat-x",
        true,
        null,
      );
      expect(onCloseSpace).toHaveBeenCalledWith("sp-feat");
    });
  });

  it("syncs external worktree create, branch change, and deletion via Tauri events and unwatches on cleanup", async () => {
    mockTauri.enabled = true;
    localStorage.setItem(
      "terax.projects.expanded",
      JSON.stringify([sampleProject.id]),
    );
    vi.spyOn(commands, "projectList").mockResolvedValue({
      projects: [sampleProject],
      cloneDir: "/Users/dev/Tetra/Projects",
    });
    const listSpy = vi
      .spyOn(commands, "gitWorktreeList")
      .mockResolvedValueOnce([mainWorktree])
      .mockResolvedValueOnce([mainWorktree, featWorktree])
      .mockResolvedValueOnce([
        mainWorktree,
        { ...featWorktree, branch: "task/renamed" },
      ])
      .mockResolvedValueOnce([mainWorktree]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "orchestrationAgentTree").mockResolvedValue({
      panes: [],
      workers: [],
    });
    const watchSpy = vi.spyOn(commands, "gitWatch").mockResolvedValue({
      watching: true,
      repo: "/repos/tetra/.git",
      watchedDirs: 4,
      truncated: false,
      reason: null,
    });
    const unwatchSpy = vi.spyOn(commands, "gitUnwatch").mockResolvedValue(null);

    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={[]}
        activeSpaceId={null}
        onCloseSpace={vi.fn()}
      />
    ));

    await ui.findByRole("button", { name: /main/ });
    await vi.waitFor(() => {
      expect(watchSpy).toHaveBeenCalledWith("/repos/tetra", null);
      expect(mockTauri.listeners.has("terax:worktrees-changed")).toBe(true);
      expect(mockTauri.listeners.has("terax:git-changed")).toBe(true);
    });

    mockTauri.listeners.get("terax:worktrees-changed")?.({
      payload: { repoRoot: "/repos/tetra" },
    });
    expect((await ui.findAllByText("task/feat-x")).length).toBeGreaterThan(0);

    mockTauri.listeners.get("terax:git-changed")?.({
      payload: { repo: "/repos/tetra/.git", kinds: ["worktrees"] },
    });
    expect((await ui.findAllByText("task/renamed")).length).toBeGreaterThan(0);

    mockTauri.listeners.get("terax:git-changed")?.({
      payload: { repo: "/repos/tetra/.git", kinds: ["worktrees"] },
    });
    await vi.waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(4);
      expect(ui.queryByText("task/renamed")).toBeNull();
    });

    ui.unmount();
    expect(unwatchSpy).toHaveBeenCalledWith("/repos/tetra/.git");
  });

  it("renders and reactively updates multi-AI state badges across non-Claude sessions", async () => {
    localStorage.setItem(
      "terax.projects.expanded",
      JSON.stringify([sampleProject.id]),
    );
    vi.spyOn(commands, "projectList").mockResolvedValue({
      projects: [sampleProject],
      cloneDir: "/Users/dev/Tetra/Projects",
    });
    vi.spyOn(commands, "gitWorktreeList").mockResolvedValue([mainWorktree]);
    vi.spyOn(commands, "taskWorktreeList").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "projectWorktreeStats").mockResolvedValue([]);
    vi.spyOn(projectsCommands, "orchestrationAgentTree").mockResolvedValue({
      panes: [
        { paneId: 101, tabId: 11, spaceId: "sp-main", title: "Terminal" },
        { paneId: 102, tabId: 12, spaceId: "sp-main", title: "Terminal" },
        { paneId: 103, tabId: 13, spaceId: "sp-main", title: "Terminal" },
        { paneId: 104, tabId: 14, spaceId: "sp-main", title: "Terminal" },
        { paneId: 105, tabId: 15, spaceId: "sp-main", title: "Terminal" },
      ],
      workers: [],
    });

    const baseSession = (
      ptyId: number,
      paneId: number,
      agent: string,
      state: "working" | "needs-input" | "idle" | "error" | "done",
      waitingReason: "input" | "canceled" | "rate-limit" | "error" | null,
      lastPrompt: string,
    ) => ({
      ptyId,
      leafId: paneId,
      tabId: paneId - 90,
      activity: null,
      managed: null,
      session: {
        ptyId,
        paneId,
        agent,
        state,
        waitingReason,
        sessionId: null,
        transcriptPath: null,
        cwd: "/repos/tetra",
        lastMessage: null,
        lastPrompt,
        currentTool: null,
        runningTools: {},
        subagents: {},
        pendingPermissions: [],
        turn: 1,
        provenance: "process" as const,
        startedAt: 100,
        updatedAt: 200 + ptyId,
        stateSince: 200,
        attentionSince: state === "needs-input" || state === "error" ? 200 : null,
      },
    });

    mockAgentsSignal.value = {
      "1": baseSession(1, 101, "codex", "needs-input", "input", "Codex step"),
      "2": baseSession(2, 102, "gemini", "idle", "canceled", "Gemini step"),
      "3": baseSession(3, 103, "agy", "error", "rate-limit", "Antigravity step"),
      "4": baseSession(4, 104, "cursor", "error", "error", "Cursor step"),
      "5": baseSession(5, 105, "opencode", "working", null, "OpenCode step"),
    };

    const ui = render(() => (
      <ProjectsView
        visible={true}
        spaces={[makeSpace("sp-main", "/repos/tetra")]}
        activeSpaceId="sp-main"
        onCloseSpace={vi.fn()}
      />
    ));

    expect(await ui.findByText("Asking")).toBeTruthy();
    expect(ui.getByText("Canceled")).toBeTruthy();
    expect(ui.getByText("Rate limit")).toBeTruthy();
    expect(ui.getByText("Failed")).toBeTruthy();
    expect(
      ui.getByRole("button", { name: /OpenCode step/ }).getAttribute("title"),
    ).toContain("Running");

    mockAgentsSignal.value = {
      "1": baseSession(1, 101, "codex", "working", null, "Codex step"),
      "2": baseSession(2, 102, "gemini", "idle", "canceled", "Gemini step"),
      "3": baseSession(3, 103, "agy", "error", "rate-limit", "Antigravity step"),
      "4": baseSession(4, 104, "cursor", "error", "error", "Cursor step"),
      "5": baseSession(5, 105, "opencode", "done", null, "OpenCode step"),
    };
    mockAgentsSignal.notify?.();
    flush();

    await vi.waitFor(() => {
      expect(ui.queryByText("Asking")).toBeNull();
      expect(
        ui.getByRole("button", { name: /Codex step/ }).getAttribute("title"),
      ).toContain("Running");
      expect(
        ui.getByRole("button", { name: /OpenCode step/ }).getAttribute("title"),
      ).toContain("Finished");
    });
  });
});
