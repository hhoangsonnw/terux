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
import { For, onCleanup } from "solid-js";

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
  target: HTMLElement;
  divider: GroupDivider;
  startX: number;
  startY: number;
  width: number;
  height: number;
  initialRows: number[];
  initialCols: number[][];
  latestRows: number[];
  latestCols: number[][];
  moved: boolean;
};

export default function TabGroupOverlay(props: Props) {
  let root!: HTMLDivElement;
  let drag: DragState | null = null;
  const resizeToken = {};

  function endDrag(commit: boolean) {
    if (!drag) return;
    const current = drag;
    drag = null;
    if (current.target.hasPointerCapture?.(current.pointerId)) {
      current.target.releasePointerCapture(current.pointerId);
    }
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
    const target = event.currentTarget as HTMLElement;
    target.setPointerCapture?.(event.pointerId);
    beginTerminalResizeInteraction(resizeToken);
    const initialRows = [...props.rowRatios];
    const initialCols = props.colRatios.map((row) => [...row]);
    drag = {
      pointerId: event.pointerId,
      target,
      divider,
      startX: event.clientX,
      startY: event.clientY,
      width: rect.width,
      height: rect.height,
      initialRows,
      initialCols,
      latestRows: initialRows,
      latestCols: initialCols,
      moved: false,
    };
  }

  function moveDrag(event: PointerEvent) {
    if (!drag || drag.pointerId !== event.pointerId) return;
    event.preventDefault();
    if (drag.divider.kind === "row") {
      const delta = (event.clientY - drag.startY) / drag.height;
      if (Math.abs(event.clientY - drag.startY) >= 1) drag.moved = true;
      const nextRows = resizeRatioPair(
        drag.initialRows,
        drag.divider.rowIndex,
        delta,
        MIN_ROW_RATIO,
      );
      drag.latestRows = nextRows;
      drag.latestCols = drag.initialCols.map((row) => [...row]);
      props.onPreview(drag.latestRows, drag.latestCols);
      return;
    }
    const { rowIndex, colIndex } = drag.divider;
    const delta = (event.clientX - drag.startX) / drag.width;
    if (Math.abs(event.clientX - drag.startX) >= 1) drag.moved = true;
    const rowCols = drag.initialCols[rowIndex];
    if (!rowCols) return;
    const nextCols = drag.initialCols.map((row, idx) =>
      idx === rowIndex
        ? resizeRatioPair(row, colIndex, delta, MIN_COL_RATIO)
        : [...row],
    );
    drag.latestRows = [...drag.initialRows];
    drag.latestCols = nextCols;
    props.onPreview(drag.latestRows, drag.latestCols);
  }

  function finishDrag(event: PointerEvent, commit: boolean) {
    if (!drag || drag.pointerId !== event.pointerId) return;
    event.preventDefault();
    endDrag(commit);
  }

  return (
    <div
      ref={root}
      data-tab-group-overlay=""
      class="pointer-events-none absolute inset-0 z-20"
    >
      <For each={props.dividers}>
        {(divider) => (
          <hr
            aria-orientation={
              divider.kind === "row" ? "horizontal" : "vertical"
            }
            data-group-divider={divider.kind}
            onPointerDown={(event) => startDrag(event, divider)}
            onPointerMove={moveDrag}
            onPointerUp={(event) => finishDrag(event, true)}
            onPointerCancel={(event) => finishDrag(event, false)}
            onLostPointerCapture={(event) => finishDrag(event, true)}
            onDblClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              props.onReset();
            }}
            style={
              divider.kind === "row"
                ? {
                    top: `${divider.topPct}%`,
                    left: "0%",
                    width: "100%",
                  }
                : {
                    left: `${divider.leftPct}%`,
                    top: `${divider.topPct}%`,
                    height: `${divider.heightPct}%`,
                  }
            }
            class={
              divider.kind === "row"
                ? "pointer-events-auto absolute m-0 flex h-2 -translate-y-1/2 cursor-row-resize touch-none items-center border-0 bg-transparent select-none after:h-[2px] after:w-full after:rounded-full after:bg-border/60 after:transition-colors after:content-[''] hover:after:bg-primary/80"
                : "pointer-events-auto absolute m-0 flex w-2 -translate-x-1/2 cursor-col-resize touch-none justify-center border-0 bg-transparent select-none after:h-full after:w-[2px] after:rounded-full after:bg-border/60 after:transition-colors after:content-[''] hover:after:bg-primary/80"
            }
          />
        )}
      </For>
    </div>
  );
}
