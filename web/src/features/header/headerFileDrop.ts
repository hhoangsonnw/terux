import { nativeDropClientPoint } from "@/core/nativeDropPoint";
import { IS_WINDOWS } from "@/core/platform";
import { listenWindowFileDrop } from "@/core/windowFileDrop";
import { isTauri } from "@tauri-apps/api/core";
import { createSignal, onCleanup, onSettled } from "solid-js";

export type HeaderDropTarget = {
  updateTarget(x: number, y: number): boolean;
  dropPath(paths: string[], x: number, y: number): boolean;
  clearTarget(): void;
};

function pointInElement(
  element: HTMLElement | undefined,
  x: number,
  y: number,
): boolean {
  if (!element) return false;
  const rect = element.getBoundingClientRect();
  return (
    rect.width > 0 &&
    rect.height > 0 &&
    x >= rect.left &&
    x <= rect.right &&
    y >= rect.top &&
    y <= rect.bottom
  );
}

export function createHeaderFileDrop(options: {
  element: () => HTMLElement | undefined;
  onDropPaths?: (paths: string[], localOnly: boolean) => void | Promise<void>;
}) {
  const [active, setActive] = createSignal(false);
  let mounted = true;
  onCleanup(() => {
    mounted = false;
    setActive(false);
  });

  function updateTarget(x: number, y: number): boolean {
    if (!mounted || !options.onDropPaths) {
      setActive(false);
      return false;
    }
    const inside = pointInElement(options.element(), x, y);
    setActive(inside);
    return inside;
  }

  function clearTarget() {
    setActive(false);
  }

  function dropPath(paths: string[], x: number, y: number): boolean {
    setActive(false);
    if (
      !mounted ||
      !options.onDropPaths ||
      !paths.length ||
      !pointInElement(options.element(), x, y)
    ) {
      return false;
    }
    void options.onDropPaths(paths, false);
    return true;
  }

  onSettled(() => {
    if (!isTauri() || !options.onDropPaths) return;
    return listenWindowFileDrop(
      (payload) => {
        if (!mounted || !options.onDropPaths) return;
        if (payload.type === "leave") {
          clearTarget();
          return;
        }
        const { x, y } = nativeDropClientPoint(
          payload.position,
          IS_WINDOWS,
          window.devicePixelRatio,
        );
        if (payload.type === "drop") {
          const inside = pointInElement(options.element(), x, y);
          clearTarget();
          if (inside && payload.paths.length) {
            void options.onDropPaths(payload.paths, true);
          }
          return;
        }
        updateTarget(x, y);
      },
      (error) => console.error("Could not listen for header file drops", error),
    );
  });

  return { active, updateTarget, dropPath, clearTarget };
}
