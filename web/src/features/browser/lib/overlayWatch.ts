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

export function createOverlayOccluded() {
  const [occluded, setOccluded] = createSignal(false);

  onSettled(() => {
    if (
      typeof document === "undefined" ||
      typeof MutationObserver === "undefined"
    )
      return;
    const sync = () => setOccluded(hasActiveOverlay());
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["aria-hidden", "data-closed", "open", "style", "class"],
    });
    return () => observer.disconnect();
  });

  return occluded;
}
