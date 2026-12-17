import {
  commands,
  type MarkdownReadResult,
  type ReadResult,
  type WorkspaceEnv,
} from "@/core/commands";
import { createCoalescer } from "@/core/fileReload";
import { watchPreviewFile } from "@/core/watchPreviewFile";
import type { HastNode } from "@/features/markdown/lib/assetPath";
import {
  type Accessor,
  createEffect,
  createMemo,
  createSignal,
  untrack,
} from "solid-js";

export const NATIVE_MARKDOWN_STORAGE_KEY = "terax.experimental.native-markdown";

export type MarkdownStatus =
  | { kind: "loading" }
  | { kind: "ready"; content?: string; tree?: HastNode; digest?: string }
  | { kind: "binary" }
  | { kind: "toolarge"; size: number; limit: number }
  | { kind: "error"; message: string };

const LOADING: MarkdownStatus = { kind: "loading" };

function useNativeMarkdown() {
  if (typeof commands.fsReadMarkdown !== "function") return false;
  try {
    if (
      typeof localStorage !== "undefined" &&
      localStorage.getItem(NATIVE_MARKDOWN_STORAGE_KEY) === "off"
    ) {
      return false;
    }
  } catch {
    return true;
  }
  return true;
}

function toStatus(result: ReadResult): MarkdownStatus {
  if (result.kind === "text") return { kind: "ready", content: result.content };
  if (result.kind === "binary") return { kind: "binary" };
  return { kind: "toolarge", size: result.size, limit: result.limit };
}

function toNativeStatus(result: MarkdownReadResult): MarkdownStatus {
  if (result.kind === "ready") {
    return { kind: "ready", digest: result.digest, tree: result.tree };
  }
  if (result.kind === "binary") return { kind: "binary" };
  return { kind: "toolarge", size: result.size, limit: result.limit };
}

function isSameReady(
  prev: Extract<MarkdownStatus, { kind: "ready" }>,
  next: Extract<MarkdownStatus, { kind: "ready" }>,
) {
  if (prev.digest !== undefined && next.digest !== undefined) {
    return prev.digest === next.digest;
  }
  if (prev.content !== undefined && next.content !== undefined) {
    return prev.content === next.content;
  }
  return false;
}

export function createMarkdownDocument(
  path: Accessor<string>,
  visible: Accessor<boolean>,
  workspace: Accessor<WorkspaceEnv | null>,
): Accessor<MarkdownStatus> {
  const source = createMemo(() => ({ path: path(), workspace: workspace() }));
  const [snapshot, setSnapshot] = createSignal<{
    source: ReturnType<typeof source>;
    status: MarkdownStatus;
  }>();
  let refreshIfStale: (() => void) | undefined;

  createEffect(source, (current) => {
    const { path, workspace } = current;
    let disposed = false;
    let stale = false;
    let reads = 0;
    let status = LOADING;

    const publish = (next: MarkdownStatus) => {
      if (
        status.kind === "ready" &&
        next.kind === "ready" &&
        isSameReady(status, next)
      ) {
        return;
      }
      status = next;
      setSnapshot({ source: current, status });
    };
    const read = () => {
      const id = ++reads;
      const pending = useNativeMarkdown()
        ? commands.fsReadMarkdown(path, workspace, null).then(toNativeStatus)
        : commands.fsReadFile(path, workspace, null).then(toStatus);
      void pending.then(
        (next) => {
          if (!disposed && id === reads) publish(next);
        },
        (error: unknown) => {
          if (!disposed && id === reads && status.kind === "loading") {
            publish({ kind: "error", message: String(error) });
          }
        },
      );
    };
    const changes = createCoalescer(() => {
      if (untrack(visible)) read();
      else stale = true;
    });
    const onTouched = () => {
      if (untrack(visible)) changes.poke();
      else stale = true;
    };
    refreshIfStale = () => {
      if (!stale) return;
      stale = false;
      changes.cancel();
      read();
    };

    setSnapshot(undefined);
    const stop = watchPreviewFile(path, workspace, read, onTouched);
    return () => {
      disposed = true;
      changes.cancel();
      refreshIfStale = undefined;
      stop();
    };
  });

  createEffect(visible, (shown) => {
    if (shown) refreshIfStale?.();
  });

  return () => {
    const result = snapshot();
    return result?.source === source() ? result.status : LOADING;
  };
}
