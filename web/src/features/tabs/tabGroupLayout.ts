export const MIN_ROW_RATIO = 0.1;
export const MIN_COL_RATIO = 0.08;

export function groupRowCounts(count: number): number[] {
  switch (count) {
    case 0:
      return [];
    case 1:
      return [1];
    case 2:
      return [2];
    case 3:
      return [2, 1];
    case 4:
      return [2, 2];
    case 5:
      return [3, 2];
    case 6:
      return [3, 3];
    case 7:
      return [4, 3];
    case 8:
      return [4, 4];
    case 9:
      return [3, 3, 3];
    case 10:
      return [4, 3, 3];
    case 11:
      return [4, 4, 3];
    case 12:
      return [4, 4, 4];
    default: {
      if (count < 0) return [];
      const rows = Math.ceil(count / 4);
      const base = Math.floor(count / rows);
      const rem = count % rows;
      return Array.from(
        { length: rows },
        (_, index) => base + (index < rem ? 1 : 0),
      );
    }
  }
}

function equalRatios(count: number): number[] {
  return count <= 0 ? [] : Array.from({ length: count }, () => 1 / count);
}

function normalizeRatios(
  ratios: readonly (number | null)[] | undefined,
  count: number,
  minRatio: number,
): number[] {
  if (count <= 0) return [];
  if (
    !ratios ||
    ratios.length !== count ||
    ratios.some(
      (value): value is null =>
        value == null || !Number.isFinite(value) || value <= 0,
    )
  ) {
    return equalRatios(count);
  }
  const numeric = ratios as readonly number[];
  const sum = numeric.reduce((acc, value) => acc + value, 0);
  if (!Number.isFinite(sum) || sum <= 0) return equalRatios(count);
  const effectiveMin = Math.min(minRatio, 1 / count);
  const clamped = numeric.map((value) => Math.max(effectiveMin, value / sum));
  const adjustedSum = clamped.reduce((acc, value) => acc + value, 0);
  return adjustedSum > 0
    ? clamped.map((value) => value / adjustedSum)
    : equalRatios(count);
}

export function equalGroupLayout(count: number): {
  rowRatios: number[];
  colRatios: number[][];
} {
  const counts = groupRowCounts(count);
  return {
    rowRatios: equalRatios(counts.length),
    colRatios: counts.map(equalRatios),
  };
}

type TileRect = {
  tabId: number;
  row: number;
  col: number;
  topPct: number;
  leftPct: number;
  widthPct: number;
  heightPct: number;
};

export type GroupDivider =
  | {
      kind: "row";
      rowIndex: number;
      topPct: number;
    }
  | {
      kind: "col";
      rowIndex: number;
      colIndex: number;
      leftPct: number;
      topPct: number;
      heightPct: number;
    };

type ComputedGroupLayout = {
  tiles: Map<number, TileRect>;
  dividers: GroupDivider[];
  rowRatios: number[];
  colRatios: number[][];
};

export function computeGroupLayout(
  tabIds: readonly number[],
  rawRowRatios?: readonly (number | null)[],
  rawColRatios?: readonly (readonly (number | null)[])[],
): ComputedGroupLayout {
  const counts = groupRowCounts(tabIds.length);
  const rowRatios = normalizeRatios(rawRowRatios, counts.length, MIN_ROW_RATIO);
  const colRatios = counts.map((count, rowIndex) =>
    normalizeRatios(rawColRatios?.[rowIndex], count, MIN_COL_RATIO),
  );
  const tiles = new Map<number, TileRect>();
  const dividers: GroupDivider[] = [];

  let tabCursor = 0;
  let topPct = 0;
  for (let row = 0; row < counts.length; row++) {
    const heightPct = rowRatios[row] * 100;
    const cols = colRatios[row];
    let leftPct = 0;
    for (let col = 0; col < cols.length; col++) {
      const widthPct = cols[col] * 100;
      const tabId = tabIds[tabCursor++];
      if (tabId !== undefined) {
        tiles.set(tabId, {
          tabId,
          row,
          col,
          topPct,
          leftPct,
          widthPct,
          heightPct,
        });
      }
      leftPct += widthPct;
      if (col < cols.length - 1) {
        dividers.push({
          kind: "col",
          rowIndex: row,
          colIndex: col,
          leftPct,
          topPct,
          heightPct,
        });
      }
    }
    topPct += heightPct;
    if (row < counts.length - 1) {
      dividers.push({
        kind: "row",
        rowIndex: row,
        topPct,
      });
    }
  }

  return { tiles, dividers, rowRatios, colRatios };
}

export function resizeRatioPair(
  ratios: readonly number[],
  dividerIndex: number,
  deltaFraction: number,
  minFraction: number,
): number[] {
  if (
    dividerIndex < 0 ||
    dividerIndex >= ratios.length - 1 ||
    !Number.isFinite(deltaFraction)
  ) {
    return [...ratios];
  }
  const left = ratios[dividerIndex];
  const right = ratios[dividerIndex + 1];
  const combined = left + right;
  const effectiveMin = Math.min(minFraction, combined / 2);
  const nextLeft = Math.min(
    combined - effectiveMin,
    Math.max(effectiveMin, left + deltaFraction),
  );
  const nextRight = combined - nextLeft;
  const result = [...ratios];
  result[dividerIndex] = nextLeft;
  result[dividerIndex + 1] = nextRight;
  return result;
}
