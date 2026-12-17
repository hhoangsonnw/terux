import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { bench, describe } from "vitest";
import { BuiltinGlyphRenderer } from "../../../ghostty/gpu/BuiltinGlyphs";
import {
  WASM_GLYPHS_STORAGE_KEY,
  loadBuiltinGlyphWasm,
} from "../../../ghostty/gpu/builtin/wasmGlyphs";

const EAGER_ALL: number[] = [];
for (let cp = 0x2500; cp <= 0x259f; cp += 1) EAGER_ALL.push(cp);
for (let cp = 0x2800; cp <= 0x28ff; cp += 1) EAGER_ALL.push(cp);
for (let cp = 0xe0b0; cp <= 0xe0bf; cp += 1) EAGER_ALL.push(cp);
EAGER_ALL.push(0xe0d2, 0xe0d4);

const POLYGONS_ONLY: number[] = [];
for (let cp = 0x256d; cp <= 0x2573; cp += 1) POLYGONS_ONLY.push(cp);
for (let cp = 0xe0b0; cp <= 0xe0bf; cp += 1) POLYGONS_ONLY.push(cp);
POLYGONS_ONLY.push(0xe0d2, 0xe0d4);

const TUI_HOT_32 = [
  0x2500, 0x2502, 0x250c, 0x2510, 0x2514, 0x2518, 0x251c, 0x2524, 0x252c,
  0x2534, 0x253c, 0x2550, 0x2551, 0x256d, 0x256e, 0x256f, 0x2570, 0x2580,
  0x2584, 0x2588, 0x258c, 0x2590, 0x2591, 0x2592, 0x2593, 0x2800, 0x2801,
  0x2803, 0x28ff, 0xe0b0, 0xe0b2, 0xe0b4,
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

const bytes = readFileSync(wasmBinaryPath());
await loadBuiltinGlyphWasm(bytes);

localStorage.setItem(WASM_GLYPHS_STORAGE_KEY, "off");
const jsAll = new BuiltinGlyphRenderer({ width: 17, height: 37, thickness: 2 });
const jsPoly = new BuiltinGlyphRenderer({
  width: 20,
  height: 42,
  thickness: 3,
});
const jsHot = new BuiltinGlyphRenderer({ width: 10, height: 21, thickness: 2 });

localStorage.removeItem(WASM_GLYPHS_STORAGE_KEY);
const wasmAll = new BuiltinGlyphRenderer({
  width: 17,
  height: 37,
  thickness: 2,
});
const wasmPoly = new BuiltinGlyphRenderer({
  width: 20,
  height: 42,
  thickness: 3,
});
const wasmHot = new BuiltinGlyphRenderer({
  width: 10,
  height: 21,
  thickness: 2,
});

let sink = 0;

describe("Builtin glyph rasterization: JS vs Rust WASM", () => {
  bench("434 eager glyphs (17x37): JS", () => {
    for (const cp of EAGER_ALL) {
      sink += jsAll.render(cp)?.[0] ?? 0;
    }
  });

  bench("434 eager glyphs (17x37): Rust WASM", () => {
    for (const cp of EAGER_ALL) {
      sink += wasmAll.render(cp)?.[0] ?? 0;
    }
  });

  bench("25 polygon/arc glyphs (20x42): JS", () => {
    for (const cp of POLYGONS_ONLY) {
      sink += jsPoly.render(cp)?.[0] ?? 0;
    }
  });

  bench("25 polygon/arc glyphs (20x42): Rust WASM", () => {
    for (const cp of POLYGONS_ONLY) {
      sink += wasmPoly.render(cp)?.[0] ?? 0;
    }
  });

  bench("32 TUI hot glyphs (10x21): JS", () => {
    for (const cp of TUI_HOT_32) {
      sink += jsHot.render(cp)?.[0] ?? 0;
    }
  });

  bench("32 TUI hot glyphs (10x21): Rust WASM", () => {
    for (const cp of TUI_HOT_32) {
      sink += wasmHot.render(cp)?.[0] ?? 0;
    }
  });
});

void sink;
