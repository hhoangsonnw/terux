import type {
  RemoveBlocker,
  WorktreeRemoveReport_Serialize,
} from "@/core/commands";

export function describeBlocker(blocker: RemoveBlocker): string {
  switch (blocker) {
    case "dirty":
      return "modified files";
    case "unmerged":
      return "unmerged commits";
    case "locked":
      return "worktree locked";
    case "ignored":
      return "ignored files";
    case "inconclusive":
      return "incomplete safety check";
  }
}

export function summarizeRemovalBlocker(
  report: WorktreeRemoveReport_Serialize,
): string {
  const parts: string[] = [];
  if (report.dirtyTotal > 0) parts.push(`${report.dirtyTotal} modified files`);
  if (report.untrackedCount > 0)
    parts.push(`${report.untrackedCount} untracked files`);
  if (report.unmergedCommits > 0)
    parts.push(`${report.unmergedCommits} unmerged commits`);
  for (const blocker of report.blockers) {
    const label = describeBlocker(blocker);
    if (label && !parts.includes(label)) parts.push(label);
  }
  return parts.length
    ? `Blocked (${parts.join(", ")}). Force to discard.`
    : "Worktree has uncommitted or unmerged changes. Force to discard.";
}
