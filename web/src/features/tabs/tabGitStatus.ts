import type { GitChangedFile_Serialize, GitCode } from "@/core/commands";

export function normalizeGitPath(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  return normalized.length > 1 ? normalized.replace(/\/+$/, "") : normalized;
}

export function gitCode(file: GitChangedFile_Serialize): GitCode {
  if (
    file.untracked ||
    file.indexStatus === "U" ||
    file.worktreeStatus === "U"
  ) {
    return "U";
  }
  const primary = file.unstaged ? file.worktreeStatus : file.indexStatus;
  const fallback = file.unstaged ? file.indexStatus : file.worktreeStatus;
  const status = (primary === " " ? fallback : primary).trim().toUpperCase();
  switch (status) {
    case "?":
    case "U":
      return "U";
    case "A":
      return "A";
    case "D":
      return "D";
    case "R":
    case "C":
      return "R";
    default:
      return "M";
  }
}

export function buildTabGitStatus(
  repoRoot: string,
  files: Iterable<GitChangedFile_Serialize>,
): Map<string, GitCode> {
  const base = normalizeGitPath(repoRoot);
  const statuses = new Map<string, GitCode>();
  if (!base) return statuses;
  for (const file of files) {
    const rel = normalizeGitPath(file.path).replace(/^\/+/, "");
    if (!rel) continue;
    const full = base === "/" ? `/${rel}` : `${base}/${rel}`;
    statuses.set(full, gitCode(file));
  }
  return statuses;
}
