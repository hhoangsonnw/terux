import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { FileIcon, FolderIcon } from "@/ui/FileIcon";
import { EXT_TO_LANGUAGE_ID } from "../constants";
import { fileExtensions, fileNames } from "../fileIcons";
import { folderNames } from "../folderIcons";
import { iconEngine } from "../iconEngine";

function resolveIconsBinary(): string {
  if (process.env.TERAX_ICONS_BIN) return process.env.TERAX_ICONS_BIN;
  const binName =
    process.platform === "win32" ? "resolve_icons.exe" : "resolve_icons";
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

const iconsBin = resolveIconsBinary();
const canRunNative =
  Boolean(process.env.TERAX_ICONS_BIN) || existsSync(iconsBin);

function slugFromUrl(url: string): string {
  const filename = url.split("/").at(-1) ?? "";
  return filename.endsWith(".svg") ? filename.slice(0, -4) : filename;
}

describe.skipIf(!canRunNative)(
  "native terax-state Explorer icons equivalence",
  () => {
    it("renders synchronously and keeps generated Rust icon tables in sync", () => {
      const repoRoot = resolve(
        dirname(fileURLToPath(import.meta.url)),
        "../../../../..",
      );
      const script = resolve(repoRoot, "scripts/generate-explorer-icons.mjs");
      const check = spawnSync(process.execPath, [script, "--check"], {
        cwd: repoRoot,
        encoding: "utf8",
      });
      expect(check.status, check.stderr).toBe(0);
    });

    it("matches JS iconEngine across every filename, extension, folder, and edge case", () => {
      const files = [
        ...Object.keys(fileNames),
        ...Object.keys(fileNames).map((n) => n.toUpperCase()),
        ...Object.keys(fileExtensions).map((ext) => `sample.${ext}`),
        ...Object.keys(EXT_TO_LANGUAGE_ID).map((ext) => `probe.${ext}`),
        "component.test.tsx",
        "component.spec.ts",
        "app.d.ts",
        "styles.module.scss",
        "Dockerfile",
        "POM.XML",
        "constructor",
        "__proto__",
        "toString",
        "file-with-no-known-extension",
        "mystery.qzxwv",
        ".gitignore",
        "über-readme.md",
      ];

      const folders = [
        ...Object.keys(folderNames),
        ...Object.keys(folderNames).map((n) => n.toUpperCase()),
        "src",
        "SRC",
        "META-INF",
        "constructor",
        "__proto__",
        "qzxwv-dir",
        "über-folder",
      ];

      const result = spawnSync(iconsBin, [], {
        input: JSON.stringify({ files, folders }),
        encoding: "utf8",
        maxBuffer: 32 * 1024 * 1024,
      });
      if (result.status !== 0) {
        throw new Error(
          `resolve_icons exited with ${result.status}: ${result.error?.message ?? result.stderr}`,
        );
      }

      const rustOut = JSON.parse(result.stdout) as {
        files: string[];
        folders: [string, string][];
      };

      expect(rustOut.files.length).toBe(files.length);
      for (let i = 0; i < files.length; i++) {
        const expectedSlug = slugFromUrl(iconEngine.fileIconUrl(files[i]));
        expect(rustOut.files[i], `file=${files[i]}`).toBe(expectedSlug);
      }

      expect(rustOut.folders.length).toBe(folders.length);
      for (let i = 0; i < folders.length; i++) {
        const expectedClosed = slugFromUrl(
          iconEngine.folderIconUrl(folders[i], false),
        );
        const expectedOpen = slugFromUrl(
          iconEngine.folderIconUrl(folders[i], true),
        );
        expect(rustOut.folders[i], `folder=${folders[i]}`).toEqual([
          expectedClosed,
          expectedOpen,
        ]);
      }
    });
  },
);

describe("FileIcon / FolderIcon pre-resolved fast path and fallback", () => {
  afterEach(() => {
    try {
      localStorage.removeItem("terax.experimental.native-icons");
    } catch {
      // Ignore environments without localStorage.
    }
  });

  it("renders synchronously when pre-resolved icon slugs are passed", () => {
    const [open, setOpen] = createSignal(false);
    const { container } = render(() => (
      <>
        <FileIcon name="main.rs" icon="rust" width={16} height={16} />
        <FolderIcon
          name="src"
          expanded={open()}
          icon={open() ? "folder-src-open" : "folder-src"}
          width={16}
          height={16}
        />
      </>
    ));

    const imgs = container.querySelectorAll("img");
    expect(imgs).toHaveLength(2);
    expect(imgs[0].src).toMatch(/\/rust\.svg$/);
    expect(imgs[1].src).toMatch(/\/folder-src\.svg$/);

    setOpen(true);
    flush();
    expect(imgs[1].src).toMatch(/\/folder-src-open\.svg$/);
  });

  it("falls back to lazy iconResolver when native icons are turned off", () => {
    localStorage.setItem("terax.experimental.native-icons", "off");
    const { container } = render(() => (
      <FileIcon name="main.rs" icon="rust" width={16} height={16} />
    ));
    // Placeholder span renders synchronously while the lazy resolver loads.
    expect(container.querySelector("span")).not.toBeNull();
  });
});
