import type { SpaceMeta_Serialize } from "@/core/commands";

export type ProjectRef = {
  id: string;
  name: string;
};

export type SpaceGroup = {
  key: string;
  label: string | null;
  spaces: SpaceMeta_Serialize[];
};

export function groupSpaces(
  spaces: readonly SpaceMeta_Serialize[],
  projects: readonly ProjectRef[],
): SpaceGroup[] {
  const namesById = new Map(
    projects.map((project) => [project.id, project.name]),
  );
  const loose: SpaceMeta_Serialize[] = [];
  const projectGroups: SpaceGroup[] = [];
  const indexByProjectId = new Map<string, number>();

  for (const space of spaces) {
    const projectId = space.projectId;
    const projectName = projectId ? namesById.get(projectId) : undefined;
    if (!projectId || !projectName) {
      loose.push(space);
      continue;
    }
    const existingIndex = indexByProjectId.get(projectId);
    if (existingIndex === undefined) {
      indexByProjectId.set(projectId, projectGroups.length);
      projectGroups.push({
        key: projectId,
        label: projectName,
        spaces: [space],
      });
    } else {
      projectGroups[existingIndex].spaces.push(space);
    }
  }

  const result: SpaceGroup[] = [];
  if (loose.length > 0) {
    result.push({ key: "__loose__", label: null, spaces: loose });
  }
  result.push(...projectGroups);
  return result;
}
