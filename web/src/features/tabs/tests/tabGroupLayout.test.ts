import {
  computeGroupLayout,
  equalGroupLayout,
  groupRowCounts,
  MIN_COL_RATIO,
  MIN_ROW_RATIO,
  resizeRatioPair,
} from "@/features/tabs/tabGroupLayout";
import { expect, it } from "vitest";

it("computes the balanced grid row counts for 1 to 12 tabs", () => {
  expect(groupRowCounts(1)).toEqual([1]);
  expect(groupRowCounts(2)).toEqual([2]);
  expect(groupRowCounts(3)).toEqual([2, 1]);
  expect(groupRowCounts(4)).toEqual([2, 2]);
  expect(groupRowCounts(5)).toEqual([3, 2]);
  expect(groupRowCounts(6)).toEqual([3, 3]);
  expect(groupRowCounts(7)).toEqual([4, 3]);
  expect(groupRowCounts(8)).toEqual([4, 4]);
  expect(groupRowCounts(9)).toEqual([3, 3, 3]);
  expect(groupRowCounts(10)).toEqual([4, 3, 3]);
  expect(groupRowCounts(11)).toEqual([4, 4, 3]);
  expect(groupRowCounts(12)).toEqual([4, 4, 4]);
});

it("fills 100% width and height cleanly without overlaps across 2..12 tabs", () => {
  for (let count = 2; count <= 12; count++) {
    const ids = Array.from({ length: count }, (_, i) => i + 1);
    const { rowRatios, colRatios } = equalGroupLayout(count);
    const layout = computeGroupLayout(ids, rowRatios, colRatios);
    expect(layout.tiles.size).toBe(count);

    let area = 0;
    for (const tile of layout.tiles.values()) {
      expect(tile.leftPct).toBeGreaterThanOrEqual(0);
      expect(tile.topPct).toBeGreaterThanOrEqual(0);
      expect(tile.leftPct + tile.widthPct).toBeLessThanOrEqual(100.0001);
      expect(tile.topPct + tile.heightPct).toBeLessThanOrEqual(100.0001);
      area += (tile.widthPct * tile.heightPct) / 100;
    }
    expect(area).toBeCloseTo(100, 4);
  }
});

it("emits exact 50/50 split and divider for 2 tabs and clamps stretched pairs", () => {
  const layout2 = computeGroupLayout([10, 20]);
  expect(layout2.tiles.get(10)).toMatchObject({
    leftPct: 0,
    topPct: 0,
    widthPct: 50,
    heightPct: 100,
  });
  expect(layout2.tiles.get(20)).toMatchObject({
    leftPct: 50,
    topPct: 0,
    widthPct: 50,
    heightPct: 100,
  });
  expect(layout2.dividers).toEqual([
    {
      kind: "col",
      rowIndex: 0,
      colIndex: 0,
      leftPct: 50,
      topPct: 0,
      heightPct: 100,
    },
  ]);

  const stretched = resizeRatioPair([0.5, 0.5], 0, 0.3, MIN_COL_RATIO);
  expect(stretched[0]).toBeCloseTo(0.8);
  expect(stretched[1]).toBeCloseTo(0.2);

  const clamped = resizeRatioPair([0.5, 0.5], 0, 0.9, MIN_ROW_RATIO);
  expect(clamped[0]).toBeCloseTo(1 - MIN_ROW_RATIO);
  expect(clamped[1]).toBeCloseTo(MIN_ROW_RATIO);
});
