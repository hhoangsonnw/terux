import type {
  AgentEntity_Serialize,
  AgentState,
  OrchestrationAgentTree_Serialize,
  OrchestrationPaneNode,
  OrchestrationWorkerNode_Serialize,
  SpaceMeta_Serialize,
  SubagentSummary_Serialize,
} from "@/core/commands";
import { normalizePath } from "./projectModel";

export type AgentTreeBadge =
  | "Running"
  | "Asking"
  | "Finished"
  | "Exited"
  | "Failed";

export type SubagentTreeRow = {
  id: string;
  label: string;
  badge: "Running" | "Finished";
  message: string | null;
};

export type AgentSessionNode = {
  key: string;
  paneId: number | null;
  tabId: number | null;
  spaceId: string | null;
  label: string;
  agentName: string;
  badge: AgentTreeBadge;
  detail: string | null;
  isWorker: boolean;
  dispatchId: string | null;
  hooksMissing: boolean;
  subagents: SubagentTreeRow[];
  children: AgentSessionNode[];
};

export type WorktreeAgentTrees = {
  byWorktreePath: ReadonlyMap<string, AgentSessionNode[]>;
  anyHooksMissing: boolean;
};

const MAX_NEST_DEPTH = 3;

export function mapAgentStateToBadge(state: AgentState): AgentTreeBadge {
  switch (state) {
    case "starting":
    case "working":
      return "Running";
    case "needs-input":
    case "needs-approval":
      return "Asking";
    case "done":
    case "idle":
      return "Finished";
    case "exited":
      return "Exited";
    case "error":
      return "Failed";
  }
}

export function mapDispatchStatusToBadge(status: string): AgentTreeBadge {
  switch (status) {
    case "active":
      return "Running";
    case "succeeded":
      return "Finished";
    case "failed":
      return "Failed";
    case "stopped":
      return "Exited";
    default:
      return "Running";
  }
}

export function formatAgentName(raw: string): string {
  const trimmed = raw.trim();
  const normalized = trimmed.toLowerCase();
  switch (normalized) {
    case "claude":
      return "Claude";
    case "codex":
      return "Codex";
    case "gemini":
      return "Gemini";
    case "opencode":
      return "OpenCode";
    case "cursor":
    case "cursor-agent":
      return "Cursor";
    case "qwen":
      return "Qwen";
    case "pi":
      return "Pi";
    case "command":
      return "Command";
    default:
      if (!trimmed) return "Agent";
      return trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
  }
}

type InternalNode = AgentSessionNode & {
  worktreeNorm: string | null;
  parentPaneId: number | null;
};

function compareNodes(a: AgentSessionNode, b: AgentSessionNode): number {
  const ap = a.paneId ?? Number.MAX_SAFE_INTEGER;
  const bp = b.paneId ?? Number.MAX_SAFE_INTEGER;
  if (ap !== bp) return ap - bp;
  return a.key.localeCompare(b.key);
}

function toSubagentRows(
  raw: Record<string, SubagentSummary_Serialize | undefined> | undefined,
): SubagentTreeRow[] {
  if (!raw) return [];
  const items = Object.values(raw).filter(
    (entry): entry is SubagentSummary_Serialize => entry !== undefined,
  );
  items.sort((a, b) => a.startedAt - b.startedAt || a.id.localeCompare(b.id));
  return items.map((item) => ({
    id: item.id,
    label: item.type || "Subagent",
    badge: item.state === "running" ? "Running" : "Finished",
    message: item.message,
  }));
}

function matchesPrefix(normCwd: string, normWorktree: string): boolean {
  if (normCwd === normWorktree) return true;
  if (normWorktree === "/") return normCwd.startsWith("/");
  return normCwd.startsWith(`${normWorktree}/`);
}

function hasAnyHooksMissing(nodes: readonly AgentSessionNode[]): boolean {
  for (const node of nodes) {
    if (node.hooksMissing) return true;
    if (node.children.length > 0 && hasAnyHooksMissing(node.children)) {
      return true;
    }
  }
  return false;
}

