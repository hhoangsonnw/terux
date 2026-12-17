import type { SpaceMeta_Serialize } from "@/core/commands";
import { groupSpaces } from "@/features/spaces/spaceGroups";
import { describe, expect, it } from "vitest";

function makeSpace(
  id: string,
  name: string,
  projectId?: string,
): SpaceMeta_Serialize {
  return {
    id,
    name,
    root: "/work",
    env: { kind: "local" },
    ...(projectId ? { projectId } : {}),
    createdAt: null,
    updatedAt: null,
  };
}

describe("groupSpaces", () => {
  it("puts loose and unknown-project spaces first, then project groups by first appearance", () => {
    const spaces = [
      makeSpace("sp-1", "a-wt1", "p-a"),
      makeSpace("sp-2", "Loose 1"),
      makeSpace("sp-3", "b-wt1", "p-b"),
      makeSpace("sp-4", "Unknown proj", "p-missing"),
      makeSpace("sp-5", "a-wt2", "p-a"),
      makeSpace("sp-6", "Loose 2"),
    ];
    const projects = [
      { id: "p-b", name: "Beta" },
      { id: "p-a", name: "Alpha" },
    ];

    const groups = groupSpaces(spaces, projects);
    expect(
      groups.map((g) => ({
        key: g.key,
        label: g.label,
        ids: g.spaces.map((s) => s.id),
      })),
    ).toEqual([
      { key: "__loose__", label: null, ids: ["sp-2", "sp-4", "sp-6"] },
      { key: "p-a", label: "Alpha", ids: ["sp-1", "sp-5"] },
      { key: "p-b", label: "Beta", ids: ["sp-3"] },
    ]);
  });

  it("omits loose group when every space belongs to a known project", () => {
    const spaces = [makeSpace("sp-1", "main", "p-a")];
    const groups = groupSpaces(spaces, [{ id: "p-a", name: "Alpha" }]);
    expect(groups).toHaveLength(1);
    expect(groups[0].label).toBe("Alpha");
  });

  it("returns empty array for empty input", () => {
    expect(groupSpaces([], [{ id: "p-a", name: "Alpha" }])).toEqual([]);
  });
});
