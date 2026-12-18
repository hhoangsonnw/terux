import { createSignal, onSettled } from "solid-js";

const OVERLAY_SELECTOR = [
  '[role="dialog"]',
  '[role="menu"]',
  '[role="listbox"]',
  '[aria-modal="true"]',
  "[data-kb-popper-content-wrapper]",
  "[data-radix-popper-content-wrapper]",
  '[data-overlay-occlusion="true"]',
].join(", ");

function hasActiveOverlay(): boolean {
  if (typeof document === "undefined") return false;
  const nodes = document.querySelectorAll(OVERLAY_SELECTOR);
  for (const node of nodes) {
    if (node instanceof HTMLElement && node.getClientRects().length > 0) {
      return true;
    }
    if (
      node instanceof Element &&
      node.closest('[data-overlay-occlusion="true"]') !== null
    ) {
      return true;
    }
  }
  return false;
}

function nodeMayAffectOverlay(node: Node): boolean {
  return (
    node instanceof Element &&
    (node.matches(OVERLAY_SELECTOR) ||
      node.querySelector(OVERLAY_SELECTOR) !== null)
  );
}

function recordsMayAffectOverlay(records: MutationRecord[]): boolean {
  for (const record of records) {
    if (record.type === "childList") {
      for (const added of record.addedNodes) {
        if (nodeMayAffectOverlay(added)) return true;
      }
      for (const removed of record.removedNodes) {
        if (nodeMayAffectOverlay(removed)) return true;
      }
      continue;
    }
    if (record.type === "attributes") {
      const target = record.target;
      if (!(target instanceof Element)) continue;
      if (
        target.matches(OVERLAY_SELECTOR) ||
        target.closest('[data-overlay-occlusion="true"]') !== null ||
        target.querySelector(OVERLAY_SELECTOR) !== null
      ) {
        return true;
      }
    }
  }
  return false;
}

export function createOverlayOccluded() {
  const [occluded, setOccluded] = createSignal(false);

  onSettled(() => {
    if (
      typeof document === "undefined" ||
      typeof MutationObserver === "undefined"
    )
      return;
    let lastOccluded = hasActiveOverlay();
    setOccluded(lastOccluded);
    let rafId: number | null = null;
    const sync = () => {
      const next = hasActiveOverlay();
      if (next !== lastOccluded) {
        lastOccluded = next;
        setOccluded(next);
      }
    };
    const scheduleSync = () => {
      if (typeof requestAnimationFrame === "undefined") {
        sync();
        return;
      }
      if (rafId !== null) return;
      rafId = requestAnimationFrame(() => {
        rafId = null;
        sync();
      });
    };
    const observer = new MutationObserver((records) => {
      if (!recordsMayAffectOverlay(records)) return;
      scheduleSync();
    });
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: [
        "aria-hidden",
        "data-closed",
        "data-overlay-occlusion",
        "open",
        "style",
        "class",
      ],
    });
    return () => {
      observer.disconnect();
      if (rafId !== null && typeof cancelAnimationFrame !== "undefined") {
        cancelAnimationFrame(rafId);
      }
    };
  });

  return occluded;
}
