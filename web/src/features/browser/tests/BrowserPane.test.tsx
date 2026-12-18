import type { BrowserStateSnapshot_Serialize } from "@/core/browserBindings";
import type { PaneCapabilities } from "@/features/panes";
import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BrowserPane } from "../BrowserPane";

const mocks = vi.hoisted(() => ({
  browserNavigate: vi.fn(),
  browserOpenArtifact: vi.fn(),
  browserSetBounds: vi.fn(),
  browserBack: vi.fn(),
  browserForward: vi.fn(),
  browserReload: vi.fn(),
  browserStop: vi.fn(),
  browserFind: vi.fn(),
  browserFindClear: vi.fn(),
  browserToggleDevtools: vi.fn(),
  browserClose: vi.fn(),
  openUrl: vi.fn(),
  revealItemInDir: vi.fn(),
  watchCallback: null as null | (() => void),
  watchDispose: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
  unlisten: vi.fn(),
}));

vi.mock("@/core/browserBindings", () => ({
  commands: {
    browserNavigate: mocks.browserNavigate,
    browserOpenArtifact: mocks.browserOpenArtifact,
    browserSetBounds: mocks.browserSetBounds,
    browserBack: mocks.browserBack,
    browserForward: mocks.browserForward,
    browserReload: mocks.browserReload,
    browserStop: mocks.browserStop,
    browserFind: mocks.browserFind,
    browserFindClear: mocks.browserFindClear,
    browserToggleDevtools: mocks.browserToggleDevtools,
    browserClose: mocks.browserClose,
  },
}));

vi.mock("@/core/watchPreviewFile", () => ({
  watchPreviewFile: vi.fn(
    (
      _path: string,
      _workspace: unknown,
      _ready: () => void,
      changed: () => void,
    ) => {
      mocks.watchCallback = changed;
      return mocks.watchDispose;
    },
  ),
}));

vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  isTauri: () => true,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(
    async (event: string, cb: (payload: { payload: unknown }) => void) => {
      mocks.listeners.set(event, cb);
      return mocks.unlisten;
    },
  ),
}));

vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: mocks.openUrl,
  revealItemInDir: mocks.revealItemInDir,
}));

function makeSnapshot(
  overrides: Partial<BrowserStateSnapshot_Serialize> = {},
): BrowserStateSnapshot_Serialize {
  return {
    tabId: 42,
    url: "https://example.com/",
    title: "Example Domain",
    favicon: "https://example.com/favicon.ico",
    loading: false,
    canGoBack: true,
    canGoForward: false,
    devtoolsOpen: false,
    artifactPath: null,
    ...overrides,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.listeners.clear();
  mocks.watchCallback = null;
  mocks.browserNavigate.mockResolvedValue(makeSnapshot());
  mocks.browserOpenArtifact.mockResolvedValue(
    makeSnapshot({
      url: "file:///workspace/report.html",
      title: "report.html",
      favicon: null,
      artifactPath: "/workspace/report.html",
    }),
  );
  mocks.browserSetBounds.mockResolvedValue(null);
  mocks.browserBack.mockResolvedValue(null);
  mocks.browserForward.mockResolvedValue(null);
  mocks.browserReload.mockResolvedValue(null);
  mocks.browserStop.mockResolvedValue(null);
  mocks.browserFind.mockResolvedValue(null);
  mocks.browserFindClear.mockResolvedValue(null);
  mocks.browserToggleDevtools.mockResolvedValue(true);
  mocks.browserClose.mockResolvedValue(null);
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(
    new DOMRect(20, 80, 900, 600),
  );
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("BrowserPane", () => {
  it("navigates via address bar, drives toolbar controls, handles find bar, and closes cleanly", async () => {
    const onStateChange = vi.fn();
    let registered: PaneCapabilities["browser"] | undefined;
    const ui = render(() => (
      <BrowserPane
        tabId={42}
        url=""
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={onStateChange}
        registerCapabilities={(caps) => {
          registered = caps;
          return () => {
            registered = undefined;
          };
        }}
      />
    ));
    flush();

    expect(
      ui.getByText("Enter any web URL above or pick a dev-server port."),
    ).toBeDefined();
    expect(mocks.browserNavigate).not.toHaveBeenCalled();

    const address = ui.getByLabelText("Browser address") as HTMLInputElement;
    fireEvent.input(address, { target: { value: "example.com" } });
    flush();
    fireEvent.keyDown(address, { key: "Enter" });
    flush();
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        "https://example.com",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );
    await vi.waitFor(() =>
      expect(onStateChange).toHaveBeenCalledWith(
        "https://example.com/",
        "Example Domain",
      ),
    );
    flush();

    fireEvent.click(ui.getByRole("button", { name: "Back" }));
    expect(mocks.browserBack).toHaveBeenCalledWith(42);

    fireEvent.click(ui.getByRole("button", { name: "Reload" }));
    expect(mocks.browserReload).toHaveBeenCalledWith(42);

    fireEvent.click(ui.getByRole("button", { name: "Toggle Web Inspector" }));
    await vi.waitFor(() =>
      expect(mocks.browserToggleDevtools).toHaveBeenCalledWith(42),
    );

    registered?.openSearch?.();
    flush();
    const findBox = ui.getByRole("textbox", {
      name: "Find in page",
    }) as HTMLInputElement;
    fireEvent.input(findBox, { target: { value: "hello" } });
    flush();
    expect(mocks.browserFind).toHaveBeenCalledWith(42, "hello", true, false);
    fireEvent.keyDown(findBox, { key: "Enter", shiftKey: true });
    flush();
    expect(mocks.browserFind).toHaveBeenLastCalledWith(
      42,
      "hello",
      false,
      false,
    );
    fireEvent.keyDown(findBox, { key: "Escape" });
    flush();
    expect(mocks.browserFindClear).toHaveBeenCalledWith(42);
    expect(ui.queryByRole("textbox", { name: "Find in page" })).toBeNull();

    cleanup();
    expect(mocks.browserClose).toHaveBeenCalledWith(42);
  });

  it("hides the native child webview while a DOM overlay is mounted and reloads artifacts on watch event", async () => {
    const [visible] = createSignal(true);
    const onStateChange = vi.fn();
    render(() => (
      <BrowserPane
        tabId={42}
        url="file:///workspace/report.html"
        visible={visible()}
        workspace={{ kind: "local" }}
        onStateChange={onStateChange}
      />
    ));
    await vi.waitFor(() =>
      expect(mocks.browserOpenArtifact).toHaveBeenCalledWith(
        42,
        "/workspace/report.html",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );

    await vi.waitFor(() => expect(mocks.watchCallback).not.toBeNull());
    mocks.watchCallback?.();
    expect(mocks.browserReload).toHaveBeenCalledWith(42);

    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.textContent = "Modal";
    vi.spyOn(dialog, "getClientRects").mockReturnValue([
      new DOMRect(0, 0, 200, 100),
    ] as unknown as DOMRectList);
    document.body.appendChild(dialog);
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        { x: 20, y: 80, width: 900, height: 600 },
        false,
      ),
    );
    expect(
      screen.getByText("Browser hidden while overlay is open"),
    ).toBeDefined();

    dialog.remove();
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );
  });
});
