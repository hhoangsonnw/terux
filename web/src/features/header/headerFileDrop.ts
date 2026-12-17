import { nativeDropClientPoint } from "@/core/nativeDropPoint";
import { IS_WINDOWS } from "@/core/platform";
import { listenWindowFileDrop } from "@/core/windowFileDrop";
import { isTauri } from "@tauri-apps/api/core";
import { createSignal, onCleanup, onSettled } from "solid-js";

export type HeaderDropSlot = {
  tabId?: number;
  groupId?: string;
};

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

function slotAtPoint(
  container: HTMLElement | undefined,
  x: number,
  y: number,
): HeaderDropSlot | null {
  if (!container || !pointInElement(container, x, y)) return null;
  for (const el of container.querySelectorAll<HTMLElement>("[data-tab-id]")) {
    if (!pointInElement(el, x, y)) continue;
    const id = Number(el.dataset.tabId);
    if (Number.isFinite(id)) return { tabId: id };
  }
  for (const el of container.querySelectorAll<HTMLElement>(
    "[data-group-pill]",
  )) {
    if (!pointInElement(el, x, y)) continue;
    const groupId = el.dataset.groupPill;
    if (groupId) return { groupId };
  }
  return null;
}

export function createHeaderFileDrop(options: {
  element: () => HTMLElement | undefined;
  onDropPaths?: (
    paths: string[],
    localOnly: boolean,
    slot?: HeaderDropSlot,
  ) => void | Promise<void>;
}) {
  const [active, setActive] = createSignal(false);
  const [slot, setSlot] = createSignal<HeaderDropSlot | null>(null);
  let mounted = true;
  onCleanup(() => {
    mounted = false;
    setActive(false);
    setSlot(null);
  });

  function updateTarget(x: number, y: number): boolean {
    if (!mounted || !options.onDropPaths) {
      setActive(false);
      setSlot(null);
      return false;
    }
    const inside = pointInElement(options.element(), x, y);
    setActive(inside);
    setSlot(inside ? slotAtPoint(options.element(), x, y) : null);
    return inside;
  }

  function clearTarget() {
    setActive(false);
    setSlot(null);
  }

  function dropPath(paths: string[], x: number, y: number): boolean {
    const targetSlot = slotAtPoint(options.element(), x, y);
    setActive(false);
    setSlot(null);
    if (
      !mounted ||
      !options.onDropPaths ||
      !paths.length ||
      !pointInElement(options.element(), x, y)
    ) {
      return false;
    }
    if (targetSlot) void options.onDropPaths(paths, false, targetSlot);
    else void options.onDropPaths(paths, false);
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
          const targetSlot = slotAtPoint(options.element(), x, y);
          const inside = pointInElement(options.element(), x, y);
          clearTarget();
          if (inside && payload.paths.length) {
            if (targetSlot)
              void options.onDropPaths(payload.paths, true, targetSlot);
            else void options.onDropPaths(payload.paths, true);
          }
          return;
        }
        updateTarget(x, y);
      },
      (error) => console.error("Could not listen for header file drops", error),
    );
  });

  return { active, slot, updateTarget, dropPath, clearTarget };
}
