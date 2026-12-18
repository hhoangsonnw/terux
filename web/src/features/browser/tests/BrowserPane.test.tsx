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
  browserSetZoom: vi.fn(),
  browserCaptureSnapshot: vi.fn(),
  browserToggleDevtools: vi.fn(),
  browserCloseSubtab: vi.fn(),
  browserClose: vi.fn(),
  browserDetectCredentialSources: vi.fn(),
  browserImportLogins: vi.fn(),
  browserImportCookies: vi.fn(),
  browserImportCsv: vi.fn(),
  browserSavedLogins: vi.fn(),
  browserFillLogin: vi.fn(),
  browserDeleteLogin: vi.fn(),
  browserConfirmSaveLogin: vi.fn(),
  browserDismissSaveLogin: vi.fn(),
  browserClearSiteData: vi.fn(),
  browserOmniboxLocal: vi.fn(),
  browserOmniboxRemote: vi.fn(),
  browserHistoryRemove: vi.fn(),
  browserHistoryClear: vi.fn(),
  browserAdblockStatus: vi.fn(),
  browserAdblockSetEnabled: vi.fn(),
  browserAdblockToggleSite: vi.fn(),
  workspaceCommand: vi.fn(),
  workspaceClosePlan: vi.fn(),
  workspaceClose: vi.fn(),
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
    browserSetZoom: mocks.browserSetZoom,
    browserCaptureSnapshot: mocks.browserCaptureSnapshot,
    browserToggleDevtools: mocks.browserToggleDevtools,
    browserCloseSubtab: mocks.browserCloseSubtab,
    browserClose: mocks.browserClose,
    browserDetectCredentialSources: mocks.browserDetectCredentialSources,
    browserImportLogins: mocks.browserImportLogins,
    browserImportCookies: mocks.browserImportCookies,
    browserImportCsv: mocks.browserImportCsv,
    browserSavedLogins: mocks.browserSavedLogins,
    browserFillLogin: mocks.browserFillLogin,
    browserDeleteLogin: mocks.browserDeleteLogin,
    browserConfirmSaveLogin: mocks.browserConfirmSaveLogin,
    browserDismissSaveLogin: mocks.browserDismissSaveLogin,
    browserClearSiteData: mocks.browserClearSiteData,
    browserOmniboxLocal: mocks.browserOmniboxLocal,
    browserOmniboxRemote: mocks.browserOmniboxRemote,
    browserHistoryRemove: mocks.browserHistoryRemove,
    browserHistoryClear: mocks.browserHistoryClear,
    browserAdblockStatus: mocks.browserAdblockStatus,
    browserAdblockSetEnabled: mocks.browserAdblockSetEnabled,
    browserAdblockToggleSite: mocks.browserAdblockToggleSite,
  },
}));

