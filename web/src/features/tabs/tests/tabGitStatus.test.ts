import type { GitChangedFile_Serialize } from "@/core/commands";
import { buildTabGitStatus, gitCode } from "@/features/tabs/tabGitStatus";
import { describe, expect, it } from "vitest";

function changedFile(
  path: string,
  indexStatus: string,
  worktreeStatus: string,
  opts: { staged?: boolean; unstaged?: boolean; untracked?: boolean } = {},
): GitChangedFile_Serialize {
  return {
    path,
    originalPath: null,
    indexStatus,
    worktreeStatus,
    staged: opts.staged ?? indexStatus !== " ",
    unstaged: opts.unstaged ?? worktreeStatus !== " ",
    untracked: opts.untracked ?? false,
    statusLabel: "",
  };
}

describe("tabGitStatus", () => {
  it("maps git statuses consistently with explorer status_code", () => {
    expect(gitCode(changedFile("a.ts", "?", "?", { untracked: true }))).toBe(
      "U",
    );
    expect(gitCode(changedFile("a.ts", "U", "U"))).toBe("U");
    expect(
      gitCode(changedFile("a.ts", "A", " ", { staged: true, unstaged: false })),
    ).toBe("A");
    expect(
      gitCode(changedFile("a.ts", " ", "D", { staged: false, unstaged: true })),
    ).toBe("D");
    expect(
      gitCode(changedFile("a.ts", "R", " ", { staged: true, unstaged: false })),
    ).toBe("R");
    expect(
      gitCode(changedFile("a.ts", "C", " ", { staged: true, unstaged: false })),
    ).toBe("R");
    expect(
      gitCode(changedFile("a.ts", "A", "M", { staged: true, unstaged: true })),
    ).toBe("M");
    expect(
      gitCode(changedFile("a.ts", "A", "M", { staged: true, unstaged: false })),
    ).toBe("A");
  });

  it("builds normalized absolute path map from repoRoot and relative files", () => {
    const map = buildTabGitStatus("/repos/terux/", [
      changedFile("src\\main.rs", " ", "M"),
      changedFile("README.md", "A", " ", { staged: true, unstaged: false }),
      changedFile("notes.md", "?", "?", { untracked: true }),
    ]);

    expect(map.get("/repos/terux/src/main.rs")).toBe("M");
    expect(map.get("/repos/terux/README.md")).toBe("A");
    expect(map.get("/repos/terux/notes.md")).toBe("U");
  });
});
