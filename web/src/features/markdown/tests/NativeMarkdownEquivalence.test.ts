import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import type { HastNode } from "@/features/markdown/lib/assetPath";
import { parseMarkdown } from "../markdownContent";
import { renderMarkdown } from "../renderMarkdown";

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

function parseWithRust(markdown: string): HastNode {
  const result = spawnSync(markdownBin, ["--parse-stdin"], {
    input: markdown,
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.status !== 0) {
    throw new Error(
      `bench_markdown exited with ${result.status}: ${result.error?.message ?? result.stderr}`,
    );
  }
  return JSON.parse(result.stdout) as HastNode;
}

function stripInterBlockWhitespace(root: Element) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const toRemove: Text[] = [];
  for (
    let node = walker.nextNode() as Text | null;
    node;
    node = walker.nextNode() as Text | null
  ) {
    if (node.parentElement?.closest("pre")) continue;
    if (/^\s+$/.test(node.data) && node.data.includes("\n")) {
      toRemove.push(node);
    }
  }
  for (const node of toRemove) node.remove();
}

function renderToHtml(tree: HastNode): string {
  const host = document.createElement("div");
  const controller = new AbortController();
  const { fragment } = renderMarkdown(tree, {
    path: "/w/docs/readme.md",
    boundary: "/w",
    signal: controller.signal,
  });
  host.append(fragment);
  controller.abort();
  stripInterBlockWhitespace(host);
  return host.innerHTML;
}

function headingAnchors(node: HastNode, out: string[] = []): string[] {
  if (
    node.type === "element" &&
    typeof node.properties?.dataMarkdownHeading === "string"
  ) {
    out.push(node.properties.dataMarkdownHeading);
  }
  for (const child of node.children ?? []) {
    headingAnchors(child, out);
  }
  return out;
}

describe.skipIf(!canRunNative)(
  "native terax-markdown equivalence with unified",
  () => {
    it("matches GFM structure, multi-row tables, task lists, code fences, and safe HTML", () => {
      const pureTable = [
        "| Key | Val |",
        "| :--- | ---: |",
        "| r1 | 10 |",
        "| r2 | 20 |",
        "| r3 | 30 |",
        "",
        "## After Table",
      ].join("\n");
      expect(renderToHtml(parseWithRust(pureTable))).toBe(
        renderToHtml(parseMarkdown(pureTable)),
      );

      const md = [
        "# Overview",
        "- [x] Finished",
        "- [ ] Remaining",
        "",
        "| Gear | Qty | Note |",
        "| :--- | :---: | ---: |",
        "| Cable | 2 | ok |",
        "",
        "~~old~~ and `inline` and **bold** and *em*",
        "",
        "```bash",
        "echo hello",
        "```",
        "",
        "Visit https://example.com/docs.",
        "",
        "<details><summary>More</summary>Extra</details>",
      ].join("\n");

      const rustTree = parseWithRust(md);
      const jsTree = parseMarkdown(md);
      expect(renderToHtml(rustTree)).toBe(renderToHtml(jsTree));
      expect(headingAnchors(rustTree)).toEqual(headingAnchors(jsTree));
    });

    it("strips XSS vectors identically while preserving allowed HTML structure", () => {
      const md = [
        "<script>window.sideEffect = true</script>",
        "",
        '<img src="/absolute.png" srcset="https://tracker.test/x 1x" onerror="bad()" width="120" height="80">',
        "",
        "[blocked](javascript:bad())",
        "",
        '<a href="  JaVaScRiPt:alert(1)">upper</a>',
        "",
        '<a href="data:text/html,xss">data</a>',
        "",
        '<iframe src="https://evil.test"></iframe>',
        "",
        "<td>orphan</td>",
        "",
        "<details><summary>Open</summary>\n\n**Nested**\n\n</details>",
      ].join("\n");

      const rustHtml = renderToHtml(parseWithRust(md));
      const jsHtml = renderToHtml(parseMarkdown(md));
      expect(rustHtml).not.toContain("<script");
      expect(rustHtml).not.toContain("onerror");
      expect(rustHtml).not.toContain("srcset");
      expect(rustHtml).not.toContain("javascript:");
      expect(rustHtml).not.toContain("<iframe");
      expect(rustHtml).toBe(jsHtml);
    });

    it("generates identical duplicate and Unicode heading anchors", () => {
      const md = [
        "## Install",
        "",
        "## Install",
        "",
        "## Install-1",
        "",
        "### Café & 日本語! ![Badge](./badge.png)",
      ].join("\n");

      expect(headingAnchors(parseWithRust(md))).toEqual(
        headingAnchors(parseMarkdown(md)),
      );
    });
  },
);