vi.mock("@/core/commands", async (original) => ({
  ...(await original<typeof import("@/core/commands")>()),
  commands: {
    workspaceCommand: mocks.workspaceCommand,
    workspaceClosePlan: mocks.workspaceClosePlan,
    workspaceClose: mocks.workspaceClose,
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
    subTabId: 1,
    url: "https://example.com/",
    title: "Example Domain",
    favicon: "https://example.com/favicon.ico",
    loading: false,
    canGoBack: true,
    canGoForward: false,
    devtoolsOpen: false,
    artifactPath: null,
    zoom: 1,
    hasPasswordField: false,
    sleeping: false,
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
  mocks.browserFind.mockResolvedValue({ found: true, total: 3 });
  mocks.browserFindClear.mockResolvedValue(null);
  mocks.browserSetZoom.mockImplementation(
    async (_tabId: number, _subTabId: number, z: number | null) => z ?? 1,
  );
  mocks.browserCaptureSnapshot.mockResolvedValue(null);
  mocks.browserToggleDevtools.mockResolvedValue(true);
  mocks.browserCloseSubtab.mockResolvedValue(null);
  mocks.browserClose.mockResolvedValue(null);
  mocks.browserDetectCredentialSources.mockResolvedValue([]);
  mocks.browserImportLogins.mockResolvedValue({
    importedLogins: 1,
    importedCookies: 0,
    skipped: 0,
  });
  mocks.browserImportCookies.mockResolvedValue({
    importedLogins: 0,
    importedCookies: 3,
    skipped: 0,
  });
  mocks.browserImportCsv.mockResolvedValue({
    importedLogins: 0,
    importedCookies: 0,
    skipped: 0,
  });
  mocks.browserSavedLogins.mockResolvedValue([]);
  mocks.browserFillLogin.mockResolvedValue(true);
  mocks.browserDeleteLogin.mockResolvedValue(null);
  mocks.browserConfirmSaveLogin.mockResolvedValue(true);
  mocks.browserDismissSaveLogin.mockResolvedValue(null);
  mocks.browserClearSiteData.mockResolvedValue(5);
  mocks.browserOmniboxLocal.mockResolvedValue([]);
  mocks.browserOmniboxRemote.mockResolvedValue([]);
  mocks.browserHistoryRemove.mockResolvedValue(null);
  mocks.browserHistoryClear.mockResolvedValue(null);
  mocks.browserAdblockStatus.mockResolvedValue({
    enabled: true,
    sitePaused: false,
    siteHost: null,
    ruleCount: 47,
  });
  mocks.browserAdblockSetEnabled.mockResolvedValue({
    enabled: false,
    sitePaused: false,
    siteHost: null,
    ruleCount: 47,
  });
  mocks.browserAdblockToggleSite.mockResolvedValue({
    enabled: true,
    sitePaused: true,
    siteHost: "youtube.com",
    ruleCount: 47,
  });
  mocks.workspaceCommand.mockResolvedValue(null);
  mocks.workspaceClosePlan.mockResolvedValue({
    target: { kind: "tab", tabId: 42 },
    closeTabIds: [42],
    leafIds: [],
    dirtyTabIds: [],
    busyLeafIds: [],
    affectedSpaceIds: ["space-1"],
    closeWindow: false,
  });
  mocks.workspaceClose.mockResolvedValue({
    disposeLeafIds: [],
    affectedSpaceIds: ["space-1"],
    closeWindow: false,
  });
  mocks.openUrl.mockResolvedValue(null);
  mocks.revealItemInDir.mockResolvedValue(null);
  try {
    localStorage.clear();
  } catch {
    // ignore
  }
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
        1,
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
    expect(mocks.browserBack).toHaveBeenCalledWith(42, 1);

    fireEvent.click(ui.getByRole("button", { name: "Reload" }));
    expect(mocks.browserReload).toHaveBeenCalledWith(42, 1);

    fireEvent.click(ui.getByRole("button", { name: "Toggle Web Inspector" }));
    await vi.waitFor(() =>
      expect(mocks.browserToggleDevtools).toHaveBeenCalledWith(42, 1),
    );

    registered?.openSearch?.();
    flush();
    const findBox = ui.getByRole("textbox", {
      name: "Find in page",
    }) as HTMLInputElement;
    fireEvent.input(findBox, { target: { value: "hello" } });
    flush();
    expect(mocks.browserFind).toHaveBeenCalledWith(42, 1, "hello", true, false);
    await screen.findByText("3 matches");
    mocks.browserFind.mockResolvedValueOnce({ found: false, total: 0 });
    fireEvent.keyDown(findBox, { key: "Enter", shiftKey: true });
    flush();
    expect(mocks.browserFind).toHaveBeenLastCalledWith(
      42,
      1,
      "hello",
      false,
      false,
    );
    await screen.findByText("No matches");
    fireEvent.keyDown(findBox, { key: "Escape" });
    flush();
    expect(mocks.browserFindClear).toHaveBeenCalledWith(42, 1);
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
        1,
        "/workspace/report.html",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );

    await vi.waitFor(() => expect(mocks.watchCallback).not.toBeNull());
    mocks.watchCallback?.();
    expect(mocks.browserReload).toHaveBeenCalledWith(42, 1);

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
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        false,
        true,
      ),
    );
    expect(
      screen.queryByText("Browser hidden while overlay is open"),
    ).toBeNull();

    dialog.remove();
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );
  });

  it("submits non-URL queries as Google searches and imports/fills browser credentials", async () => {
    mocks.browserNavigate.mockResolvedValue(
      makeSnapshot({ url: "https://github.com/login", title: "Sign in" }),
    );
    mocks.browserDetectCredentialSources.mockResolvedValue([
      {
        sourceId: "chrome::Default",
        browserName: "Google Chrome",
        profileName: "Work",
        family: "chromium",
        logins: [
          {
            id: 7,
            origin: "https://github.com",
            actionUrl: "https://github.com/session",
            username: "alice",
          },
        ],
        cookieDomains: [{ host: "github.com", cookieCount: 4 }],
      },
    ]);
    let savedList: Array<{
      id: string;
      origin: string;
      actionUrl: string;
      username: string;
      sourceBrowser: string;
      updatedAt: number;
    }> = [];
    mocks.browserSavedLogins.mockImplementation(async () => savedList);
    mocks.browserImportLogins.mockImplementation(async () => {
      savedList = [
        {
          id: "login-github-alice",
          origin: "https://github.com",
          actionUrl: "https://github.com/session",
          username: "alice",
          sourceBrowser: "Google Chrome",
          updatedAt: 1_700_000_000,
        },
      ];
      return { importedLogins: 1, importedCookies: 0, skipped: 0 };
    });

    const onStateChange = vi.fn();
    const ui = render(() => (
      <BrowserPane
        tabId={42}
        url=""
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={onStateChange}
      />
    ));
    flush();

    const address = ui.getByLabelText("Browser address") as HTMLInputElement;
    mocks.browserNavigate.mockResolvedValueOnce(
      makeSnapshot({
        url: "https://www.google.com/search?q=rust%20tokio%20tutorial",
        title: "Google Search",
      }),
    );
    fireEvent.input(address, { target: { value: "rust tokio tutorial" } });
    flush();
    fireEvent.keyDown(address, { key: "Enter" });
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        1,
        "https://www.google.com/search?q=rust%20tokio%20tutorial",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );
    await vi.waitFor(() =>
      expect(onStateChange).toHaveBeenCalledWith(
        "https://www.google.com/search?q=rust%20tokio%20tutorial",
        "Google Search",
      ),
    );

    mocks.browserNavigate.mockResolvedValueOnce(
      makeSnapshot({ url: "https://github.com/login", title: "Sign in" }),
    );
    fireEvent.input(address, { target: { value: "https://github.com/login" } });
    flush();
    fireEvent.keyDown(address, { key: "Enter" });
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenLastCalledWith(
        42,
        1,
        "https://github.com/login",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );
    await vi.waitFor(() =>
      expect(onStateChange).toHaveBeenCalledWith(
        "https://github.com/login",
        "Sign in",
      ),
    );

    fireEvent.click(ui.getByRole("button", { name: "Browser credentials" }));

    await screen.findByText("Google Chrome");
    expect(mocks.browserDetectCredentialSources).toHaveBeenCalled();

    await screen.findByText("alice");
    const loginCheckbox = (await screen.findByRole(
      "checkbox",
    )) as HTMLInputElement;
    expect(loginCheckbox.checked).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "Select all visible" }));
    flush();
    await vi.waitFor(() => expect(loginCheckbox.checked).toBe(true));
    await screen.findByRole("button", { name: "Import Selected (1)" });

    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    flush();
    await vi.waitFor(() => expect(loginCheckbox.checked).toBe(false));
    await screen.findByRole("button", { name: "Import Selected (0)" });

    fireEvent.click(loginCheckbox);
    flush();

    fireEvent.click(screen.getByRole("button", { name: /Signed-in Sessions/ }));
    flush();
    await screen.findByText(/4 cookies/);
    const domainCheckbox = (await screen.findByRole(
      "checkbox",
    )) as HTMLInputElement;
    fireEvent.click(domainCheckbox);
    flush();

    const importBtn = await screen.findByRole("button", {
      name: "Import Selected (2)",
    });
    fireEvent.click(importBtn);

    await vi.waitFor(() =>
      expect(mocks.browserImportLogins).toHaveBeenCalledWith(
        "chrome::Default",
        [7],
      ),
    );
    await vi.waitFor(() =>
      expect(mocks.browserImportCookies).toHaveBeenCalledWith(
        "chrome::Default",
        ["github.com"],
      ),
    );
    await vi.waitFor(() =>
      expect(mocks.browserReload).toHaveBeenCalledWith(42, 1),
    );

    fireEvent.click(screen.getByRole("button", { name: /Saved in Terux/ }));
    const fillBtn = await screen.findByRole("button", { name: "Fill" });
    fireEvent.click(fillBtn);
    await vi.waitFor(() =>
      expect(mocks.browserFillLogin).toHaveBeenCalledWith(
        42,
        1,
        "login-github-alice",
      ),
    );
  });

  it("shows recent searches, open-tab switches, live Google suggestions, keyboard navigation, and privacy gating", async () => {
    let removedRustAsync = false;
    mocks.browserHistoryRemove.mockImplementation(async (id: string) => {
      if (id === "s:rust async") removedRustAsync = true;
      return null;
    });
    mocks.browserOmniboxLocal.mockImplementation(
      async (_tabId: number, query: string) => {
        const recent = removedRustAsync
          ? []
          : [
              {
                id: "s:rust async",
                kind: "recent_search",
                label: "rust async",
                secondary: "Recent search",
                url: "https://www.google.com/search?q=rust%20async",
                fillText: "rust async",
                tabId: null,
                removableId: "s:rust async",
              },
            ];
        if (!query) {
          return [
            {
              id: "tab:9",
              kind: "open_tab",
              label: "Docs Tab",
              secondary: "https://docs.rs",
              url: "https://docs.rs",
              fillText: "https://docs.rs",
              tabId: 9,
              removableId: null,
            },
            ...recent,
          ];
        }
        return recent;
      },
    );
    mocks.browserOmniboxRemote.mockResolvedValue([
      {
        id: "remote:rust tokio guide",
        kind: "remote_search",
        label: "rust tokio guide",
        secondary: "Google Search",
        url: "https://www.google.com/search?q=rust%20tokio%20guide",
        fillText: "rust tokio guide",
        tabId: null,
        removableId: null,
      },
    ]);

    const ui = render(() => (
      <BrowserPane
        tabId={42}
        url=""
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={vi.fn()}
      />
    ));
    flush();

    const address = ui.getByLabelText("Browser address") as HTMLInputElement;
    fireEvent.focus(address);
    flush();

    await screen.findByText("Docs Tab");
    await screen.findByText("rust async");

    fireEvent.click(screen.getByRole("option", { name: /Docs Tab/ }));
    expect(mocks.workspaceCommand).toHaveBeenCalledWith({
      kind: "focusTab",
      tabId: 9,
    });

    fireEvent.focus(address);
    fireEvent.input(address, { target: { value: "rust" } });
    flush();

    await vi.waitFor(() =>
      expect(mocks.browserOmniboxRemote).toHaveBeenCalledWith("rust"),
    );
    await screen.findByText("rust tokio guide");

    // ArrowDown twice selects "rust tokio guide" (0: rust async, 1: rust tokio guide), Tab completes text without navigating.
    fireEvent.keyDown(address, { key: "ArrowDown" });
    fireEvent.keyDown(address, { key: "ArrowDown" });
    fireEvent.keyDown(address, { key: "Tab" });
    flush();
    expect(address.value).toBe("rust tokio guide");

    // Remove the recent item via button.
    fireEvent.click(
      screen.getByRole("button", { name: "Remove rust async from history" }),
    );
    flush();
    expect(mocks.browserHistoryRemove).toHaveBeenCalledWith("s:rust async");
    await vi.waitFor(() => expect(screen.queryByText("rust async")).toBeNull());

    // ArrowDown selects "rust tokio guide" and Enter navigates.
    fireEvent.keyDown(address, { key: "ArrowDown" });
    fireEvent.keyDown(address, { key: "Enter" });
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        1,
        "https://www.google.com/search?q=rust%20tokio%20guide",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );

    // Local paths never hit Google Suggest.
    mocks.browserOmniboxRemote.mockClear();
    fireEvent.focus(address);
    fireEvent.input(address, { target: { value: "/tmp/index.html" } });
    flush();
    await new Promise((r) => setTimeout(r, 230));
    expect(mocks.browserOmniboxRemote).not.toHaveBeenCalled();

    // Toggling live Google suggestions off suppresses remote lookups on search terms.
    fireEvent.click(
      screen.getByRole("button", { name: /Live Google suggestions: On/ }),
    );
    flush();
    await screen.findByRole("button", { name: /Live Google suggestions: Off/ });
    fireEvent.input(address, { target: { value: "solidjs signals" } });
    flush();
    await new Promise((r) => setTimeout(r, 230));
    expect(mocks.browserOmniboxRemote).not.toHaveBeenCalled();
  });

  it("toggles global and per-site WebKit/YouTube ad blocker and reloads active tab", async () => {
    mocks.browserNavigate.mockResolvedValue(
      makeSnapshot({
        url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        title: "YouTube",
      }),
    );
    mocks.browserAdblockStatus.mockResolvedValue({
      enabled: true,
      sitePaused: false,
      siteHost: "www.youtube.com",
      ruleCount: 47,
    });

    const ui = render(() => (
      <BrowserPane
        tabId={42}
        url="https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={vi.fn()}
      />
    ));
    await vi.waitFor(() => expect(mocks.browserNavigate).toHaveBeenCalled());

    const shield = ui.getByRole("button", { name: "Ad blocker" });
    fireEvent.click(shield);
    flush();

    const pauseItem = await screen.findByRole("menuitem", {
      name: /Pause on www\.youtube\.com/,
    });
    fireEvent.click(pauseItem);
    await vi.waitFor(() =>
      expect(mocks.browserAdblockToggleSite).toHaveBeenCalledWith(
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      ),
    );
    await vi.waitFor(() =>
      expect(mocks.browserReload).toHaveBeenCalledWith(42, 1),
    );

    fireEvent.click(shield);
    flush();
    const toggleGlobal = await screen.findByRole("menuitemcheckbox", {
      name: /Ad & YouTube Blocker/,
    });
    fireEvent.click(toggleGlobal);
    await vi.waitFor(() =>
      expect(mocks.browserAdblockSetEnabled).toHaveBeenCalledWith(
        false,
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      ),
    );
  });

  it("renders frozen snapshot while occluded and supports zoom, downloads, Google sign-in banner, autofill, save prompt, and native shortcuts", async () => {
    mocks.browserNavigate.mockResolvedValue(
      makeSnapshot({
        url: "https://accounts.google.com/v3/signin/identifier",
        title: "Sign in - Google Accounts",
        zoom: 1.2,
      }),
    );
    mocks.browserDetectCredentialSources.mockResolvedValue([
      {
        sourceId: "chrome::Default",
        browserName: "Google Chrome",
        profileName: "Work",
        family: "chromium",
        logins: [
          {
            id: 1,
            origin: "https://app.example.com",
            actionUrl: "https://app.example.com/login",
            username: "alice@example.com",
          },
        ],
        cookieDomains: [{ host: "google.com", cookieCount: 12 }],
      },
    ]);
    mocks.browserSavedLogins.mockResolvedValue([
      {
        id: "login-app",
        origin: "https://app.example.com",
        actionUrl: "https://app.example.com/login",
        username: "alice@example.com",
        sourceBrowser: "Terux Browser",
        updatedAt: 1_700_000_000,
      },
    ]);
    mocks.browserCaptureSnapshot.mockResolvedValue(
      "data:image/jpeg;base64,/9j/4AAQ",
    );

    const ui = render(() => (
      <BrowserPane
        tabId={42}
        url="https://accounts.google.com/v3/signin/identifier"
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={vi.fn()}
      />
    ));

    await vi.waitFor(() => expect(mocks.browserNavigate).toHaveBeenCalled());
    await vi.waitFor(() =>
      expect(mocks.listeners.has("terax:browser-shortcut")).toBe(true),
    );

    // Zoom pill displays 120% and click resets to 100%.
    const resetZoomBtn = await ui.findByRole("button", { name: "Reset zoom" });
    expect(resetZoomBtn.textContent).toContain("120%");
    fireEvent.click(resetZoomBtn);
    expect(mocks.browserSetZoom).toHaveBeenCalledWith(42, 1, 1);

    // Google sign-in recovery banner offers Open in Browser and Import Session directly to Signed-in Sessions.
    await ui.findByRole("region", { name: "Google sign-in assistance" });
    fireEvent.click(ui.getByRole("button", { name: "Open in Browser" }));
    expect(mocks.openUrl).toHaveBeenCalledWith(
      "https://accounts.google.com/v3/signin/identifier",
    );

    fireEvent.click(ui.getByRole("button", { name: "Import Session" }));
    await screen.findByText(/12 cookies/);
    await vi.waitFor(() =>
      expect(mocks.browserCaptureSnapshot).toHaveBeenCalledWith(42, 1),
    );
    const frozenImg = (await ui.findByAltText(
      "Frozen page preview",
    )) as HTMLImageElement;
    expect(frozenImg.src).toContain("data:image/jpeg;base64");
    const importGoogleBtn = await screen.findByRole("button", {
      name: "Import Selected (1)",
    });
    expect(importGoogleBtn).toBeDefined();

    const [closeBtn] = screen.getAllByRole("button", { name: "Close" });
    if (!closeBtn) throw new Error("Close button missing");
    fireEvent.click(closeBtn);
    flush();
    await vi.waitFor(() =>
      expect(ui.queryByAltText("Frozen page preview")).toBeNull(),
    );

    // Password field + matching saved login surfaces 1-click autofill bar.
    mocks.listeners.get("terax:browser-state")?.({
      payload: makeSnapshot({
        url: "https://app.example.com/login",
        title: "App Login",
        hasPasswordField: true,
        zoom: 1,
      }),
    });
    const fillBarBtn = await ui.findByRole("button", {
      name: "Fill alice@example.com",
    });
    fireEvent.click(fillBarBtn);
    await vi.waitFor(() =>
      expect(mocks.browserFillLogin).toHaveBeenCalledWith(42, 1, "login-app"),
    );

    // Submitted login event prompts to save and persists via browserConfirmSaveLogin.
    mocks.listeners.get("terax:browser-save-login-prompt")?.({
      payload: {
        tabId: 42,
        subTabId: 1,
        origin: "https://app.example.com",
        username: "newuser@example.com",
      },
    });
    const savePromptBar = await ui.findByRole("region", {
      name: "Save submitted login",
    });
    expect(savePromptBar.textContent).toContain("newuser@example.com");
    fireEvent.click(ui.getByRole("button", { name: "Save" }));
    await vi.waitFor(() =>
      expect(mocks.browserConfirmSaveLogin).toHaveBeenCalledWith(42, 1),
    );

    // Download events update the downloads tray and reveal completed file in Finder.
    mocks.listeners.get("terax:browser-download")?.({
      payload: {
        id: "dl-1",
        tabId: 42,
        subTabId: 1,
        filename: "archive.zip",
        path: "/Users/alice/Downloads/archive.zip",
        status: "downloading",
      },
    });
    await ui.findByText("Downloading...");
    mocks.listeners.get("terax:browser-download")?.({
      payload: {
        id: "dl-1",
        tabId: 42,
        subTabId: 1,
        filename: "archive.zip",
        path: "/Users/alice/Downloads/archive.zip",
        status: "completed",
      },
    });
    const revealBtn = await ui.findByRole("button", {
      name: "Reveal in Finder",
    });
    fireEvent.click(revealBtn);
    expect(mocks.revealItemInDir).toHaveBeenCalledWith(
      "/Users/alice/Downloads/archive.zip",
    );

    // Native WKWebView shortcut events dispatch reload, zoomIn, find, focusAddress, and closeTab.
    const shortcutCb = mocks.listeners.get("terax:browser-shortcut");
    shortcutCb?.({ payload: { tabId: 42, subTabId: 1, action: "reload" } });
    expect(mocks.browserReload).toHaveBeenCalledWith(42, 1);
    shortcutCb?.({ payload: { tabId: 42, subTabId: 1, action: "zoomIn" } });
    expect(mocks.browserSetZoom).toHaveBeenCalledWith(42, 1, 1.1);
    shortcutCb?.({ payload: { tabId: 42, subTabId: 1, action: "find" } });
    await ui.findByRole("textbox", { name: "Find in page" });
    shortcutCb?.({
      payload: { tabId: 42, subTabId: 1, action: "focusAddress" },
    });
    expect(document.activeElement).toBe(ui.getByLabelText("Browser address"));
    shortcutCb?.({ payload: { tabId: 42, subTabId: 1, action: "closeTab" } });
    await vi.waitFor(() =>
      expect(mocks.workspaceClosePlan).toHaveBeenCalledWith({
        kind: "tab",
        tabId: 42,
      }),
    );
    await vi.waitFor(() => expect(mocks.workspaceClose).toHaveBeenCalled());
  });

  it("handles CookieMismatch recovery banner, post-import Google redirect, and shield clear-data menu", async () => {
    const mismatchUrl =
      "https://support.google.com/accounts/answer/32050?hl=en&ctx=ch_CookieMismatch&ai1hc=1";
    mocks.browserNavigate.mockResolvedValue(
      makeSnapshot({
        url: mismatchUrl,
        title: "Clear cache & cookies - Google Account Help",
      }),
    );
    mocks.browserDetectCredentialSources.mockResolvedValue([
      {
        sourceId: "chrome::Default",
        browserName: "Google Chrome",
        profileName: "Default",
        family: "chromium",
        logins: [],
        cookieDomains: [
          { host: "google.com", cookieCount: 15 },
          { host: "github.com", cookieCount: 3 },
        ],
      },
    ]);
    mocks.browserAdblockStatus.mockResolvedValue({
      enabled: true,
      sitePaused: false,
      siteHost: "support.google.com",
      ruleCount: 47,
    });

    const ui = render(() => (
      <BrowserPane
        tabId={42}
        url={mismatchUrl}
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={vi.fn()}
      />
    ));

    await vi.waitFor(() => expect(mocks.browserNavigate).toHaveBeenCalled());
    const banner = await ui.findByRole("region", {
      name: "Google sign-in assistance",
    });
    expect(banner.textContent).toContain("mismatched or stale cookies");

    // 1. Clear Cookies & Retry clears site data and navigates to clean accounts.google.com
    mocks.browserNavigate.mockResolvedValueOnce(
      makeSnapshot({
        url: "https://accounts.google.com/",
        title: "Sign in - Google Accounts",
      }),
    );
    fireEvent.click(ui.getByRole("button", { name: /Clear Cookies & Retry/ }));
    await vi.waitFor(() =>
      expect(mocks.browserClearSiteData).toHaveBeenCalledWith(
        mismatchUrl,
        false,
      ),
    );
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        1,
        "https://accounts.google.com/",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );

    // 2. Import Session pre-filters google.com, pre-selects Google domains, and redirects to www.google.com
    mocks.browserNavigate.mockResolvedValueOnce(
      makeSnapshot({
        url: "https://www.google.com/",
        title: "Google",
      }),
    );
    fireEvent.click(ui.getByRole("button", { name: "Import Session" }));
    const importBtn = await screen.findByRole("button", {
      name: "Import Selected (1)",
    });
    fireEvent.click(importBtn);
    await vi.waitFor(() =>
      expect(mocks.browserImportCookies).toHaveBeenCalledWith(
        "chrome::Default",
        ["google.com"],
      ),
    );
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        1,
        "https://www.google.com/",
        { x: 20, y: 80, width: 900, height: 600 },
        false,
      ),
    );
    const [closeImportBtn] = screen.getAllByRole("button", { name: "Close" });
    if (!closeImportBtn) throw new Error("Close button missing");
    fireEvent.click(closeImportBtn);
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );

    // 3. Shield menu Clear cookies & cache action clears current host data
    mocks.browserClearSiteData.mockClear();
    fireEvent.click(ui.getByRole("button", { name: "Ad blocker" }));
    flush();
    const clearItem = await screen.findByRole("menuitem", {
      name: /Clear cookies & cache for support\.google\.com/,
    });
    fireEvent.click(clearItem);
    await vi.waitFor(() =>
      expect(mocks.browserClearSiteData).toHaveBeenCalledWith(
        "https://www.google.com/",
        false,
      ),
    );
  });

  it("manages multiple sub-tabs via mini header, keeps popups/Messenger calls inside the same window, and handles Cmd+T/Cmd+W", async () => {
    mocks.browserNavigate.mockImplementation(
      async (tabId: number, subTabId: number, url: string) =>
        makeSnapshot({
          tabId,
          subTabId,
          url,
          title: url.includes("docs.rs") ? "Docs.rs" : "Messenger",
        }),
    );

    const onStateChange = vi.fn();
    const ui = render(() => (
      <BrowserPane
        tabId={42}
        url="https://docs.rs/"
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={onStateChange}
      />
    ));

    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        1,
        "https://docs.rs/",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );
    await vi.waitFor(() =>
      expect(onStateChange).toHaveBeenCalledWith("https://docs.rs/", "Docs.rs"),
    );

    // 1. Clicking + creates sub-tab 2, hides sub-tab 1, resets & focuses address bar, and navigates sub-tab 2.
    fireEvent.click(ui.getByRole("button", { name: "New browser tab" }));
    flush();
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenCalledWith(
        42,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        false,
        false,
      ),
    );
    const address = ui.getByLabelText("Browser address") as HTMLInputElement;
    expect(address.value).toBe("");
    expect(document.activeElement).toBe(address);

    fireEvent.input(address, {
      target: { value: "https://www.messenger.com/" },
    });
    flush();
    fireEvent.keyDown(address, { key: "Enter" });
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        2,
        "https://www.messenger.com/",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );

    // 2. Switching back to sub-tab 1 updates address bar, hides sub-tab 2, and shows sub-tab 1 without reloading.
    const navCallsBeforeSwitch = mocks.browserNavigate.mock.calls.length;
    fireEvent.click(ui.getByRole("tab", { name: "Docs.rs" }));
    flush();
    expect(address.value).toBe("https://docs.rs/");
    expect(mocks.browserNavigate.mock.calls.length).toBe(navCallsBeforeSwitch);
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenCalledWith(
        42,
        2,
        { x: 20, y: 80, width: 900, height: 600 },
        false,
        false,
      ),
    );
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );

    // Switch back to Messenger sub-tab 2 before triggering a call popup.
    fireEvent.click(ui.getByRole("tab", { name: "Messenger" }));
    flush();
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        2,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );

    // 3. Messenger call window.open() popup attaches as a native sub-tab inside this BrowserPane.
    const popupId = 1_000_000;
    const popupSnap = makeSnapshot({
      subTabId: popupId,
      url: "https://www.messenger.com/groupcall/room-1",
      title: "Messenger Call",
    });
    mocks.listeners.get("terax:browser-subtab-opened")?.({
      payload: {
        tabId: 42,
        subTabId: popupId,
        openerSubTabId: 2,
        url: popupSnap.url,
        title: popupSnap.title,
        nativeAttached: true,
        snapshot: popupSnap,
      },
    });
    await ui.findByRole("tab", { name: "Messenger Call" });
    expect(mocks.browserNavigate.mock.calls.length).toBe(navCallsBeforeSwitch);
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        popupId,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );
    const tabsAfterPopup = ui.getAllByRole("tab");
    expect(tabsAfterPopup.map((el) => el.textContent?.trim())).toEqual([
      "Docs.rs",
      "Messenger",
      "Messenger Call",
    ]);

    // 4. When call popup calls window.close(), backend emits subtab-closed and focus returns to opener tab 2.
    mocks.listeners.get("terax:browser-subtab-closed")?.({
      payload: { tabId: 42, subTabId: popupId },
    });
    flush();
    expect(ui.queryByRole("tab", { name: "Messenger Call" })).toBeNull();
    expect(
      ui.getByRole("tab", { name: "Messenger" }).getAttribute("aria-selected"),
    ).toBe("true");
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        42,
        2,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );

    // 5. Plain <a target="_blank"> attaches via non-native subtab event and navigates inside the window.
    const blankTabId = 1_000_001;
    mocks.browserNavigate.mockResolvedValueOnce(
      makeSnapshot({
        subTabId: blankTabId,
        url: "https://tauri.app/",
        title: "Tauri",
      }),
    );
    mocks.listeners.get("terax:browser-subtab-opened")?.({
      payload: {
        tabId: 42,
        subTabId: blankTabId,
        openerSubTabId: 2,
        url: "https://tauri.app/",
        title: "tauri.app",
        nativeAttached: false,
        snapshot: null,
      },
    });
    await vi.waitFor(() =>
      expect(mocks.browserNavigate).toHaveBeenCalledWith(
        42,
        blankTabId,
        "https://tauri.app/",
        { x: 20, y: 80, width: 900, height: 600 },
        true,
      ),
    );
    await ui.findByRole("tab", { name: "Tauri" });

    // 6. Cmd+T opens a sub-tab; Cmd+Shift+[ cycles; Cmd+W closes inner sub-tabs before closing the workspace tab.
    const shortcutCb = mocks.listeners.get("terax:browser-shortcut");
    shortcutCb?.({
      payload: { tabId: 42, subTabId: blankTabId, action: "newSubTab" },
    });
    flush();
    expect(ui.getAllByRole("tab")).toHaveLength(4);

    shortcutCb?.({ payload: { tabId: 42, subTabId: 3, action: "prevSubTab" } });
    flush();
    expect(
      ui.getByRole("tab", { name: "Tauri" }).getAttribute("aria-selected"),
    ).toBe("true");

    shortcutCb?.({
      payload: { tabId: 42, subTabId: blankTabId, action: "closeTab" },
    });
    flush();
    expect(mocks.browserCloseSubtab).toHaveBeenCalledWith(42, blankTabId);
    expect(mocks.workspaceClosePlan).not.toHaveBeenCalled();

    fireEvent.click(ui.getByRole("button", { name: "Close tab New Tab" }));
    fireEvent.click(ui.getByRole("button", { name: "Close tab Messenger" }));
    flush();
    expect(ui.getAllByRole("tab")).toHaveLength(1);
    expect(mocks.workspaceClosePlan).not.toHaveBeenCalled();

    // Closing the final inner sub-tab closes the parent workspace Browser tab.
    shortcutCb?.({ payload: { tabId: 42, subTabId: 1, action: "closeTab" } });
    await vi.waitFor(() =>
      expect(mocks.workspaceClosePlan).toHaveBeenCalledWith({
        kind: "tab",
        tabId: 42,
      }),
    );
  });

  it("places + immediately after the rightmost sub-tab with responsive shrinking tabs", () => {
    const ui = render(() => (
      <BrowserPane
        tabId={43}
        url="https://example.com/"
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={vi.fn()}
      />
    ));
    flush();

    const strip = ui.container.querySelector("[data-browser-tabstrip]");
    expect(strip).not.toBeNull();
    expect(strip?.className).toContain("@container/strip");

    const tablist = ui.getByRole("tablist", { name: "Browser tabs" });
    const newTabBtn = ui.getByRole("button", { name: "New browser tab" });
    expect(tablist.nextElementSibling).toBe(newTabBtn);
    expect(tablist.className).not.toContain("flex-1");
    expect(tablist.className).toContain("shrink");

    fireEvent.dblClick(strip as HTMLElement);
    flush();
    const subTabs = ui.container.querySelectorAll("[data-browser-subtab]");
    expect(subTabs).toHaveLength(2);
    for (const subTab of subTabs) {
      expect(subTab.className.split(/\s+/)).toContain("shrink");
      expect(subTab.className).not.toContain("shrink-0");
    }
    expect(tablist.nextElementSibling).toBe(newTabBtn);
  });

  it("marks sleeping sub-tabs, shows sleep preview backdrop, and wakes via browserSetBounds on selection", async () => {
    const firstSnap = makeSnapshot({
      tabId: 44,
      subTabId: 1,
      url: "https://web.facebook.com/",
      title: "Facebook",
    });
    const secondSnap = makeSnapshot({
      tabId: 44,
      subTabId: 2,
      url: "https://gemini.google.com/",
      title: "Gemini",
    });
    mocks.browserNavigate.mockResolvedValueOnce(firstSnap);
    mocks.browserNavigate.mockResolvedValueOnce(secondSnap);

    const ui = render(() => (
      <BrowserPane
        tabId={44}
        url="https://web.facebook.com/"
        visible={true}
        workspace={{ kind: "local" }}
        onStateChange={vi.fn()}
      />
    ));
    await ui.findByRole("tab", { name: "Facebook" });

    fireEvent.click(ui.getByRole("button", { name: "New browser tab" }));
    flush();
    const address = ui.getByLabelText("Browser address") as HTMLInputElement;
    fireEvent.input(address, {
      target: { value: "https://gemini.google.com/" },
    });
    flush();
    fireEvent.keyDown(address, { key: "Enter" });
    await ui.findByRole("tab", { name: "Gemini" });

    const navCallsBeforeWake = mocks.browserNavigate.mock.calls.length;

    mocks.listeners.get("terax:browser-subtab-sleep-preview")?.({
      payload: {
        tabId: 44,
        subTabId: 1,
        preview: "data:image/jpeg;base64,sleep123",
      },
    });
    mocks.listeners.get("terax:browser-state")?.({
      payload: { ...firstSnap, sleeping: true, loading: false },
    });
    flush();

    const fbTab = ui.getByRole("tab", { name: "Facebook" });
    expect(fbTab.title).toContain("(sleeping)");

    fireEvent.click(fbTab);
    flush();
    const previewImg = ui.getByAltText(
      "Sleeping tab preview",
    ) as HTMLImageElement;
    expect(previewImg.src).toContain("data:image/jpeg;base64,sleep123");
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        44,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );
    expect(mocks.browserNavigate.mock.calls.length).toBe(navCallsBeforeWake);

    mocks.listeners.get("terax:browser-state")?.({
      payload: { ...firstSnap, sleeping: false, loading: false },
    });
    flush();
    expect(ui.queryByAltText("Sleeping tab preview")).toBeNull();
    expect(ui.getByRole("tab", { name: "Facebook" }).title).not.toContain(
      "(sleeping)",
    );
  });

  it("ignores non-overlay DOM churn and separates overlay occlusion from tab hiding", async () => {
    const [visible, setVisible] = createSignal(true);
    render(() => (
      <BrowserPane
        tabId={45}
        url="https://example.com/"
        visible={visible()}
        workspace={{ kind: "local" }}
        onStateChange={vi.fn()}
      />
    ));
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        45,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );

    const boundsCountBeforeChurn = mocks.browserSetBounds.mock.calls.length;
    const unrelated = document.createElement("div");
    unrelated.className = "terminal-row";
    document.body.appendChild(unrelated);
    unrelated.className = "terminal-row active";
    unrelated.style.opacity = "0.5";
    await new Promise((r) => setTimeout(r, 40));
    expect(mocks.browserSetBounds.mock.calls.length).toBe(
      boundsCountBeforeChurn,
    );
    expect(mocks.browserCaptureSnapshot).not.toHaveBeenCalled();

    const menu = document.createElement("div");
    menu.setAttribute("role", "listbox");
    vi.spyOn(menu, "getClientRects").mockReturnValue([
      new DOMRect(10, 10, 200, 100),
    ] as unknown as DOMRectList);
    document.body.appendChild(menu);
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        45,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        false,
        true,
      ),
    );

    menu.remove();
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        45,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        true,
        false,
      ),
    );

    setVisible(false);
    flush();
    await vi.waitFor(() =>
      expect(mocks.browserSetBounds).toHaveBeenLastCalledWith(
        45,
        1,
        { x: 20, y: 80, width: 900, height: 600 },
        false,
        false,
      ),
    );
    unrelated.remove();
  });
});
