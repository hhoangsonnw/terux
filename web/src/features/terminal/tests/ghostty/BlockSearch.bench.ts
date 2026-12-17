import { matchCellText } from "@/features/terminal/ghostty/GhosttyBlocks";
import { bench, describe } from "vitest";

type Corpus = {
  readonly name: string;
  readonly lines: number;
  readonly cols: number;
  readonly query: string;
  readonly dense: boolean;
};

const CORPORA: readonly Corpus[] = [
  {
    name: "500x160 sparse (3 hits)",
    lines: 500,
    cols: 160,
    query: "ERROR[e0308]",
    dense: false,
  },
  {
    name: "2000x160 sparse (3 hits)",
    lines: 2_000,
    cols: 160,
    query: "ERROR[e0308]",
    dense: false,
  },
  {
    name: "2000x160 dense (500-hit cap)",
    lines: 2_000,
    cols: 160,
    query: "warning:",
    dense: true,
  },
  {
    name: "10000x160 sparse (3 hits)",
    lines: 10_000,
    cols: 160,
    query: "ERROR[e0308]",
    dense: false,
  },
];

function buildCorpus(corpus: Corpus): string[][] {
  const grid: string[][] = [];
  for (let line = 0; line < corpus.lines; line++) {
    let text: string;
    if (corpus.dense && line % 3 === 0) {
      text = `src/module_${line}.rs:12:4: warning: unused variable \`err_${line}\``;
    } else if (
      !corpus.dense &&
      (line === Math.floor(corpus.lines / 4) ||
        line === Math.floor(corpus.lines / 2) ||
        line + 1 === corpus.lines)
    ) {
      text = `error[E0308]: mismatched types in src/core/engine.rs:${line}:9`;
    } else {
      text = `   Compiling terax-core v0.9.0 (/workspace/src-tauri/crates/terax-${line % 17})`;
    }
    const row: string[] = [];
    for (const ch of text) {
      if (row.length >= corpus.cols) break;
      row.push(ch);
    }
    while (row.length < corpus.cols) row.push(" ");
    grid.push(row);
  }
  return grid;
}

function buildBatches(grid: string[][], cols: number): string[] {
  const batchSize = Math.max(1, Math.min(128, Math.floor(8192 / cols)));
  const batches: string[] = [];
  for (let start = 0; start < grid.length; start += batchSize) {
    batches.push(JSON.stringify(grid.slice(start, start + batchSize)));
  }
  return batches;
}

function buildNativeResultJson(grid: string[][], query: string): string {
  const matches: { line: number; col: number; len: number }[] = [];
  for (let line = 0; line < grid.length && matches.length < 500; line++) {
    for (const hit of matchCellText(grid[line], query)) {
      matches.push({ line, ...hit });
      if (matches.length === 500) break;
    }
  }
  return JSON.stringify(matches);
}

for (const corpus of CORPORA) {
  const grid = buildCorpus(corpus);
  const batches = buildBatches(grid, corpus.cols);
  const nativeJson = buildNativeResultJson(grid, corpus.query);

  let sink = 0;

  describe(corpus.name, () => {
    bench("legacy JS: batch JSON.parse + matchCellText", () => {
      const matches: { line: number; col: number; len: number }[] = [];
      let line = 0;
      for (const payload of batches) {
        const rows = JSON.parse(payload) as string[][];
        for (const row of rows) {
          for (const hit of matchCellText(row, corpus.query)) {
            matches.push({ line, ...hit });
            if (matches.length === 500) {
              sink += matches.length;
              return;
            }
          }
          line++;
        }
      }
      sink += matches.length;
    });

    bench("legacy JS: matchCellText scan only", () => {
      const matches: { line: number; col: number; len: number }[] = [];
      for (let line = 0; line < grid.length && matches.length < 500; line++) {
        for (const hit of matchCellText(grid[line], corpus.query)) {
          matches.push({ line, ...hit });
          if (matches.length === 500) break;
        }
      }
      sink += matches.length;
    });

    bench("native JS decode: parse Rust BlockMatch[] JSON", () => {
      const parsed = JSON.parse(nativeJson) as {
        line: number;
        col: number;
        len: number;
      }[];
      sink += parsed.length;
    });
  });
  void sink;
}
