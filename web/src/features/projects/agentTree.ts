import type {
  AgentEntity_Serialize,
  AgentState,
  SpaceMeta_Serialize,
  SubagentSummary_Serialize,
  WaitingReason,
} from "@/core/commands";
import type {
  OrchestrationAgentTree_Serialize,
  OrchestrationPaneNode_Serialize,
  OrchestrationWorkerNode_Serialize,
} from "@/core/projectsBindings";
import { normalizePath } from "./projectModel";

export type AgentTreeBadge =
  | "Running"
  | "Asking"
  | "Finished"
  | "Canceled"
  | "Rate limit"
  | "Exited"
  | "Failed";

type SubagentTreeRow = {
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
  agentId: string;
  agentName: string;
  badge: AgentTreeBadge;
  detail: string | null;
  updatedAtMs: number | null;
  ageLabel: string | null;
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
const MAX_PREVIEW_CHARS = 120;

const HOOK_CAPABLE_AGENTS = new Set(["claude", "codex", "gemini", "pi"]);

const GENERIC_PANE_TITLES = new Set([
  "terminal",
  "zsh",
  "bash",
  "fish",
  "sh",
  "dash",
  "pwsh",
  "powershell",
  "cmd",
  "~",
  "agent",
]);

const AGENT_DISPLAY_NAMES: Readonly<Record<string, string>> = {
  claude: "Claude",
  agy: "Antigravity",
  codex: "Codex",
  gemini: "Gemini",
  cursor: "Cursor",
  opencode: "OpenCode",
  qwen: "Qwen",
  copilot: "Copilot",
  pi: "Pi",
  grok: "Grok",
  aider: "Aider",
  goose: "Goose",
  amp: "Amp",
  droid: "Droid",
  kiro: "Kiro",
  crush: "Crush",
  cline: "Cline",
  auggie: "Auggie",
  kimi: "Kimi",
  openhands: "OpenHands",
  plandex: "Plandex",
  kilocode: "Kilo Code",
  command: "Command",
};

export function canonicalAgentId(raw: string): string {
  const normalized = raw.trim().toLowerCase();
  if (!normalized) return "agent";
  if (normalized === "claude" || normalized.startsWith("claude-")) {
    return "claude";
  }
  if (
    normalized === "agy" ||
    normalized.startsWith("agy-") ||
    normalized === "antigravity" ||
    normalized.startsWith("antigravity-")
  ) {
    return "agy";
  }
  if (
    normalized === "codex" ||
    normalized.startsWith("codex-") ||
    normalized.includes("openai")
  ) {
    return "codex";
  }
  if (normalized === "gemini" || normalized.startsWith("gemini-")) {
    return "gemini";
  }
  if (
    normalized === "cursor" ||
    normalized === "cursor-agent" ||
    normalized.startsWith("cursor-agent-") ||
    normalized === "agent"
  ) {
    return "cursor";
  }
  if (normalized === "opencode" || normalized.startsWith("opencode-")) {
    return "opencode";
  }
  if (normalized === "qwen" || normalized.startsWith("qwen-")) {
    return "qwen";
  }
  if (
    normalized === "copilot" ||
    normalized.startsWith("copilot-") ||
    normalized.includes("github-copilot")
  ) {
    return "copilot";
  }
  if (normalized === "pi" || normalized.startsWith("pi-")) {
    return "pi";
  }
  if (normalized === "grok" || normalized.startsWith("grok-")) {
    return "grok";
  }
  if (normalized === "aider" || normalized.startsWith("aider-")) {
    return "aider";
  }
  if (normalized === "goose" || normalized === "goose-cli") {
    return "goose";
  }
  if (normalized === "amp" || normalized.startsWith("amp-")) {
    return "amp";
  }
  if (normalized === "droid" || normalized.startsWith("droid-")) {
    return "droid";
  }
  if (normalized === "kiro" || normalized === "kiro-cli") {
    return "kiro";
  }
  if (normalized === "crush") {
    return "crush";
  }
  if (normalized === "cline" || normalized.startsWith("cline-")) {
    return "cline";
  }
  if (normalized === "auggie" || normalized.startsWith("auggie-")) {
    return "auggie";
  }
  if (normalized === "kimi" || normalized === "kimi-cli") {
    return "kimi";
  }
  if (normalized === "openhands") {
    return "openhands";
  }
  if (normalized === "plandex") {
    return "plandex";
  }
  if (normalized === "kilocode" || normalized === "kilo") {
    return "kilocode";
  }
  if (normalized === "custom" || normalized === "command") {
    return "command";
  }
  return normalized;
}

export function mapAgentStateToBadge(
  state: AgentState,
  waitingReason?: WaitingReason | null,
): AgentTreeBadge {
  switch (state) {
    case "starting":
    case "working":
      return "Running";
    case "needs-input":
    case "needs-approval":
      return "Asking";
    case "done":
      return "Finished";
    case "idle":
      return waitingReason === "canceled" ? "Canceled" : "Finished";
    case "exited":
      return "Exited";
    case "error":
      return waitingReason === "rate-limit" ? "Rate limit" : "Failed";
  }
}

export function mapDispatchStatusToBadge(status: string): AgentTreeBadge {
  switch (status) {
    case "active":
      return "Running";
    case "succeeded":
      return "Finished";
    case "canceled":
    case "cancelled":
      return "Canceled";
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
  if (!trimmed) return "Agent";
  const id = canonicalAgentId(trimmed);
  const mapped = AGENT_DISPLAY_NAMES[id];
  if (mapped) return mapped;
  return trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
}

export function formatRelativeAge(
  timestampMs: number | null | undefined,
  nowMs = Date.now(),
): string | null {
  if (
    typeof timestampMs !== "number" ||
    !Number.isFinite(timestampMs) ||
    timestampMs <= 0
  ) {
    return null;
  }
  // Ignore synthetic small test fixtures when comparing against real wall clock.
  if (timestampMs < 1_000_000_000 && nowMs >= 100_000_000_000) {
    return null;
  }
  const normalizedMs =
    timestampMs < 100_000_000_000 && nowMs >= 100_000_000_000
      ? timestampMs * 1000
      : timestampMs;

  const deltaMs = Math.max(0, nowMs - normalizedMs);
  if (deltaMs < 60_000) return "now";
  if (deltaMs < 3_600_000) return `${Math.floor(deltaMs / 60_000)}m`;
  if (deltaMs < 86_400_000) return `${Math.floor(deltaMs / 3_600_000)}h`;
  if (deltaMs < 14 * 86_400_000) return `${Math.floor(deltaMs / 86_400_000)}d`;
  return `${Math.floor(deltaMs / (7 * 86_400_000))}w`;
}

export function cleanSessionPreview(
  raw: string | null | undefined,
): string | null {
  if (!raw) return null;
  let text = raw.trim();
  if (!text) return null;

  if (text.startsWith("[TERUX ORCHESTRATION WORKER PREAMBLE]")) {
    const titleMatch = text.match(/^Task Title:\s*(.+)$/m);
    if (!titleMatch?.[1]) return null;
    text = titleMatch[1].trim();
  }

  text = text
    .replace(/^[✳⠐⠂⠈⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏●•▸›\s]+/, "")
    .replace(/\s+/g, " ")
    .trim();

  if (!text) return null;
  return text.length > MAX_PREVIEW_CHARS
    ? `${text.slice(0, MAX_PREVIEW_CHARS - 1).trimEnd()}...`
    : text;
}

export function cleanPaneTitlePreview(
  rawTitle: string | null | undefined,
  agentName: string,
  worktreeNorm: string | null,
): string | null {
  const cleaned = cleanSessionPreview(rawTitle);
  if (!cleaned) return null;
  const lower = cleaned.toLowerCase();
  if (GENERIC_PANE_TITLES.has(lower)) return null;
  if (lower === agentName.toLowerCase()) return null;
  if (worktreeNorm) {
    const base = worktreeNorm.split("/").filter(Boolean).at(-1);
    if (base && lower === base.toLowerCase()) return null;
  }
  return cleaned;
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
  nowMs = Date.now(),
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

  const paneById = new Map<number, OrchestrationPaneNode_Serialize>();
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
      const worktreeNorm = resolveWorktreeNorm(
        spaceId,
        worker?.worktreePath ?? null,
        session.cwd,
      );

      const agentId = canonicalAgentId(session.agent);
      const agentName = formatAgentName(session.agent);
      const badge =
        worker && worker.status !== "active"
          ? mapDispatchStatusToBadge(worker.status)
          : mapAgentStateToBadge(session.state, session.waitingReason);
      const detail =
        session.currentTool?.name ??
        session.waitingReason ??
        (worker ? worker.status : null);
      const maxTs = Math.max(
        session.updatedAt || session.startedAt || 0,
        worker?.updatedAtMs ?? 0,
      );
      const updatedAtMs = maxTs > 0 ? maxTs : null;
      const label =
        worker?.taskTitle ||
        cleanSessionPreview(session.lastPrompt) ||
        cleanPaneTitlePreview(paneLoc?.title, agentName, worktreeNorm) ||
        cleanSessionPreview(session.lastMessage) ||
        agentName;

      const attachParent =
        worker && worker.status === "active" && session.state !== "exited"
          ? worker.parentPaneId
          : null;

      candidates.push({
        key: paneId !== null ? `pane:${paneId}` : `entity:${entityKey}`,
        paneId,
        tabId,
        spaceId,
        label,
        agentId,
        agentName,
        badge,
        detail,
        updatedAtMs,
        ageLabel: formatRelativeAge(updatedAtMs, nowMs),
        isWorker: worker !== undefined,
        dispatchId: worker?.dispatchId ?? null,
        hooksMissing:
          HOOK_CAPABLE_AGENTS.has(agentId) &&
          session.provenance !== "hook" &&
          session.state !== "exited",
        subagents: toSubagentRows(session.subagents),
        children: [],
        worktreeNorm,
        parentPaneId: attachParent,
      });
    }
  }

  for (const worker of tree.workers) {
    if (coveredPaneIds.has(worker.paneId)) continue;
    if (tree.panes.length > 0 && !paneById.has(worker.paneId)) continue;
    if (worker.status === "stopped") continue;
    coveredPaneIds.add(worker.paneId);

    const paneLoc = paneById.get(worker.paneId);
    const tabId = paneLoc?.tabId ?? worker.tabId;
    const spaceId = paneLoc?.spaceId ?? worker.spaceId;
    const worktreeNorm = resolveWorktreeNorm(
      spaceId,
      worker.worktreePath,
      worker.worktreePath,
    );
    const agentId = canonicalAgentId(worker.agent);
    const agentName = formatAgentName(worker.agent);
    const updatedAtMs = worker.updatedAtMs > 0 ? worker.updatedAtMs : null;

    candidates.push({
      key: `worker:${worker.dispatchId}`,
      paneId: worker.paneId,
      tabId,
      spaceId,
      label:
        worker.taskTitle ||
        cleanPaneTitlePreview(paneLoc?.title, agentName, worktreeNorm) ||
        agentName,
      agentId,
      agentName,
      badge: mapDispatchStatusToBadge(worker.status),
      detail: worker.status,
      updatedAtMs,
      ageLabel: formatRelativeAge(updatedAtMs, nowMs),
      isWorker: true,
      dispatchId: worker.dispatchId,
      hooksMissing: false,
      subagents: [],
      children: [],
      worktreeNorm,
      parentPaneId: worker.status === "active" ? worker.parentPaneId : null,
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