export function buildWorktreeAgentTrees(
  worktreePaths: readonly string[],
  spaces: readonly SpaceMeta_Serialize[],
  agents: Record<string, AgentEntity_Serialize> | undefined,
  tree: OrchestrationAgentTree_Serialize,
): WorktreeAgentTrees {
  const knownWorktrees = new Set<string>();
  const sortedWorktrees: string[] = [];
  for (const rawPath of worktreePaths) {
    const norm = normalizePath(rawPath);
    if (!knownWorktrees.has(norm)) {
      knownWorktrees.add(norm);
      sortedWorktrees.push(norm);
    }
  }
  sortedWorktrees.sort((a, b) => b.length - a.length || a.localeCompare(b));

  const paneById = new Map<number, OrchestrationPaneNode>();
  for (const pane of tree.panes) {
    paneById.set(pane.paneId, pane);
  }

  const spaceById = new Map<string, SpaceMeta_Serialize>();
  for (const space of spaces) {
    spaceById.set(space.id, space);
  }

  const workerByPaneId = new Map<number, OrchestrationWorkerNode_Serialize>();
  for (const worker of tree.workers) {
    const existing = workerByPaneId.get(worker.paneId);
    if (
      !existing ||
      (existing.status !== "active" && worker.status === "active")
    ) {
      workerByPaneId.set(worker.paneId, worker);
    }
  }

  function resolveWorktreeNorm(
    spaceId: string | null,
    explicitPath: string | null,
    cwd: string | null,
  ): string | null {
    if (spaceId) {
      const root = spaceById.get(spaceId)?.root;
      if (root) {
        const normRoot = normalizePath(root);
        if (knownWorktrees.has(normRoot)) return normRoot;
      }
    }
    if (explicitPath) {
      const normExplicit = normalizePath(explicitPath);
      if (knownWorktrees.has(normExplicit)) return normExplicit;
    }
    if (cwd) {
      const normCwd = normalizePath(cwd);
      for (const candidate of sortedWorktrees) {
        if (matchesPrefix(normCwd, candidate)) return candidate;
      }
    }
    return null;
  }

  const candidates: InternalNode[] = [];
  const coveredPaneIds = new Set<number>();

  if (agents) {
    const entries = Object.entries(agents).sort(([a], [b]) =>
      a.localeCompare(b),
    );
    for (const [entityKey, entity] of entries) {
      const session = entity?.session;
      if (!session) continue;

      const paneId = entity.leafId ?? session.paneId ?? null;
      if (paneId !== null) coveredPaneIds.add(paneId);

      const paneLoc = paneId !== null ? paneById.get(paneId) : undefined;
      const worker = paneId !== null ? workerByPaneId.get(paneId) : undefined;
      const tabId = entity.tabId ?? paneLoc?.tabId ?? worker?.tabId ?? null;
      const spaceId = paneLoc?.spaceId ?? worker?.spaceId ?? null;

      const agentName = formatAgentName(session.agent);
      const badge =
        worker && worker.status !== "active"
          ? mapDispatchStatusToBadge(worker.status)
          : mapAgentStateToBadge(session.state);
      const detail =
        session.currentTool?.name ??
        session.waitingReason ??
        (worker ? worker.status : null);

      candidates.push({
        key: paneId !== null ? `pane:${paneId}` : `entity:${entityKey}`,
        paneId,
        tabId,
        spaceId,
        label: worker?.taskTitle || agentName,
        agentName,
        badge,
        detail,
        isWorker: worker !== undefined,
        dispatchId: worker?.dispatchId ?? null,
        hooksMissing:
          session.provenance !== "hook" && session.state !== "exited",
        subagents: toSubagentRows(session.subagents),
        children: [],
        worktreeNorm: resolveWorktreeNorm(
          spaceId,
          worker?.worktreePath ?? null,
          session.cwd,
        ),
        parentPaneId: worker?.parentPaneId ?? null,
      });
    }
  }

  for (const worker of tree.workers) {
    if (coveredPaneIds.has(worker.paneId)) continue;
    coveredPaneIds.add(worker.paneId);

    const paneLoc = paneById.get(worker.paneId);
    const tabId = paneLoc?.tabId ?? worker.tabId;
    const spaceId = paneLoc?.spaceId ?? worker.spaceId;
    const agentName = formatAgentName(worker.agent);

    candidates.push({
      key: `worker:${worker.dispatchId}`,
      paneId: worker.paneId,
      tabId,
      spaceId,
      label: worker.taskTitle || agentName,
      agentName,
      badge: mapDispatchStatusToBadge(worker.status),
      detail: worker.status,
      isWorker: true,
      dispatchId: worker.dispatchId,
      hooksMissing: false,
      subagents: [],
      children: [],
      worktreeNorm: resolveWorktreeNorm(
        spaceId,
        worker.worktreePath,
        worker.worktreePath,
      ),
      parentPaneId: worker.parentPaneId,
    });
  }

  const nodeByPaneId = new Map<number, InternalNode>();
  for (const node of candidates) {
    if (node.paneId !== null && !nodeByPaneId.has(node.paneId)) {
      nodeByPaneId.set(node.paneId, node);
    }
  }

  function validParentFor(node: InternalNode): InternalNode | null {
    if (node.parentPaneId === null || node.parentPaneId === node.paneId) {
      return null;
    }
    const immediateParent = nodeByPaneId.get(node.parentPaneId);
    if (!immediateParent) return null;

    const visited = new Set<string>([node.key]);
    let cursor: InternalNode | undefined = immediateParent;
    let hops = 1;
    while (cursor) {
      if (visited.has(cursor.key)) return null;
      if (hops > MAX_NEST_DEPTH) return null;
      visited.add(cursor.key);
      if (
        cursor.parentPaneId === null ||
        cursor.parentPaneId === cursor.paneId
      ) {
        break;
      }
      cursor = nodeByPaneId.get(cursor.parentPaneId);
      if (!cursor) break;
      hops += 1;
    }
    return immediateParent;
  }

  const topLevelNodes: InternalNode[] = [];
  for (const node of candidates) {
    const parent = validParentFor(node);
    if (parent) {
      parent.children.push(node);
    } else {
      topLevelNodes.push(node);
    }
  }

  for (const node of candidates) {
    if (node.children.length > 1) {
      node.children.sort(compareNodes);
    }
  }

  const byWorktreePath = new Map<string, AgentSessionNode[]>();
  let anyHooksMissing = false;
  for (const node of topLevelNodes) {
    if (!node.worktreeNorm) continue;
    const list = byWorktreePath.get(node.worktreeNorm) ?? [];
    list.push(node);
    byWorktreePath.set(node.worktreeNorm, list);
    if (!anyHooksMissing && hasAnyHooksMissing([node])) {
      anyHooksMissing = true;
    }
  }

  for (const list of byWorktreePath.values()) {
    if (list.length > 1) {
      list.sort(compareNodes);
    }
  }

  return { byWorktreePath, anyHooksMissing };
}
