import TabGroupOverlay, {
  computeGroupLayout,
} from "@/features/tabs/TabGroupOverlay";
import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("keeps divider DOM identity, coalesces moves to rAF, and commits once cleanly", () => {
  let rafCallback: FrameRequestCallback | undefined;
  vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
    rafCallback = cb;
    return 1;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {
    rafCallback = undefined;
  });

  const [rows, setRows] = createSignal<number[]>([1]);
  const [cols, setCols] = createSignal<number[][]>([[0.5, 0.5]]);
  const layout = () => computeGroupLayout([1, 2], rows(), cols());
  const onPreview = vi.fn((r: number[], c: number[][]) => {
    setRows(r);
    setCols(c);
  });
  const onCommit = vi.fn();

  const view = render(() => (
    <TabGroupOverlay
      rowRatios={layout().rowRatios}
      colRatios={layout().colRatios}
      dividers={layout().dividers}
      onPreview={onPreview}
      onCommit={onCommit}
      onReset={vi.fn()}
    />
  ));
  flush();

  const overlay = view.container.querySelector<HTMLElement>(
    "[data-tab-group-overlay]",
  );
  const divider = view.container.querySelector<HTMLElement>(
    '[data-group-divider="col"]',
  );
  expect(overlay).toBeTruthy();
  expect(divider).toBeTruthy();
  if (!overlay || !divider) return;
  overlay.getBoundingClientRect = () => new DOMRect(0, 0, 1000, 500);

  fireEvent.pointerDown(divider, {
    button: 0,
    pointerId: 1,
    clientX: 500,
    clientY: 100,
  });
  flush();
  expect(overlay.classList.contains("pointer-events-auto")).toBe(true);

  // Rapid moves before rAF fires coalesce into one preview update.
  fireEvent.pointerMove(window, { pointerId: 1, clientX: 560, clientY: 100 });
  fireEvent.pointerMove(window, { pointerId: 1, clientX: 650, clientY: 100 });
  expect(onPreview).not.toHaveBeenCalled();

  rafCallback?.(16);
  flush();
  expect(onPreview).toHaveBeenCalledTimes(1);
  expect(cols()[0][0]).toBeCloseTo(0.65);
  // Divider element must retain the exact same DOM node throughout drag.
  expect(view.container.querySelector('[data-group-divider="col"]')).toBe(
    divider,
  );

  // Final move + pointerUp flushes synchronously and commits once with exact final ratio.
  fireEvent.pointerMove(window, { pointerId: 1, clientX: 700, clientY: 100 });
  fireEvent.pointerUp(window, {
    button: 0,
    pointerId: 1,
    clientX: 700,
    clientY: 100,
  });
  flush();

  expect(onCommit).toHaveBeenCalledTimes(1);
  const committedCols = onCommit.mock.calls[0][1] as number[][];
  expect(committedCols[0][0]).toBeCloseTo(0.7);
  expect(committedCols[0][1]).toBeCloseTo(0.3);
  expect(overlay.classList.contains("pointer-events-none")).toBe(true);
});
