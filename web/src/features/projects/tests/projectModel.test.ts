import type {
  SpaceMeta_Serialize,
  TaskRecord_Serialize,
  WorktreeEntry_Serialize,
} from "@/core/commands";
import {
  findWorktreeSpace,
  normalizePath,
  repoNameFromUrl,
  worktreeRows,
} from "@/features/projects/projectModel";
import { describe, expect, it } from "vitest";

function space(id: string, root: string | null): SpaceMeta_Serialize {
  return {
    id,
    name: id,
    root,
    env: { kind: "local" },
    createdAt: null,
    updatedAt: null,
  };
}

function worktree(
  path: string,
  branch: string | null,
  isMain = false,
  exists = true,
): WorktreeEntry_Serialize {
  return {
    path,
    branch,
    head: "abc",
    detached: !branch,
    bare: false,
    locked: false,
    lockReason: null,
    prunable: false,
    prunableReason: null,
    isMain,
    exists,
  };
}

function task(
  id: string,
  path: string,
  status: TaskRecord_Serialize["status"],
): TaskRecord_Serialize {
  return {
    id,
    name: id,
    root: "/repo",
    path,
    branch: `task/${id}`,
    status,
    port: 4000,
    portCount: 1,
    snapshot: null,
    archiveScript: "",
    include: [],
    shared: [],
    sharedLinks: {},
  };
}

describe("projectModel", () => {
  it("normalizes slashes and trailing slashes", () => {
    expect(normalizePath("C:\\work\\repo\\")).toBe("C:/work/repo");
    expect(normalizePath("/Users/dev/app/")).toBe("/Users/dev/app");
    expect(normalizePath("/")).toBe("/");
  });

  it("matches spaces to worktree paths by normalized root", () => {
    const spaces = [space("sp-1", "/repo/"), space("sp-2", "/wt/alpha")];
    expect(findWorktreeSpace(spaces, "/repo")?.id).toBe("sp-1");
    expect(findWorktreeSpace(spaces, "/wt/alpha/")?.id).toBe("sp-2");
    expect(findWorktreeSpace(spaces, "/wt/missing")).toBeUndefined();
  });

  it("places main checkout first, sorts linked rows, attaches tasks, and splits archived tasks", () => {
    const gitList = [
      worktree("/wt/zeta", "feat/zeta"),
      worktree("/wt/missing", "feat/gone", false, false),
      worktree("/repo", "main", true),
      worktree("/wt/alpha", null),
    ];
    const tasks = [
      task("t-zeta", "/wt/zeta", "active"),
      task("t-old", "/wt/old", "archived"),
    ];

    const result = worktreeRows(gitList, tasks);
    expect(result.rows.map((r) => [r.path, r.label, r.isMain])).toEqual([
      ["/repo", "main", true],
      ["/wt/alpha", "alpha", false],
      ["/wt/zeta", "feat/zeta", false],
    ]);
    expect(result.rows[2].task?.id).toBe("t-zeta");
    expect(result.archived.map((t) => t.id)).toEqual(["t-old"]);
  });

  it("does not attach an archived task record to a recreated worktree at the same path", () => {
    const gitList = [
      worktree("/repo", "main", true),
      worktree("/wt/reused", "feat/reused"),
    ];
    const tasks = [task("t-archived", "/wt/reused", "archived")];

    const result = worktreeRows(gitList, tasks);
    expect(result.rows[1].path).toBe("/wt/reused");
    expect(result.rows[1].task).toBeUndefined();
    expect(result.archived.map((t) => t.id)).toEqual(["t-archived"]);
  });

  it("extracts safe repository folder names from URLs", () => {
    expect(repoNameFromUrl("https://github.com/octocat/Hello-World.git")).toBe(
      "Hello-World",
    );
    expect(repoNameFromUrl("git@github.com:org/my repo.git/")).toBe("my-repo");
    expect(repoNameFromUrl("ssh://git@host/team/app")).toBe("app");
    expect(repoNameFromUrl("   ")).toBe("repository");
  });
});
