import type {
  Agent_Serialize,
  AgentEntity_Serialize,
  AgentState,
  Provenance,
  SpaceMeta_Serialize,
  SubagentSummary_Serialize,
} from "@/core/commands";
import type {
  OrchestrationAgentTree_Serialize,
  OrchestrationWorkerNode_Serialize,
} from "@/core/projectsBindings";
import {
  buildWorktreeAgentTrees,
  canonicalAgentId,
  cleanPaneTitlePreview,
  cleanSessionPreview,
  formatAgentName,
  formatRelativeAge,
  mapAgentStateToBadge,
  mapDispatchStatusToBadge,
} from "@/features/projects/agentTree";
import { describe, expect, it } from "vitest";

function makeSpace(id: string, root: string | null): SpaceMeta_Serialize {
  return {
    id,
    name: id,
    root,
    env: { kind: "local" },
    createdAt: null,
    updatedAt: null,
  };
}

function makeAgentEntity(opts: {
  ptyId: number;
  leafId: number;
  tabId: number;
  agent?: string;
  state: AgentState;
  cwd?: string | null;
  lastPrompt?: string | null;
  lastMessage?: string | null;
  startedAt?: number;
  updatedAt?: number;
  provenance?: Provenance;
  subagents?: Record<string, SubagentSummary_Serialize>;
  waitingReason?: Agent_Serialize["waitingReason"];
}): AgentEntity_Serialize {
  return {
    ptyId: opts.ptyId,
    leafId: opts.leafId,
    tabId: opts.tabId,
    activity: null,
    managed: null,
    session: {
      ptyId: opts.ptyId,
      paneId: opts.leafId,
      agent: opts.agent ?? "claude",
      state: opts.state,
      waitingReason: opts.waitingReason ?? null,
      sessionId: `sess-${opts.ptyId}`,
      transcriptPath: null,
      cwd: opts.cwd ?? null,
      lastMessage: opts.lastMessage ?? null,
      lastPrompt: opts.lastPrompt ?? null,
      currentTool: null,
      runningTools: {},
      subagents: opts.subagents ?? {},
      pendingPermissions: [],
      turn: 1,
      provenance: opts.provenance ?? "hook",
      startedAt: opts.startedAt ?? 1000,
      updatedAt: opts.updatedAt ?? 2000,
      stateSince: 1000,
      attentionSince: null,
    },
  };
}

function makeWorker(
  partial: Partial<OrchestrationWorkerNode_Serialize> & {
    dispatchId: string;
    paneId: number;
    spaceId: string;
    worktreePath: string;
  },
): OrchestrationWorkerNode_Serialize {
  return {
    workerId: partial.workerId ?? `wkr_${partial.dispatchId}`,
    runId: partial.runId ?? "run_1",
    dispatchId: partial.dispatchId,
    paneId: partial.paneId,
    parentPaneId: partial.parentPaneId ?? null,
    tabId: partial.tabId ?? partial.paneId + 100,
    spaceId: partial.spaceId,
    worktreePath: partial.worktreePath,
    agent: partial.agent ?? "claude",
    taskId: partial.taskId ?? `task_${partial.dispatchId}`,
    taskTitle: partial.taskTitle ?? `Task ${partial.dispatchId}`,
    status: partial.status ?? "active",
    updatedAtMs: partial.updatedAtMs ?? 0,
  };
}

