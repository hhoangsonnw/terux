import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  mkdirSync,
  readFileSync,
  statSync,
} from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cargoHomeBin = process.env.CARGO_HOME
  ? join(process.env.CARGO_HOME, "bin")
  : join(homedir(), ".cargo", "bin");
const pathEnv = process.env.PATH
  ? `${cargoHomeBin}${delimiter}${process.env.PATH}`
  : cargoHomeBin;
const rustFlags = [process.env.RUSTFLAGS, "-C link-arg=-zstack-size=65536"]
  .filter(Boolean)
  .join(" ");

execFileSync(
  "cargo",
  [
    "build",
    "--manifest-path",
    join(root, "src-tauri/Cargo.toml"),
    "--locked",
    "--profile",
    "wasm-release",
    "--target",
    "wasm32-unknown-unknown",
    "-p",
    "terax-glyphs",
  ],
  {
    cwd: root,
    env: { ...process.env, PATH: pathEnv, RUSTFLAGS: rustFlags },
    stdio: "inherit",
  },
);

const built = join(
  root,
  "src-tauri/target/wasm32-unknown-unknown/wasm-release/terax_glyphs.wasm",
);
const dest = join(
  root,
  "web/src/features/terminal/ghostty/gpu/builtin/terax-glyphs.wasm",
);
mkdirSync(dirname(dest), { recursive: true });
copyFileSync(built, dest);
chmodSync(dest, 0o644);

const bytes = readFileSync(dest);
const gzipBytes = gzipSync(bytes).byteLength;
const rawBytes = statSync(dest).size;
console.log(
  `Built ${dest}: ${rawBytes} bytes raw (${(rawBytes / 1024).toFixed(2)} kB), ${gzipBytes} bytes gzipped (${(gzipBytes / 1024).toFixed(2)} kB)`,
);
