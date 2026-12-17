import {
  beginTerminalResizeInteraction,
  endTerminalResizeInteraction,
} from "@/core/terminalResizeInteraction";
import {
  computeGroupLayout,
  type GroupDivider,
  MIN_COL_RATIO,
  MIN_ROW_RATIO,
  resizeRatioPair,
} from "@/features/tabs/tabGroupLayout";
import { groupDotClass } from "@/features/tabs/tabGroupColors";
import { Icon } from "@/ui/Icon";
import {
  Cancel01Icon,
  Maximize01Icon,
  Minimize01Icon,
} from "@hugeicons/core-free-icons";
import { createSignal, For, onCleanup } from "solid-js";

export { computeGroupLayout };

export function TabGroupTileBar(props: {
  title: string;
  active: boolean;
  color: number | null | undefined;
  maximized: boolean;
  onToggleMaximize: () => void;
  onUngroup: () => void;
  onClose: () => void;
}) {
  return (
    <div
      data-tile-bar=""
      class="flex h-6 shrink-0 items-center justify-between gap-2 border-b border-border/40 bg-background/95 px-2 text-[11px] select-none"
    >
      <div class="flex min-w-0 items-center gap-1.5">
        <span
          aria-hidden="true"
          class={[
            "size-1.5 shrink-0 rounded-full",
            props.active
              ? groupDotClass(props.color)
              : "bg-muted-foreground/40",
          ]}
        />
        <span class="truncate font-medium">{props.title}</span>
      </div>
      <div class="flex shrink-0 items-center gap-0.5 text-muted-foreground">
        <button
          type="button"
          title={props.maximized ? "Restore group layout" : "Maximize tile"}
          aria-label={
            props.maximized ? "Restore group layout" : "Maximize tile"
          }
          class="rounded p-0.5 hover:bg-accent hover:text-foreground"
          onClick={(event) => {
            event.stopPropagation();
            props.onToggleMaximize();
          }}
        >
          <Icon
            icon={props.maximized ? Minimize01Icon : Maximize01Icon}
            size={11}
            strokeWidth={1.75}
          />
        </button>
        <button
          type="button"
          title="Ungroup tab"
          aria-label="Ungroup tab"
          class="rounded px-1 text-[10px] hover:bg-accent hover:text-foreground"
          onClick={(event) => {
            event.stopPropagation();
            props.onUngroup();
          }}
        >
          Ungroup
        </button>
        <button
          type="button"
          title="Close tab"
          aria-label="Close group tile"
          class="rounded p-0.5 hover:bg-accent hover:text-foreground"
          onClick={(event) => {
            event.stopPropagation();
            props.onClose();
          }}
        >
          <Icon icon={Cancel01Icon} size={11} strokeWidth={2} />
        </button>
      </div>
    </div>
  );
}

type Props = {
  rowRatios: readonly number[];
  colRatios: readonly (readonly number[])[];
  dividers: readonly GroupDivider[];
  onPreview: (rowRatios: number[], colRatios: number[][]) => void;
  onCommit: (rowRatios: number[], colRatios: number[][]) => void;
  onReset: () => void;
};

type DragState = {
  pointerId: number;
  divider: GroupDivider;
  startX: number;
  startY: number;
  lastX: number;
  lastY: number;
  width: number;
  height: number;
  initialRows: number[];
  initialCols: number[][];
  latestRows: number[];
  latestCols: number[][];
  moved: boolean;
  frameId: number;
  cleanupListeners: () => void;
};

function computeNextRatios(drag: DragState, clientX: number, clientY: number) {
  if (drag.divider.kind === "row") {
    const delta = (clientY - drag.startY) / drag.height;
    if (Math.abs(clientY - drag.startY) >= 1) drag.moved = true;
    drag.latestRows = resizeRatioPair(
      drag.initialRows,
      drag.divider.rowIndex,
      delta,
      MIN_ROW_RATIO,
    );
    drag.latestCols = drag.initialCols.map((row) => [...row]);
    return;
  }
  const { rowIndex, colIndex } = drag.divider;
  const delta = (clientX - drag.startX) / drag.width;
  if (Math.abs(clientX - drag.startX) >= 1) drag.moved = true;
  const rowCols = drag.initialCols[rowIndex];
  if (!rowCols) return;
  drag.latestRows = [...drag.initialRows];
  drag.latestCols = drag.initialCols.map((row, idx) =>
    idx === rowIndex
      ? resizeRatioPair(row, colIndex, delta, MIN_COL_RATIO)
      : [...row],
  );
}

