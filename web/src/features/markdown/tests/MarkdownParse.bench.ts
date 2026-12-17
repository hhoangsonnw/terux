import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { bench, describe } from "vitest";
import { parseMarkdown } from "../markdownContent";

function resolveBenchBinary(): string {
  if (process.env.TERAX_MARKDOWN_BIN) return process.env.TERAX_MARKDOWN_BIN;
  const binName =
    process.platform === "win32" ? "bench_markdown.exe" : "bench_markdown";
  if (import.meta.url.startsWith("file:")) {
    return resolve(
      dirname(fileURLToPath(import.meta.url)),
      `../../../../../src-tauri/target/release/examples/${binName}`,
    );
  }
  const fromRoot = resolve(
    process.cwd(),
    `src-tauri/target/release/examples/${binName}`,
  );
  return existsSync(fromRoot)
    ? fromRoot
    : resolve(process.cwd(), `../src-tauri/target/release/examples/${binName}`);
}

const markdownBin = resolveBenchBinary();
const canRunNative =
  Boolean(process.env.TERAX_MARKDOWN_BIN) || existsSync(markdownBin);

function buildDoc(sections: number, includeRawHtml: boolean): string {
  const chunks: string[] = [];
  for (let i = 0; i < sections; i += 1) {
    chunks.push(
      `## Section ${i}\n\n` +
        "Paragraph with **strong**, ~~strike~~, `inline()`, and [guide](./doc.md#part).\n\n" +
        "- [x] Verified task\n- [ ] Pending task\n\n" +
        "| Name | Alignment | Count |\n| :--- | :---: | ---: |\n| item | center | 42 |\n\n" +
        "```rust\nfn work() -> usize { 42 }\n```\n\n",
    );
    if (includeRawHtml && i % 4 === 0) {
      chunks.push(
        "<details><summary>Details</summary>Nested HTML block</details>\n\n",
      );
    }
  }
  return chunks.join("");
}

function encodeRustHastJson(markdown: string): string {
  const result = spawnSync(markdownBin, ["--parse-stdin"], {
    input: markdown,
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.status !== 0) {
    throw new Error(
      `bench_markdown failed: ${result.error?.message ?? result.stderr}`,
    );
  }
  return result.stdout;
}

const smallDoc = buildDoc(6, true);
const mediumDoc = buildDoc(140, false);
const largeDoc = buildDoc(700, true);

const smallJson = canRunNative ? encodeRustHastJson(smallDoc) : "";
const mediumJson = canRunNative ? encodeRustHastJson(mediumDoc) : "";
const largeJson = canRunNative ? encodeRustHastJson(largeDoc) : "";

let sink: unknown;

describe("Markdown AST production vs native JSON decode", () => {
  bench("small (~2 KB): JS unified parse+sanitize", () => {
    sink = parseMarkdown(smallDoc);
  });

  if (canRunNative) {
    bench("small (~2 KB): JS JSON.parse(Rust HAST)", () => {
      sink = JSON.parse(smallJson);
    });
  }

  bench("medium (~50 KB): JS unified parse+sanitize", () => {
    sink = parseMarkdown(mediumDoc);
  });

  if (canRunNative) {
    bench("medium (~50 KB): JS JSON.parse(Rust HAST)", () => {
      sink = JSON.parse(mediumJson);
    });
  }

  bench("large (~250 KB): JS unified parse+sanitize", () => {
    sink = parseMarkdown(largeDoc);
  });

  if (canRunNative) {
    bench("large (~250 KB): JS JSON.parse(Rust HAST)", () => {
      sink = JSON.parse(largeJson);
    });
  }
});

void sink;