describe("agentTree", () => {
  it("maps every AgentState and DispatchStatus to the contract badge", () => {
    expect(mapAgentStateToBadge("starting")).toBe("Running");
    expect(mapAgentStateToBadge("working")).toBe("Running");
    expect(mapAgentStateToBadge("needs-input")).toBe("Asking");
    expect(mapAgentStateToBadge("needs-approval")).toBe("Asking");
    expect(mapAgentStateToBadge("done")).toBe("Finished");
    expect(mapAgentStateToBadge("idle")).toBe("Finished");
    expect(mapAgentStateToBadge("idle", "idle")).toBe("Finished");
    expect(mapAgentStateToBadge("idle", "canceled")).toBe("Canceled");
    expect(mapAgentStateToBadge("exited")).toBe("Exited");
    expect(mapAgentStateToBadge("error")).toBe("Failed");
    expect(mapAgentStateToBadge("error", "error")).toBe("Failed");
    expect(mapAgentStateToBadge("error", "rate-limit")).toBe("Rate limit");

    expect(mapDispatchStatusToBadge("active")).toBe("Running");
    expect(mapDispatchStatusToBadge("succeeded")).toBe("Finished");
    expect(mapDispatchStatusToBadge("canceled")).toBe("Canceled");
    expect(mapDispatchStatusToBadge("cancelled")).toBe("Canceled");
    expect(mapDispatchStatusToBadge("failed")).toBe("Failed");
    expect(mapDispatchStatusToBadge("stopped")).toBe("Exited");

    expect(formatAgentName("cursor-agent")).toBe("Cursor");
    expect(formatAgentName("agent")).toBe("Cursor");
    expect(formatAgentName("agy")).toBe("Antigravity");
    expect(formatAgentName("antigravity")).toBe("Antigravity");
    expect(formatAgentName("copilot")).toBe("Copilot");
    expect(formatAgentName("opencode")).toBe("OpenCode");

    expect(canonicalAgentId("agy")).toBe("agy");
    expect(canonicalAgentId("antigravity")).toBe("agy");
    expect(canonicalAgentId("agent")).toBe("cursor");
    expect(canonicalAgentId("cursor-agent")).toBe("cursor");
    expect(canonicalAgentId("github-copilot-cli")).toBe("copilot");
    expect(canonicalAgentId("aider-chat")).toBe("aider");
  });

  it("matches worktrees by pane space first, then cwd prefix, and maps subagents and hook hints", () => {
    const spaces = [
      makeSpace("sp-main", "/repos/app"),
      makeSpace("sp-feat", "/wt/feat"),
    ];
    const agents: Record<string, AgentEntity_Serialize> = {
      "1": makeAgentEntity({
        ptyId: 1,
        leafId: 11,
        tabId: 101,
        agent: "claude",
        state: "needs-input",
        provenance: "hook",
        subagents: {
          s2: {
            id: "s2",
            type: "Plan",
            state: "done",
            startedAt: 20,
            endedAt: 30,
            message: null,
          },
          s1: {
            id: "s1",
            type: "Explore",
            state: "running",
            startedAt: 10,
            endedAt: null,
            message: "Scanning files",
          },
        },
      }),
      "2": makeAgentEntity({
        ptyId: 2,
        leafId: 22,
        tabId: 202,
        agent: "codex",
        state: "working",
        provenance: "process",
        cwd: "/wt/feat/packages/core",
      }),
    };
    const tree: OrchestrationAgentTree_Serialize = {
      panes: [{ paneId: 11, tabId: 101, spaceId: "sp-main", title: null }],
      workers: [],
    };

    const result = buildWorktreeAgentTrees(
      ["/repos/app", "/wt/feat"],
      spaces,
      agents,
      tree,
    );

    expect(result.anyHooksMissing).toBe(true);
    const mainNodes = result.byWorktreePath.get("/repos/app") ?? [];
    expect(mainNodes).toHaveLength(1);
    expect(mainNodes[0]).toMatchObject({
      paneId: 11,
      tabId: 101,
      spaceId: "sp-main",
      badge: "Asking",
      hooksMissing: false,
    });
    expect(mainNodes[0].subagents).toEqual([
      {
        id: "s1",
        label: "Explore",
        badge: "Running",
        message: "Scanning files",
      },
      { id: "s2", label: "Plan", badge: "Finished", message: null },
    ]);

    const featNodes = result.byWorktreePath.get("/wt/feat") ?? [];
    expect(featNodes).toHaveLength(1);
    expect(featNodes[0]).toMatchObject({
      paneId: 22,
      agentName: "Codex",
      badge: "Running",
      hooksMissing: true,
    });
  });

  it("nests P4 child workers across spaces up to depth 3 without duplicating at child root", () => {
    const spaces = [
      makeSpace("sp-main", "/repos/app"),
      makeSpace("sp-child", "/wt/child"),
    ];
    const agents: Record<string, AgentEntity_Serialize> = {
      "1": makeAgentEntity({
        ptyId: 1,
        leafId: 10,
        tabId: 100,
        agent: "claude",
        state: "working",
        provenance: "hook",
      }),
      "2": makeAgentEntity({
        ptyId: 2,
        leafId: 20,
        tabId: 200,
        agent: "claude",
        state: "needs-input",
        provenance: "hook",
      }),
    };
    const tree: OrchestrationAgentTree_Serialize = {
      panes: [
        { paneId: 10, tabId: 100, spaceId: "sp-main", title: null },
        { paneId: 20, tabId: 200, spaceId: "sp-child", title: null },
        { paneId: 30, tabId: 300, spaceId: "sp-child", title: null },
        { paneId: 40, tabId: 400, spaceId: "sp-child", title: null },
      ],
      workers: [
        makeWorker({
          dispatchId: "dsp_1",
          paneId: 20,
          parentPaneId: 10,
          tabId: 200,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          taskTitle: "Implement API",
          status: "active",
        }),
        makeWorker({
          dispatchId: "dsp_2",
          paneId: 30,
          parentPaneId: 20,
          tabId: 300,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "command",
          taskTitle: "Run migration",
          status: "active",
        }),
        makeWorker({
          dispatchId: "dsp_3",
          paneId: 40,
          parentPaneId: 30,
          tabId: 400,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "command",
          taskTitle: "Depth 3 check",
          status: "active",
        }),
      ],
    };

    const result = buildWorktreeAgentTrees(
      ["/repos/app", "/wt/child"],
      spaces,
      agents,
      tree,
    );

    expect(result.anyHooksMissing).toBe(false);
    expect(result.byWorktreePath.get("/wt/child")).toBeUndefined();

    const mainNodes = result.byWorktreePath.get("/repos/app") ?? [];
    expect(mainNodes).toHaveLength(1);
    expect(mainNodes[0].children).toHaveLength(1);

    const depth1 = mainNodes[0].children[0];
    expect(depth1.label).toBe("Implement API");
    expect(depth1.badge).toBe("Asking");
    expect(depth1.spaceId).toBe("sp-child");
    expect(depth1.children).toHaveLength(1);

    const depth2 = depth1.children[0];
    expect(depth2.label).toBe("Run migration");
    expect(depth2.badge).toBe("Running");
    expect(depth2.children).toHaveLength(1);

    const depth3 = depth2.children[0];
    expect(depth3.label).toBe("Depth 3 check");
    expect(depth3.badge).toBe("Running");
  });

  it("detaches finished child workers, honors live done state, and ignores dead or stopped ghost workers", () => {
    const spaces = [
      makeSpace("sp-main", "/repos/app"),
      makeSpace("sp-child", "/wt/child"),
    ];
    const agents: Record<string, AgentEntity_Serialize> = {
      "1": makeAgentEntity({
        ptyId: 1,
        leafId: 10,
        tabId: 100,
        agent: "claude",
        state: "working",
        provenance: "hook",
      }),
      "2": makeAgentEntity({
        ptyId: 2,
        leafId: 21,
        tabId: 201,
        agent: "codex",
        state: "done",
        provenance: "osc",
      }),
      "3": makeAgentEntity({
        ptyId: 3,
        leafId: 22,
        tabId: 202,
        agent: "codex",
        state: "idle",
        provenance: "hook",
      }),
      "4": makeAgentEntity({
        ptyId: 4,
        leafId: 23,
        tabId: 203,
        agent: "codex",
        state: "exited",
        provenance: "process",
      }),
    };
    const tree: OrchestrationAgentTree_Serialize = {
      panes: [
        { paneId: 10, tabId: 100, spaceId: "sp-main", title: null },
        { paneId: 21, tabId: 201, spaceId: "sp-child", title: null },
        { paneId: 22, tabId: 202, spaceId: "sp-child", title: null },
        { paneId: 23, tabId: 203, spaceId: "sp-child", title: null },
        { paneId: 24, tabId: 204, spaceId: "sp-child", title: null },
        { paneId: 25, tabId: 205, spaceId: "sp-child", title: null },
      ],
      workers: [
        makeWorker({
          dispatchId: "dsp_done_live",
          paneId: 21,
          parentPaneId: 10,
          tabId: 201,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "codex",
          taskTitle: "Turn complete worker",
          status: "active",
        }),
        makeWorker({
          dispatchId: "dsp_settled",
          paneId: 22,
          parentPaneId: 10,
          tabId: 202,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "codex",
          taskTitle: "Settled worker",
          status: "succeeded",
        }),
        makeWorker({
          dispatchId: "dsp_exited",
          paneId: 23,
          parentPaneId: 10,
          tabId: 203,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "codex",
          taskTitle: "Exited worker",
          status: "active",
        }),
        makeWorker({
          dispatchId: "dsp_failed_fallback",
          paneId: 24,
          parentPaneId: 10,
          tabId: 204,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "codex",
          taskTitle: "Failed fallback worker",
          status: "failed",
        }),
        makeWorker({
          dispatchId: "dsp_stopped_fallback",
          paneId: 25,
          parentPaneId: 10,
          tabId: 205,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "codex",
          taskTitle: "Stopped fallback worker",
          status: "stopped",
        }),
        makeWorker({
          dispatchId: "dsp_ghost",
          paneId: 99,
          parentPaneId: 10,
          tabId: 999,
          spaceId: "sp-child",
          worktreePath: "/wt/child",
          agent: "codex",
          taskTitle: "Ghost missing pane",
          status: "active",
        }),
      ],
    };

    const result = buildWorktreeAgentTrees(
      ["/repos/app", "/wt/child"],
      spaces,
      agents,
      tree,
    );

    const mainNodes = result.byWorktreePath.get("/repos/app") ?? [];
    expect(mainNodes).toHaveLength(1);
    expect(mainNodes[0].children.map((n) => [n.label, n.badge])).toEqual([
      ["Turn complete worker", "Finished"],
    ]);

    const childNodes = result.byWorktreePath.get("/wt/child") ?? [];
    expect(childNodes.map((n) => [n.label, n.badge])).toEqual([
      ["Settled worker", "Finished"],
      ["Exited worker", "Exited"],
      ["Failed fallback worker", "Failed"],
    ]);
  });

  it("breaks cycles safely when parentPaneId forms a loop", () => {
    const spaces = [makeSpace("sp-main", "/repos/app")];
    const tree: OrchestrationAgentTree_Serialize = {
      panes: [
        { paneId: 10, tabId: 100, spaceId: "sp-main", title: null },
        { paneId: 20, tabId: 200, spaceId: "sp-main", title: null },
      ],
      workers: [
        makeWorker({
          dispatchId: "dsp_a",
          paneId: 10,
          parentPaneId: 20,
          spaceId: "sp-main",
          worktreePath: "/repos/app",
          taskTitle: "Worker A",
        }),
        makeWorker({
          dispatchId: "dsp_b",
          paneId: 20,
          parentPaneId: 10,
          spaceId: "sp-main",
          worktreePath: "/repos/app",
          taskTitle: "Worker B",
        }),
      ],
    };

    const result = buildWorktreeAgentTrees(
      ["/repos/app"],
      spaces,
      undefined,
      tree,
    );
    const nodes = result.byWorktreePath.get("/repos/app") ?? [];
    expect(nodes.map((n) => n.label)).toEqual(["Worker A", "Worker B"]);
    expect(nodes[0].children).toEqual([]);
    expect(nodes[1].children).toEqual([]);
  });

  it("derives clean session labels, relative ages, and hook eligibility per CLI", () => {
    const now = 1_800_000_000_000;
    expect(formatRelativeAge(now - 20_000, now)).toBe("now");
    expect(formatRelativeAge(now - 12 * 60_000, now)).toBe("12m");
    expect(formatRelativeAge(now - 8 * 3_600_000, now)).toBe("8h");
    expect(formatRelativeAge(now - 3 * 86_400_000, now)).toBe("3d");
    expect(formatRelativeAge(now - 21 * 86_400_000, now)).toBe("3w");
    expect(formatRelativeAge(100, now)).toBeNull();

    expect(
      cleanSessionPreview(
        "[TETRA ORCHESTRATION WORKER PREAMBLE]\nTask Title: Build icons\nTask Spec:\nx",
      ),
    ).toBe("Build icons");
    expect(cleanSessionPreview("✳   Using\n  interview   **P4** ")).toBe(
      "Using interview **P4**",
    );
    expect(cleanPaneTitlePreview("zsh", "Claude", "/repos/app")).toBeNull();
    expect(cleanPaneTitlePreview("app", "Claude", "/repos/app")).toBeNull();
    expect(
      cleanPaneTitlePreview("✳ Fix auth middleware", "Cursor", "/repos/app"),
    ).toBe("Fix auth middleware");

    const spaces = [makeSpace("sp-main", "/repos/app")];
    const agents: Record<string, AgentEntity_Serialize> = {
      "1": makeAgentEntity({
        ptyId: 1,
        leafId: 11,
        tabId: 101,
        agent: "claude",
        state: "done",
        provenance: "hook",
        lastPrompt: "Refactor auth guards",
        updatedAt: now - 8 * 3_600_000,
      }),
      "2": makeAgentEntity({
        ptyId: 2,
        leafId: 22,
        tabId: 102,
        agent: "agy",
        state: "done",
        provenance: "process",
        updatedAt: now - 3 * 86_400_000,
      }),
      "3": makeAgentEntity({
        ptyId: 3,
        leafId: 33,
        tabId: 103,
        agent: "cursor",
        state: "working",
        provenance: "process",
        lastMessage: "Checking types",
        updatedAt: now - 10_000,
      }),
    };
    const tree: OrchestrationAgentTree_Serialize = {
      panes: [
        { paneId: 11, tabId: 101, spaceId: "sp-main", title: "zsh" },
        {
          paneId: 22,
          tabId: 102,
          spaceId: "sp-main",
          title: "Using interview - P4",
        },
        { paneId: 33, tabId: 103, spaceId: "sp-main", title: "Terminal" },
      ],
      workers: [],
    };

    const result = buildWorktreeAgentTrees(
      ["/repos/app"],
      spaces,
      agents,
      tree,
      now,
    );
    expect(result.anyHooksMissing).toBe(false);

    const nodes = result.byWorktreePath.get("/repos/app") ?? [];
    expect(nodes.map((n) => [n.agentId, n.label, n.ageLabel])).toEqual([
      ["claude", "Refactor auth guards", "8h"],
      ["agy", "Using interview - P4", "3d"],
      ["cursor", "Checking types", "now"],
    ]);
  });

  it("maps canceled, rate-limit, asking, running, finished, and failed badges across non-Claude agents", () => {
    const now = 5_000_000;
    const spaces = [makeSpace("sp-main", "/repos/app")];
    const agents: Record<string, AgentEntity_Serialize> = {
      "1": makeAgentEntity({
        ptyId: 1,
        leafId: 11,
        tabId: 101,
        agent: "codex",
        state: "idle",
        waitingReason: "canceled",
        provenance: "process",
        lastPrompt: "Run smoke suite",
        updatedAt: now - 10_000,
      }),
      "2": makeAgentEntity({
        ptyId: 2,
        leafId: 22,
        tabId: 102,
        agent: "gemini",
        state: "error",
        waitingReason: "rate-limit",
        provenance: "process",
        lastPrompt: "Audit routes",
        updatedAt: now - 20_000,
      }),
      "3": makeAgentEntity({
        ptyId: 3,
        leafId: 33,
        tabId: 103,
        agent: "agy",
        state: "needs-input",
        waitingReason: "input",
        provenance: "process",
        lastPrompt: "Draft release notes",
        updatedAt: now - 30_000,
      }),
      "4": makeAgentEntity({
        ptyId: 4,
        leafId: 44,
        tabId: 104,
        agent: "cursor",
        state: "working",
        provenance: "process",
        lastPrompt: "Patch parser",
        updatedAt: now - 40_000,
      }),
      "5": makeAgentEntity({
        ptyId: 5,
        leafId: 55,
        tabId: 105,
        agent: "opencode",
        state: "done",
        provenance: "process",
        lastPrompt: "Summarize diff",
        updatedAt: now - 50_000,
      }),
      "6": makeAgentEntity({
        ptyId: 6,
        leafId: 66,
        tabId: 106,
        agent: "copilot",
        state: "error",
        waitingReason: "error",
        provenance: "process",
        lastPrompt: "Check CI logs",
        updatedAt: now - 60_000,
      }),
      "7": makeAgentEntity({
        ptyId: 7,
        leafId: 77,
        tabId: 107,
        agent: "gemini",
        state: "exited",
        provenance: "process",
        lastPrompt: "Closed helper",
        updatedAt: now - 70_000,
      }),
    };
    const tree: OrchestrationAgentTree_Serialize = {
      panes: [11, 22, 33, 44, 55, 66, 77].map((paneId, idx) => ({
        paneId,
        tabId: 101 + idx,
        spaceId: "sp-main",
        title: "Terminal",
      })),
      workers: [],
    };

    const result = buildWorktreeAgentTrees(
      ["/repos/app"],
      spaces,
      agents,
      tree,
      now,
    );
    const nodes = result.byWorktreePath.get("/repos/app") ?? [];
    expect(nodes.map((n) => [n.agentId, n.badge])).toEqual([
      ["codex", "Canceled"],
      ["gemini", "Rate limit"],
      ["agy", "Asking"],
      ["cursor", "Running"],
      ["opencode", "Finished"],
      ["copilot", "Failed"],
      ["gemini", "Exited"],
    ]);
  });
});
