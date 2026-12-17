import { readFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { BuiltinGlyphRenderer } from "../../../ghostty/gpu/BuiltinGlyphs";
import { loadLazyBuiltin } from "../../../ghostty/gpu/builtin/lazyGlyphs";
import {
  WASM_GLYPHS_STORAGE_KEY,
  getBuiltinGlyphWasm,
  loadBuiltinGlyphWasm,
  resetBuiltinGlyphWasmForTest,
} from "../../../ghostty/gpu/builtin/wasmGlyphs";

const CELLS: ReadonlyArray<readonly [number, number, number]> = [
  [7, 15, 1],
  [8, 16, 1],
  [8, 16, 2],
  [9, 19, 1],
  [9, 19, 2],
  [10, 21, 2],
  [17, 37, 2],
  [17, 37, 3],
  [20, 42, 2],
  [20, 42, 3],
];

const EAGER_RANGES: ReadonlyArray<readonly [number, number]> = [
  [0x2500, 0x259f],
  [0x2800, 0x28ff],
  [0xe0b0, 0xe0bf],
  [0xe0d2, 0xe0d2],
  [0xe0d4, 0xe0d4],
];

function wasmBinaryPath(): string {
  if (import.meta.url.startsWith("file:")) {
    return resolve(
      dirname(fileURLToPath(import.meta.url)),
      "../../../ghostty/gpu/builtin/terax-glyphs.wasm",
    );
  }
  return resolve(
    process.cwd(),
    "src/features/terminal/ghostty/gpu/builtin/terax-glyphs.wasm",
  );
}

describe("terax-glyphs WASM equivalence", () => {
  beforeAll(async () => {
    resetBuiltinGlyphWasmForTest();
    localStorage.removeItem(WASM_GLYPHS_STORAGE_KEY);
    const bytes = await readFile(wasmBinaryPath());
    const loaded = await loadBuiltinGlyphWasm(bytes);
    expect(loaded).not.toBeNull();
  });

  afterAll(() => {
    localStorage.removeItem(WASM_GLYPHS_STORAGE_KEY);
    resetBuiltinGlyphWasmForTest();
  });

  it("matches JS pixels across all 434 eager codepoints and 10 cell sizes", () => {
    expect(getBuiltinGlyphWasm()).not.toBeNull();

    for (const [width, height, thickness] of CELLS) {
      localStorage.setItem(WASM_GLYPHS_STORAGE_KEY, "off");
      const jsRenderer = new BuiltinGlyphRenderer({ width, height, thickness });
      localStorage.removeItem(WASM_GLYPHS_STORAGE_KEY);
      const wasmRenderer = new BuiltinGlyphRenderer({
        width,
        height,
        thickness,
      });

      let tested = 0;
      for (const [start, end] of EAGER_RANGES) {
        for (let cp = start; cp <= end; cp += 1) {
          const jsOut = jsRenderer.render(cp)?.slice();
          const wasmOut = wasmRenderer.render(cp);
          expect(jsOut).toBeDefined();
          expect(wasmOut).not.toBeNull();
          tested += 1;
          if (!jsOut || !wasmOut) continue;

          let maxDiff = 0;
          for (let i = 0; i < jsOut.length; i += 1) {
            const diff = Math.abs(jsOut[i] - wasmOut[i]);
            if (diff > maxDiff) maxDiff = diff;
          }
          expect(
            maxDiff,
            `U+${cp.toString(16)} at ${width}x${height} +${thickness}`,
          ).toBe(0);
        }
      }
      expect(tested).toBe(434);
    }
  });

  it("preserves scratch buffer identity, fallback toggle, oversized fallback, and lazy glyphs", async () => {
    const renderer = new BuiltinGlyphRenderer({
      width: 10,
      height: 21,
      thickness: 2,
    });
    const first = renderer.render(0x256d);
    const second = renderer.render(0x2573);
    expect(first).not.toBeNull();
    expect(first).toBe(second);

    const oversized = new BuiltinGlyphRenderer({
      width: 300,
      height: 40,
      thickness: 2,
    });
    const largeMask = oversized.render(0x2500);
    expect(largeMask).toHaveLength(300 * 40);
    expect(largeMask?.some((v) => v === 255)).toBe(true);

    localStorage.setItem(WASM_GLYPHS_STORAGE_KEY, "off");
    const fallbackRenderer = new BuiltinGlyphRenderer({
      width: 10,
      height: 21,
      thickness: 2,
    });
    expect(fallbackRenderer.render(0x250c)?.some((v) => v === 255)).toBe(true);
    localStorage.removeItem(WASM_GLYPHS_STORAGE_KEY);

    await loadLazyBuiltin();
    expect(renderer.render(0x1fb00)?.some((v) => v > 0)).toBe(true);
    expect(renderer.render(0x25e2)?.some((v) => v > 0)).toBe(true);
  });
});
