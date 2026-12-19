import type {
  SpaceMeta_Serialize,
  TaskRecord_Serialize,
  WorktreeEntry_Serialize,
} from "@/core/commands";

export type WorktreeRow = {
  path: string;
  label: string;
  branch: string | null;
  isMain: boolean;
  task?: TaskRecord_Serialize;
};

export function normalizePath(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  return normalized.length > 1 ? normalized.replace(/\/+$/, "") : normalized;
}

function basename(path: string): string {
  const normalized = normalizePath(path);
  return normalized.split("/").filter(Boolean).at(-1) ?? normalized;
}

export function findWorktreeSpace(
  spaces: readonly SpaceMeta_Serialize[],
  path: string,
): SpaceMeta_Serialize | undefined {
  const target = normalizePath(path);
  return spaces.find(
    (space) => space.root !== null && normalizePath(space.root) === target,
  );
}

export function worktreeRows(
  gitList: readonly WorktreeEntry_Serialize[],
  tasks: readonly TaskRecord_Serialize[],
): { rows: WorktreeRow[]; archived: TaskRecord_Serialize[] } {
  const taskByPath = new Map<string, TaskRecord_Serialize>();
  for (const task of tasks) {
    if (task.status === "archived") continue;
    taskByPath.set(normalizePath(task.path), task);
  }

  const mainRows: WorktreeRow[] = [];
  const linkedRows: WorktreeRow[] = [];

  for (const entry of gitList) {
    if (!entry.exists) continue;
    const branch = entry.branch?.trim() || null;
    const row: WorktreeRow = {
      path: entry.path,
      label: branch ?? basename(entry.path),
      branch,
      isMain: entry.isMain,
      task: taskByPath.get(normalizePath(entry.path)),
    };
    if (entry.isMain) mainRows.push(row);
    else linkedRows.push(row);
  }

  linkedRows.sort(
    (a, b) => a.label.localeCompare(b.label) || a.path.localeCompare(b.path),
  );

  const archived = tasks.filter((task) => task.status === "archived");
  return { rows: [...mainRows, ...linkedRows], archived };
}

export function repoNameFromUrl(url: string): string {
  const trimmed = url.trim().replace(/\/+$/, "");
  if (!trimmed) return "repository";
  const index = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf(":"));
  const segment = index >= 0 ? trimmed.slice(index + 1) : trimmed;
  const withoutGit = segment.replace(/\.git$/i, "");
  const cleaned = withoutGit
    .replace(/[^A-Za-z0-9._-]/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || "repository";
}
