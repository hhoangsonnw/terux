import { directory as iconDirectory } from "virtual:terax-file-icon-dir";
import { bench, describe } from "vitest";
import { iconEngine } from "../iconEngine";

type BenchEntry = {
  name: string;
  dir: boolean;
  open: boolean;
  slug: string;
  slugOpen?: string;
};

const sampleNames: Array<[string, boolean]> = [
  ["src", true],
  ["components", true],
  ["tests", true],
  ["node_modules", true],
  ["target", true],
  ["scripts", true],
  ["unknown-workdir", true],
  ["FileExplorer.tsx", false],
  ["FileExplorer.test.tsx", false],
  ["session.test.ts", false],
  ["bindings.ts", false],
  ["lib.rs", false],
  ["Cargo.toml", false],
  ["Cargo.lock", false],
  ["package.json", false],
  ["tsconfig.json", false],
  ["Dockerfile", false],
  ["README.md", false],
  ["styles.module.css", false],
  ["custom.unknownext", false],
];

function slugFromUrl(url: string): string {
  const filename = url.split("/").at(-1) ?? "";
  return filename.endsWith(".svg") ? filename.slice(0, -4) : filename;
}

const entries: BenchEntry[] = Array.from({ length: 10_000 }, (_, i) => {
  const [name, dir] = sampleNames[i % sampleNames.length];
  if (dir) {
    return {
      name,
      dir: true,
      open: i % 3 === 0,
      slug: slugFromUrl(iconEngine.folderIconUrl(name, false)),
      slugOpen: slugFromUrl(iconEngine.folderIconUrl(name, true)),
    };
  }
  return {
    name,
    dir: false,
    open: false,
    slug: slugFromUrl(iconEngine.fileIconUrl(name)),
  };
});

describe("Explorer icon URL resolution (10,000 entries)", () => {
  bench("JS iconEngine Map lookups (per row render)", () => {
    let sink = 0;
    for (let i = 0; i < entries.length; i++) {
      const e = entries[i];
      const url = e.dir
        ? iconEngine.folderIconUrl(e.name, e.open)
        : iconEngine.fileIconUrl(e.name);
      sink ^= url.length;
    }
    void sink;
  });

  bench("Pre-resolved native icon slug -> URL (Explorer row)", () => {
    let sink = 0;
    for (let i = 0; i < entries.length; i++) {
      const e = entries[i];
      const slug = e.dir && e.open ? (e.slugOpen ?? e.slug) : e.slug;
      const url = `${iconDirectory}${slug}.svg`;
      sink ^= url.length;
    }
    void sink;
  });
});
