import { Header, type HeaderDropTarget } from "@/features/header";
import { PhysicalPosition } from "@tauri-apps/api/dpi";
import type { DragDropEvent } from "@tauri-apps/api/webview";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";

const native = vi.hoisted(() => ({
  agentAcknowledge: vi.fn().mockResolvedValue(null),
  agentHooksStatus: vi.fn().mockResolvedValue(false),
  dropListeners: new Set<(payload: DragDropEvent) => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => true }));
vi.mock("@/core/windowFileDrop", () => ({
  listenWindowFileDrop: vi.fn((receive: (payload: DragDropEvent) => void) => {
    native.dropListeners.add(receive);
    return () => native.dropListeners.delete(receive);
  }),
}));
vi.mock("@/core/commands", () => ({ commands: native }));
vi.mock("@/core/platform", () => ({
  IS_MAC: true,
  IS_WINDOWS: false,
  USE_CUSTOM_WINDOW_CONTROLS: false,
}));

afterEach(() => {
  cleanup();
  native.dropListeners.clear();
  vi.unstubAllGlobals();
});

it("dispatches toolbar actions and manages compact search focus and navigation", async () => {
  const onToggleSidebar = vi.fn();
  const onOpenCommandPalette = vi.fn();
  const onOpenFolder = vi.fn();
  const onOpenFile = vi.fn();
  const onOpenSettings = vi.fn();
  const registerSearchFocus = vi.fn();
  const searchTarget = {
    kind: "terminal" as const,
    setQuery: vi.fn(),
    clearQuery: vi.fn(),
    findNext: vi.fn(),
    findPrevious: vi.fn(),
    focus: vi.fn(),
  };
  let observerCallback: ResizeObserverCallback | undefined;
  const disconnect = vi.fn();
  class Observer {
    constructor(callback: ResizeObserverCallback) {
      observerCallback = callback;
    }
    observe = vi.fn();
    unobserve = vi.fn();

    disconnect = disconnect;
  }
  vi.stubGlobal("ResizeObserver", Observer);

  const view = render(() => (
    <Header
      onToggleSidebar={onToggleSidebar}
      onOpenCommandPalette={onOpenCommandPalette}
      onOpenFolder={onOpenFolder}
      onOpenFile={onOpenFile}
      onOpenSettings={onOpenSettings}
      onActivateAgent={vi.fn()}
      onActivateLocalAgent={vi.fn()}
      renderTabs={(compact) => (
        <span>{compact() ? "Compact tabs" : "Tabs"}</span>
      )}
      searchTarget={searchTarget}
      registerSearchFocus={registerSearchFocus}
    />
  ));
  view.getByRole("button", { name: "Toggle sidebar" }).click();
  view.getByRole("button", { name: "Command palette" }).click();
  view.getByRole("button", { name: "Open folder" }).click();
  view.getByRole("button", { name: "Open file" }).click();
  view.getByRole("button", { name: "Settings" }).click();
  expect(onToggleSidebar).toHaveBeenCalledOnce();
  expect(onOpenCommandPalette).toHaveBeenCalledOnce();
  expect(onOpenFolder).toHaveBeenCalledOnce();
  expect(onOpenFile).toHaveBeenCalledOnce();
  expect(onOpenSettings).toHaveBeenCalledOnce();

  expect(view.getByText("Tabs")).toBeDefined();
  observerCallback?.(
    [{ contentRect: { width: 600 } } as ResizeObserverEntry],
    new Observer(vi.fn()),
  );
  flush();
  expect(view.getByText("Compact tabs")).toBeDefined();
  expect(view.queryByRole("textbox")).toBeNull();

  view.getByRole("button", { name: "Search" }).click();
  flush();
  const field = view.getByRole("textbox", { name: "Search" });
  await waitFor(() => expect(document.activeElement).toBe(field));
  fireEvent.input(field, { target: { value: "git" } });
  flush();
  expect(searchTarget.setQuery).toHaveBeenCalledWith("git");
  fireEvent.keyDown(field, { key: "Enter" });
  fireEvent.keyDown(field, { key: "Enter", shiftKey: true });
  expect(searchTarget.findNext).toHaveBeenCalledWith("git");
  expect(searchTarget.findPrevious).toHaveBeenCalledWith("git");
  fireEvent.keyDown(field, { key: "Escape" });
  flush();
  expect(searchTarget.clearQuery).toHaveBeenCalledOnce();
  expect(searchTarget.focus).toHaveBeenCalledOnce();
  expect(view.queryByRole("textbox")).toBeNull();
  expect(registerSearchFocus).toHaveBeenCalledWith(expect.any(Function));
  view.unmount();
  expect(registerSearchFocus).toHaveBeenLastCalledWith(undefined);
  expect(disconnect).toHaveBeenCalledOnce();
});

