import type {
  Agent_Serialize,
  AgentEntity_Serialize,
  AgentState,
  OrchestrationAgentTree_Serialize,
  OrchestrationWorkerNode_Serialize,
  Provenance,
  SpaceMeta_Serialize,
  SubagentSummary_Serialize,
} from "@/core/commands";
import {
  buildWorktreeAgentTrees,
  formatAgentName,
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
      lastMessage: null,
      lastPrompt: null,
      currentTool: null,
      runningTools: {},
      subagents: opts.subagents ?? {},
      pendingPermissions: [],
      turn: 1,
      provenance: opts.provenance ?? "hook",
      startedAt: 1000,
      updatedAt: 2000,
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
    expect(mapAgentStateToBadge("exited")).toBe("Exited");
    expect(mapAgentStateToBadge("error")).toBe("Failed");

    expect(mapDispatchStatusToBadge("active")).toBe("Running");
    expect(mapDispatchStatusToBadge("succeeded")).toBe("Finished");
    expect(mapDispatchStatusToBadge("failed")).toBe("Failed");
    expect(mapDispatchStatusToBadge("stopped")).toBe("Exited");

    expect(formatAgentName("cursor-agent")).toBe("Cursor");
    expect(formatAgentName("opencode")).toBe("OpenCode");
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
      panes: [{ paneId: 11, tabId: 101, spaceId: "sp-main" }],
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
        { paneId: 10, tabId: 100, spaceId: "sp-main" },
        { paneId: 20, tabId: 200, spaceId: "sp-child" },
        { paneId: 30, tabId: 300, spaceId: "sp-child" },
        { paneId: 40, tabId: 400, spaceId: "sp-child" },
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
          status: "succeeded",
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
          status: "failed",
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
    expect(depth2.badge).toBe("Finished");
    expect(depth2.children).toHaveLength(1);

    const depth3 = depth2.children[0];
    expect(depth3.label).toBe("Depth 3 check");
    expect(depth3.badge).toBe("Failed");
  });

  it("breaks cycles safely when parentPaneId forms a loop", () => {
    const spaces = [makeSpace("sp-main", "/repos/app")];
    const tree: OrchestrationAgentTree_Serialize = {
      panes: [
        { paneId: 10, tabId: 100, spaceId: "sp-main" },
        { paneId: 20, tabId: 200, spaceId: "sp-main" },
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
});
