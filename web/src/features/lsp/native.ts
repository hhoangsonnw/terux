import type { WorkspaceEnv } from "@/core/commands";
import { type Channel, invoke } from "@tauri-apps/api/core";
import type { LspExitInfo, LspSpawnConfig } from "./sessionController";

const NATIVE_LSP_FILTER_KEY = "terax.experimental.native-lsp-filter";

function isNativeLspFilterEnabled(): boolean {
  try {
    return localStorage.getItem(NATIVE_LSP_FILTER_KEY) !== "off";
  } catch {
    return true;
  }
}

// The generated command registry leaves binary response channels on the raw handler.
export function spawnLanguageServer(
  config: LspSpawnConfig,
  workspace: WorkspaceEnv,
  onMessage: Channel<ArrayBuffer>,
  onExit: Channel<LspExitInfo>,
): Promise<number> {
  return invoke<number>("lsp_spawn", {
    command: config.command,
    args: config.args,
    env: config.env ?? null,
    root: config.root,
    presetId: config.presetId,
    maxRssMb: config.maxMemoryMb ?? null,
    workspace,
    nativeFilter: isNativeLspFilterEnabled(),
    onMessage,
    onExit,
  });
}