it("uses the Rust badge, acknowledges history and activates a notification", async () => {
  const onActivate = vi.fn();
  const [badge, setBadge] = createSignal(11);
  const view = render(() => (
    <Header
      onToggleSidebar={vi.fn()}
      onOpenCommandPalette={vi.fn()}
      onOpenSettings={vi.fn()}
      onActivateAgent={onActivate}
      onActivateLocalAgent={vi.fn()}
      renderTabs={() => null}
      agents={{
        activeCount: 0,
        waitingCount: 0,
        unreadCount: 11,
        badge: badge(),
        attentionQueue: [],
        history: [
          {
            id: "finished",
            at: Date.now(),
            read: false,
            agent: "claude",
            source: "terminal",
            tabId: 2,
            leafId: 3,
            title: "Finished",
            kind: "finished",
          },
        ],
      }}
    />
  ));
  expect(view.getByText("9+")).toBeDefined();
  const bell = view.getByRole("button", { name: "Agent notifications" });
  bell.click();
  flush();
  expect(native.agentAcknowledge).toHaveBeenCalledWith({
    kind: "read-history",
  });
  const row = await screen.findByRole("button", {
    name: /Claude Code finished/,
  });
  setBadge(0);
  flush();
  expect(view.queryByText("9+")).toBeNull();
  expect(screen.getByRole("button", { name: /Claude Code finished/ })).toBe(
    row,
  );
  screen.getByRole("button", { name: "Clear" }).click();
  expect(native.agentAcknowledge).toHaveBeenCalledWith({
    kind: "clear-history",
  });
  screen.getByRole("button", { name: /Claude Code finished/ }).click();
  flush();
  expect(onActivate).toHaveBeenCalledWith(2, 3);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(document.activeElement).toBe(bell);
});

it("tracks native and internal drops over the header bar and forwards dropped paths", () => {
  const onDropPaths = vi.fn();
  let dropTarget: HeaderDropTarget | undefined;
  const view = render(() => (
    <Header
      onToggleSidebar={vi.fn()}
      onOpenCommandPalette={vi.fn()}
      onOpenSettings={vi.fn()}
      onActivateAgent={vi.fn()}
      onActivateLocalAgent={vi.fn()}
      onDropPaths={onDropPaths}
      registerDropTarget={(target) => {
        dropTarget = target;
      }}
      renderTabs={() => <span>Tabs</span>}
    />
  ));
  flush();

  const headerRoot = view.container.firstElementChild as HTMLElement;
  headerRoot.getBoundingClientRect = () =>
    ({
      left: 0,
      top: 0,
      right: 900,
      bottom: 40,
      width: 900,
      height: 40,
    }) as DOMRect;

  const emitDrop = (payload: DragDropEvent) => {
    for (const listener of native.dropListeners) listener(payload);
    flush();
  };

  emitDrop({
    type: "enter",
    paths: ["/tmp/project"],
    position: new PhysicalPosition(240, 20),
  });
  expect(
    view.container.querySelector('[data-header-drop-active="true"]'),
  ).toBeTruthy();

  emitDrop({ type: "over", position: new PhysicalPosition(240, 80) });
  expect(
    view.container.querySelector('[data-header-drop-active="true"]'),
  ).toBeNull();

  emitDrop({
    type: "drop",
    paths: ["/tmp/project"],
    position: new PhysicalPosition(240, 80),
  });
  expect(onDropPaths).not.toHaveBeenCalled();

  emitDrop({ type: "over", position: new PhysicalPosition(240, 18) });
  expect(
    view.container.querySelector('[data-header-drop-active="true"]'),
  ).toBeTruthy();

  emitDrop({
    type: "drop",
    paths: ["/tmp/project", "/tmp/readme.md"],
    position: new PhysicalPosition(240, 18),
  });
  expect(
    view.container.querySelector('[data-header-drop-active="true"]'),
  ).toBeNull();
  expect(onDropPaths).toHaveBeenCalledExactlyOnceWith(
    ["/tmp/project", "/tmp/readme.md"],
    true,
  );

  onDropPaths.mockClear();
  expect(dropTarget?.updateTarget(150, 90)).toBe(false);
  flush();
  expect(dropTarget?.updateTarget(150, 20)).toBe(true);
  flush();
  expect(
    view.container.querySelector('[data-header-drop-active="true"]'),
  ).toBeTruthy();
  expect(dropTarget?.dropPath(["/repo/src"], 150, 20)).toBe(true);
  flush();
  expect(onDropPaths).toHaveBeenCalledExactlyOnceWith(["/repo/src"], false);
  expect(
    view.container.querySelector('[data-header-drop-active="true"]'),
  ).toBeNull();

  view.unmount();
  expect(dropTarget).toBeUndefined();
});

it("forwards the hovered tab target when dropping files or folders onto a tab", () => {
  const onDropPaths = vi.fn();
  let dropTarget: HeaderDropTarget | undefined;
  const view = render(() => (
    <Header
      onToggleSidebar={vi.fn()}
      onOpenCommandPalette={vi.fn()}
      onOpenSettings={vi.fn()}
      onActivateAgent={vi.fn()}
      onActivateLocalAgent={vi.fn()}
      onDropPaths={onDropPaths}
      registerDropTarget={(target) => {
        dropTarget = target;
      }}
      renderTabs={(_compact, dropSlot) => (
        <div
          data-tab-id="42"
          data-drop-tab={String(dropSlot?.()?.tabId ?? "")}
        />
      )}
    />
  ));
  flush();

  const headerRoot = view.container.firstElementChild as HTMLElement;
  headerRoot.getBoundingClientRect = () => new DOMRect(0, 0, 900, 40);
  const tabEl = view.container.querySelector<HTMLElement>('[data-tab-id="42"]');
  expect(tabEl).toBeTruthy();
  if (tabEl) tabEl.getBoundingClientRect = () => new DOMRect(300, 4, 120, 32);

  expect(dropTarget?.updateTarget(350, 20)).toBe(true);
  flush();
  expect(tabEl?.getAttribute("data-drop-tab")).toBe("42");

  expect(dropTarget?.dropPath(["/repo/sub"], 350, 20)).toBe(true);
  flush();
  expect(onDropPaths).toHaveBeenCalledExactlyOnceWith(["/repo/sub"], false, {
    tabId: 42,
  });
});