export default function TabGroupOverlay(props: Props) {
  let root!: HTMLDivElement;
  let drag: DragState | null = null;
  const [dragging, setDragging] = createSignal<"row" | "col" | null>(null);
  const resizeToken = {};

  function flushFrame(current: DragState) {
    current.frameId = 0;
    beginTerminalResizeInteraction(resizeToken);
    computeNextRatios(current, current.lastX, current.lastY);
    props.onPreview(current.latestRows, current.latestCols);
  }

  function endDrag(commit: boolean) {
    if (!drag) return;
    const current = drag;
    drag = null;
    if (current.frameId) {
      cancelAnimationFrame(current.frameId);
      current.frameId = 0;
      if (commit) {
        computeNextRatios(current, current.lastX, current.lastY);
      }
    }
    current.cleanupListeners();
    setDragging(null);
    endTerminalResizeInteraction(resizeToken);
    if (commit && current.moved) {
      props.onCommit(current.latestRows, current.latestCols);
    }
  }

  onCleanup(() => {
    endDrag(false);
  });

  function startDrag(event: PointerEvent, divider: GroupDivider) {
    if (event.button !== 0 || drag) return;
    const rect = root.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    event.preventDefault();
    event.stopPropagation();

    const doc = root.ownerDocument;
    const view = doc.defaultView ?? window;
    const prevCursor = doc.body.style.cursor;
    const prevSelect = doc.body.style.userSelect;
    doc.body.style.cursor = divider.kind === "row" ? "ns-resize" : "ew-resize";
    doc.body.style.userSelect = "none";

    beginTerminalResizeInteraction(resizeToken);
    const initialRows = [...props.rowRatios];
    const initialCols = props.colRatios.map((row) => [...row]);
    const pointerId = event.pointerId;

    const onMove = (next: PointerEvent) => {
      if (!drag || drag.pointerId !== next.pointerId) return;
      next.preventDefault();
      drag.lastX = next.clientX;
      drag.lastY = next.clientY;
      if (!drag.frameId) {
        const active = drag;
        drag.frameId = requestAnimationFrame(() => {
          if (drag === active) flushFrame(active);
        });
      }
    };
    const onUp = (next: PointerEvent) => {
      if (next.pointerId === pointerId) endDrag(true);
    };
    const onCancel = (next: PointerEvent) => {
      if (next.pointerId === pointerId) endDrag(false);
    };
    const onBlur = () => endDrag(false);

    view.addEventListener("pointermove", onMove, true);
    view.addEventListener("pointerup", onUp, true);
    view.addEventListener("pointercancel", onCancel, true);
    view.addEventListener("blur", onBlur);

    drag = {
      pointerId,
      divider,
      startX: event.clientX,
      startY: event.clientY,
      lastX: event.clientX,
      lastY: event.clientY,
      width: rect.width,
      height: rect.height,
      initialRows,
      initialCols,
      latestRows: initialRows,
      latestCols: initialCols,
      moved: false,
      frameId: 0,
      cleanupListeners: () => {
        view.removeEventListener("pointermove", onMove, true);
        view.removeEventListener("pointerup", onUp, true);
        view.removeEventListener("pointercancel", onCancel, true);
        view.removeEventListener("blur", onBlur);
        doc.body.style.cursor = prevCursor;
        doc.body.style.userSelect = prevSelect;
      },
    };
    setDragging(divider.kind);
  }

  return (
    <div
      ref={root}
      data-tab-group-overlay=""
      class={[
        "absolute inset-0 z-20",
        dragging()
          ? [
              "pointer-events-auto select-none",
              dragging() === "row" ? "cursor-ns-resize" : "cursor-ew-resize",
            ]
          : "pointer-events-none",
      ]}
    >
      <For
        each={props.dividers}
        keyed={(d) =>
          d.kind === "row" ? `r:${d.rowIndex}` : `c:${d.rowIndex}:${d.colIndex}`
        }
      >
        {(divider) => {
          const dividerStyle = () => {
            const current = divider();
            return current.kind === "row"
              ? {
                  top: `${current.topPct}%`,
                  left: "0%",
                  width: "100%",
                }
              : {
                  left: `${current.leftPct}%`,
                  top: `${current.topPct}%`,
                  height: `${current.heightPct}%`,
                };
          };
          return (
            <hr
              aria-orientation={
                divider().kind === "row" ? "horizontal" : "vertical"
              }
              data-group-divider={divider().kind}
              onPointerDown={(event) => startDrag(event, divider())}
              onDblClick={(event) => {
                event.preventDefault();
                event.stopPropagation();
                props.onReset();
              }}
              style={dividerStyle()}
              class={
                divider().kind === "row"
                  ? "pointer-events-auto absolute m-0 flex h-2 -translate-y-1/2 cursor-ns-resize touch-none items-center border-0 bg-transparent select-none after:h-[2px] after:w-full after:rounded-full after:bg-border/60 after:transition-colors after:content-[''] hover:after:bg-primary/80"
                  : "pointer-events-auto absolute m-0 flex w-2 -translate-x-1/2 cursor-ew-resize touch-none justify-center border-0 bg-transparent select-none after:h-full after:w-[2px] after:rounded-full after:bg-border/60 after:transition-colors after:content-[''] hover:after:bg-primary/80"
              }
            />
          );
        }}
      </For>
    </div>
  );
}
