import { App } from "@/app/App";
import { type ClosePlan, commands } from "@/core/commands";
import { commands as keys } from "@/core/settingsBindings";
import { useTopic } from "@/core/state";
import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { homeDir } from "@tauri-apps/api/path";
import { createSignal, flush, onSettled } from "solid-js";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  isTauri: () => true,
}));
vi.mock("@tauri-apps/api/event", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/event")>()),
  listen: vi.fn(async () => vi.fn()),
}));
vi.mock("@/features/theme/ThemeProvider", () => ({
  useTheme: () => ({ themeId: "terax-default", customThemes: [] }),
}));
vi.mock("@tauri-apps/api/path", () => ({
  homeDir: vi.fn(async () => "/home"),
}));
vi.mock("@/core/state", () => ({
  useTopic: vi.fn(),
  useStateStreamToken: () => () => "session",
}));
vi.mock("@/features/settings/appearance/themeEditBridge", () => ({
  installThemeEditing: vi.fn(),
}));
const webviewDropListeners = vi.hoisted(
  () => new Set<(event: { payload: unknown }) => void>(),
);
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(
      async (cb: (event: { payload: unknown }) => void) => {
        webviewDropListeners.add(cb);
        return () => webviewDropListeners.delete(cb);
      },
    ),
  }),
}));
const pendingClose = vi.hoisted(() =>
  vi.fn<() => ClosePlan | null>(() => null),
);
const cancelClose = vi.hoisted(() => vi.fn());
vi.mock("@/app/windowLifecycle", () => ({
  createWindowLifecycle: () => ({
    close: { pending: pendingClose, request: vi.fn(), cancel: cancelClose },
  }),
}));
vi.mock("@/core/commands", () => ({
  commands: {
    openSettingsWindow: vi.fn(async () => null),
    controlFrontendReady: vi.fn(async () => {}),
    workspaceCommand: vi.fn(async () => null),
    scmGetTarget: vi.fn(async () => null),
    scmPlanContext: vi.fn(async () => ({
      live: true,
      summaryPath: "/work",
      graphPath: "/work",
    })),
    fsWarmIndex: vi.fn(async () => null),
    fsClassifyPaths: vi.fn(async () => []),
    fsPickPaths: vi.fn(async () => []),
    paletteQuery: vi.fn(),
    paletteRecordUse: vi.fn(async () => null),
    scmOpen: vi.fn(async () => ({ summaryTopic: "git:1", repoRoot: "/work" })),
    ptyShellName: vi.fn(async () => "sh"),
    ptySetBroadcast: vi.fn(async (ids: number[]) => ids),
    windowNew: vi.fn(async () => null),
    windowToggleQuickTerminal: vi.fn(async () => true),
    sshListHosts: vi.fn(async () => []),
    sshSaveHost: vi.fn(async () => []),
    sshDeleteHost: vi.fn(async () => []),
    fsReplaceInFiles: vi.fn(async () => ({
      files: [],
      totalMatches: 0,
      filesChanged: 0,
      applied: false,
      truncated: false,
    })),
  },
}));

vi.mock("@/core/settingsBindings", () => ({
  commands: { settingsKeyMasks: vi.fn(async () => []) },
}));

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
      unobserve() {}
    },
  );
});

afterEach(() => {
  cleanup();
  webviewDropListeners.clear();
  vi.clearAllMocks();
  pendingClose.mockReturnValue(null);
  vi.unstubAllGlobals();
});

it("renders Rust selection, commits the keyboard switcher on modifier release, and keeps repository demand stable across snapshots", async () => {
  const [revision, setRevision] = createSignal(0);
  const [selected, setSelected] = createSignal(1);
  vi.mocked(useTopic).mockImplementation((name) => {
    if (name === "workspace")
      return {
        get value() {
          revision();
          return {
            activeId: "a",
            spaces: [
              {
                id: "a",
                name: "Project",
                root: "/work",
                env: { kind: "local" },
              },
            ],
          };
        },
      };
    if (name === "space:a")
      return {
        get value() {
          return {
            activeTabId: selected(),
            tabMru: [1, 2],
            tabs: [1, 2].map((id) => ({
              id,
              kind: "editor",
              title: `File ${id}`,
              path: `/work/${id}.txt`,
              preview: false,
              cold: false,
              dirty: false,
              overrideLanguage: null,
            })),
          };
        },
      };
    return {};
  });
  const view = render(() => (
    <App registry={{ explorer: () => <div>Files</div>, editor: () => null }} />
  ));
  await vi.waitFor(() => expect(useTopic).toHaveBeenCalledWith("git:1"));
  const first = view.getByRole("tab", { name: "File 1" });
  const second = view.getByRole("tab", { name: "File 2" });
  expect(first.getAttribute("aria-selected")).toBe("true");
  fireEvent.keyDown(window, { key: "Tab", ctrlKey: true });
  flush();
  expect(commands.workspaceCommand).not.toHaveBeenCalled();
  fireEvent.keyUp(window, { key: "Control" });
  expect(commands.workspaceCommand).toHaveBeenCalledExactlyOnceWith({
    kind: "focusTab",
    tabId: 2,
  });
  expect(first.getAttribute("aria-selected")).toBe("true");
  setSelected(2);
  setRevision(1);
  flush();
  expect(second.getAttribute("aria-selected")).toBe("true");
  expect(homeDir).toHaveBeenCalledTimes(1);
  expect(commands.scmOpen).toHaveBeenCalledTimes(1);
  expect(
    vi.mocked(useTopic).mock.calls.filter(([topic]) => topic === "git:1"),
  ).toHaveLength(1);
});

it("keeps the same editor and undo history when its owning space becomes inactive", async () => {
  const [spaceId, selectSpace] = createSignal("a");
  const file = {
    kind: "editor",
    id: 9,
    title: "file.txt",
    path: "/a/file.txt",
    cold: false,
    dirty: true,
    preview: false,
    overrideLanguage: null,
  };
  const another = {
    kind: "preview",
    id: 12,
    title: "Preview",
    url: "",
    cold: false,
  };
  vi.mocked(useTopic).mockImplementation((name) => {
    if (name === "workspace")
      return {
        get value() {
          return {
            activeId: spaceId(),
            spaces: ["a", "b"].map((id) => ({
              id,
              name: id,
              root: `/${id}`,
              env: { kind: "local" },
            })),
            openEditors: [{ spaceId: "a", tab: file }],
          };
        },
      };
    if (name === "space:a")
      return { value: { tabs: [file], tabMru: [9], activeTabId: 9 } };
    if (name === "space:b")
      return { value: { tabs: [another], tabMru: [12], activeTabId: 12 } };
    return {};
  });
  let mounts = 0;
  const view = render(() => (
    <App
      registry={{
        editor: () => {
          mounts++;
          return <textarea aria-label="Draft" />;
        },
      }}
    />
  ));
  const input = view.getByRole("textbox", {
    name: "Draft",
  }) as HTMLTextAreaElement;
  input.value = "unsaved change";
  selectSpace("b");
  flush();
  expect(view.queryByRole("textbox", { name: "Draft" })).toBeNull();
  selectSpace("a");
  flush();
  expect(view.getByRole("textbox", { name: "Draft" })).toBe(input);
  expect(input.value).toBe("unsaved change");
  expect(mounts).toBe(1);
});

it("masks the shared terminal canvas in the same update that reveals the editor", () => {
  const [selected, select] = createSignal(1);
  const tabs = [
    ...[1, 2].map((id) => ({
      id,
      kind: "terminal",
      title: "Shell",
      activeLeafId: id,
      tree: { kind: "leaf", id, cwd: "/work", slotId: null },
      cold: false,
    })),
    {
      kind: "editor",
      id: 3,
      title: "file.ts",
      path: "/work/file.ts",
      cold: false,
    },
  ];
  vi.mocked(useTopic).mockImplementation((name) => {
    if (name === "workspace")
      return {
        value: {
          activeId: "a",
          spaces: [
            { id: "a", name: "Project", root: "/work", env: { kind: "local" } },
          ],
        },
      };
    if (name === "space:a")
      return {
        get value() {
          return { tabs, activeTabId: selected(), tabMru: [1, 2, 3] };
        },
      };
    return {};
  });
  const ui = render(() => (
    <App
      registry={{
        terminal: () => null,
        editor: () => <textarea aria-label="File" />,
      }}
    />
  ));
  const area = ui.container.querySelector<HTMLElement>("[data-terminal-area]");
  if (!area) throw new Error("Missing shared terminal layer");
  const canvas = document.createElement("canvas");
  canvas.style.visibility = "visible";
  area.append(canvas);
  for (const id of [2, 3, 1, 3, 2]) {
    select(id);
    flush();
    expect(!!ui.queryByRole("textbox", { name: "File" })).toBe(id === 3);
    expect(area.classList.contains("opacity-0")).toBe(id === 3);
    expect(area.hidden).toBe(false);
    expect(ui.container.querySelector("[data-terminal-area] canvas")).toBe(
      canvas,
    );
    expect(canvas.style.visibility).toBe("visible");
  }
});

it("routes real palette selections to the focused terminal and registered explorer", async () => {
  const leaf = (id: number) => ({
    kind: "leaf",
    id,
    cwd: "/work",
    slotId: null,
  });
  const tabs = [
    {
      id: 1,
      title: "Shell",
      kind: "terminal",
      activeLeafId: 3,
      blocks: false,
      private: false,
      cold: false,
      cwd: "/work",
      customTitle: null,
      tree: {
        kind: "split",
        id: 8,
        dir: "row",
        ratios: [0.5, 0.5],
        children: [leaf(2), leaf(3)],
      },
    },
  ];
  vi.mocked(useTopic).mockImplementation(
    (name): ReturnType<typeof useTopic> => {
      if (name === "workspace")
        return {
          value: {
            activeId: "a",
            spaces: [
              {
                id: "a",
                name: "Project",
                root: "/work",
                env: { kind: "local" },
              },
            ],
          },
        };
      if (name === "space:a")
        return { value: { activeTabId: 1, tabMru: [1], tabs } };
      return {};
    },
  );
  vi.mocked(commands.paletteQuery).mockImplementation(
    async (query, _scope, generation) => ({
      generation,
      rows: !query
        ? null
        : query.query.startsWith(">")
          ? { mode: "history", rows: ["git status"] }
          : { mode: "commands", rows: ["explorer.search"] },
    }),
  );
  const insert = vi.fn();
  const focusSearch = vi.fn();
  const view = render(() => (
    <App
      registry={{
        terminal(props) {
          onSettled(() =>
            props.registerCapabilities({
              insertCommand: (text) => insert(props.leaf.id, text),
            }),
          );
          return <span>{props.leaf.id}</span>;
        },
        explorer(props) {
          onSettled(() => props.registerSearch?.(focusSearch));
          return <input aria-label="Explorer filter" />;
        },
      }}
    />
  ));
  const trigger = view.getByRole("button", { name: "Command palette" });
  trigger.focus();
  fireEvent.click(trigger);
  await vi.dynamicImportSettled();
  flush();
  const input = await screen.findByRole("combobox");
  await vi.waitFor(() => expect(document.activeElement).toBe(input));
  fireEvent.keyDown(input, { key: "o", ctrlKey: true, shiftKey: true });
  flush();
  expect(screen.getByRole("combobox")).toBe(input);
  expect(input.getAttribute("placeholder")).toMatch(/Go to file/);
  fireEvent.keyDown(input, { key: "p", ctrlKey: true, shiftKey: true });
  flush();
  fireEvent.input(input, { target: { value: ">git" } });
  await screen.findByRole("option", { name: "git status" });
  fireEvent.keyDown(input, { key: "Enter" });
  await vi.waitFor(() =>
    expect(insert).toHaveBeenCalledExactlyOnceWith(3, "git status"),
  );
  await vi.waitFor(() => expect(document.activeElement).toBe(trigger));
  fireEvent.click(trigger);
  const reopened = await screen.findByRole("combobox");
  await vi.waitFor(() => expect(document.activeElement).toBe(reopened));
  const search = await screen.findByRole("option", {
    name: /Search files by name/,
  });
  const resultRows = screen.getAllByRole("option");
  const index = resultRows.indexOf(search);
  expect(index).toBeGreaterThanOrEqual(0);
  fireEvent.keyDown(reopened, { key: "Home" });
  flush();
  for (let step = 0; step < index; step += 1) {
    fireEvent.keyDown(reopened, { key: "ArrowDown" });
    flush();
  }
  expect(reopened.getAttribute("aria-activedescendant")).toBe(search.id);
  fireEvent.keyDown(reopened, { key: "Enter" });
  await vi.waitFor(() => expect(focusSearch).toHaveBeenCalledOnce());
  expect(commands.paletteRecordUse).toHaveBeenCalledExactlyOnceWith(
    "explorer.search",
  );
});

it("anchors the agent launcher to the plus menu and restores its keyboard flow", async () => {
  vi.mocked(useTopic).mockImplementation((topic) =>
    topic === "workspace"
      ? {
          value: {
            activeId: "a",
            spaces: [
              {
                id: "a",
                name: "Project",
                root: "/work",
                env: { kind: "local" },
              },
            ],
          },
        }
      : {},
  );

  render(() => <App registry={{ explorer: () => null }} />);
  const trigger = screen.getByRole("button", { name: "New tab" });
  const bounds = vi.spyOn(trigger, "getBoundingClientRect");
  const selectAgents = async () => {
    const menu = await screen.findByRole("menu");
    const item = screen.getByRole("menuitem", { name: "Agents" });
    const first = screen.getByRole("menuitem", { name: "Terminal" });
    await vi.waitFor(() => expect(document.activeElement).toBe(first));
    fireEvent.keyDown(menu, { key: "ArrowDown" });
    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(document.activeElement).toBe(item);
    fireEvent.keyDown(item, { key: "Enter" });
    await vi.dynamicImportSettled();
    flush();
    return screen.findByRole("dialog", { name: "Launch agents" });
  };

  trigger.focus();
  fireEvent.click(trigger);
  const launcher = await selectAgents();
  expect(launcher.classList.contains("w-[340px]")).toBe(true);
  await vi.waitFor(() => {
    expect(launcher.getAttribute("data-placement")).toBe("bottom-start");
    expect(bounds).toHaveBeenCalled();
  });
  const back = await screen.findByRole("button", {
    name: "Back to new tab menu",
  });
  back.focus();
  fireEvent.click(back);
  expect(await screen.findByRole("menu")).toBeTruthy();
  expect(launcher.isConnected).toBe(false);

  const reopened = await selectAgents();
  await screen.findByRole("button", { name: "Back to new tab menu" });
  await vi.waitFor(() =>
    expect(reopened.contains(document.activeElement)).toBe(true),
  );
  const focused = document.activeElement;
  if (!focused) throw new Error("The agent launcher did not receive focus");
  fireEvent.keyDown(focused, { key: "Escape" });
  fireEvent.keyUp(focused, { key: "Escape" });
  await vi.waitFor(() => {
    expect(screen.queryByRole("dialog", { name: "Launch agents" })).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });
  expect(screen.queryByRole("menu")).toBeNull();

  vi.mocked(commands.paletteQuery).mockImplementation(
    async (query, _scope, generation) => ({
      generation,
      rows: query
        ? {
            mode: "commands",
            rows: query.query === "Launch agents" ? ["agent.launch"] : [],
          }
        : null,
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: "Command palette" }));
  const search = await screen.findByRole("combobox");
  fireEvent.input(search, { target: { value: "Launch agents" } });
  await screen.findByRole("option", { name: "Launch agents" });
  fireEvent.keyDown(search, { key: "Enter" });
  const modal = await screen.findByRole("dialog", { name: "Launch agents" });
  expect(modal.getAttribute("aria-modal")).toBe("true");
});

it("attaches a terminal renderer to the Rust-provisioned managed agent tab", async () => {
  const terminalTab = {
    id: 40,
    title: "Managed agent",
    kind: "terminal",
    activeLeafId: 91,
    blocks: false,
    private: false,
    cold: false,
    cwd: "/work",
    customTitle: null,
    tree: { kind: "leaf", id: 91, cwd: "/work", slotId: null },
  } as const;
  const [managed, setManaged] = createSignal(false);
  const [dropTarget] = createSignal<number | null>(null);
  vi.mocked(useTopic).mockImplementation(
    (name): ReturnType<typeof useTopic> => {
      if (name === "workspace")
        return {
          value: {
            activeId: "a",
            spaces: [
              {
                id: "a",
                name: "Project",
                root: "/work",
                env: { kind: "local" },
              },
            ],
          },
        };
      if (name === "settings") return { value: { lspActivation: {} } };
      if (name === "space:a")
        return {
          get value() {
            return managed()
              ? { activeTabId: 40, tabMru: [40], tabs: [terminalTab] }
              : { activeTabId: null, tabMru: [], tabs: [] };
          },
        };
      return {};
    },
  );
  const view = render(() => (
    <App
      terminals={() => ({
        Terminal: (props) => <span>{`PTY leaf ${props.leaf.id}`}</span>,
        launch: vi.fn(),
        dispose: vi.fn(),
        ptyIdsForLeaves: () => [],
        Prompt: () => null,
        pathDrop: {
          target: dropTarget,
          updateTarget: () => false,
          dropPath: () => false,
          clearTarget: () => {},
        },
      })}
      registry={{ explorer: () => null }}
    />
  ));
  expect(view.queryByText("PTY leaf 91")).toBeNull();
  setManaged(true);
  flush();
  expect(await view.findByText("PTY leaf 91")).toBeTruthy();
});

it("opens Models and shows Connect provider until a cloud key or a local model is configured", async () => {
  const [local, setLocal] = createSignal(false);
  vi.mocked(useTopic).mockImplementation((name) => {
    if (name === "settings")
      return {
        get value() {
          return {
            ollamaBaseURL: "http://localhost:11434",
            ollamaModelId: local() ? "local-chat" : "",
            lspActivation: {},
          };
        },
      };
    return {};
  });
  const chat = vi.fn(() => <textarea aria-label="Local composer" />);
  const ui = render(() => <App registry={{ chat, explorer: () => null }} />);
  await vi.waitFor(() => expect(keys.settingsKeyMasks).toHaveBeenCalledOnce());
  fireEvent.click(ui.getByTitle("Open AI agent"));
  await ui.findByText("Connect provider");
  expect(commands.openSettingsWindow).toHaveBeenCalledWith("models");
  expect(chat).not.toHaveBeenCalled();
  setLocal(true);
  flush();
  await ui.findByLabelText("Local composer");
  expect(ui.queryByTitle("Open AI agent")).toBeNull();
  fireEvent.click(ui.getByLabelText("Open AI chat window"));
  flush();
  fireEvent.click(ui.getByLabelText("Close AI panel"));
  flush();
  fireEvent.click(ui.getByTitle("Open AI agent"));
  flush();
  expect(ui.getByLabelText("Close AI chat window")).toBeTruthy();
  expect(chat).toHaveBeenCalledOnce();
});

it("names an unsaved editor in an inactive space and blocks global shortcuts during the close prompt", async () => {
  const editor = {
    id: 8,
    kind: "editor",
    title: "other.txt",
    path: "/other.txt",
    dirty: true,
    cold: false,
    preview: false,
    overrideLanguage: null,
  };
  vi.mocked(useTopic).mockImplementation((topic) =>
    topic === "workspace"
      ? {
          value: {
            activeId: "a",
            spaces: [
              { id: "a", name: "A", root: "/a", env: { kind: "local" } },
              { id: "b", name: "B", root: "/b", env: { kind: "local" } },
            ],
            openEditors: [{ spaceId: "b", tab: editor }],
          },
        }
      : {},
  );
  const [plan, setPlan] = createSignal<ClosePlan | null>({
    target: {
      kind: "deletedPaths",
      env: { kind: "local" },
      paths: ["/other.txt"],
      dirty: true,
    },
    closeTabIds: [8],
    leafIds: [],
    busyLeafIds: [],
    dirtyTabIds: [8],
    affectedSpaceIds: ["b"],
    closeWindow: false,
  });
  pendingClose.mockImplementation(plan);
  cancelClose.mockImplementationOnce(() => setPlan(null));
  render(() => <App registry={{ editor: () => null, explorer: () => null }} />);
  await vi.dynamicImportSettled();
  flush();

  const dialog = await screen.findByRole("alertdialog", {
    name: "Unsaved Changes",
  });
  expect(dialog.textContent).toContain('"other.txt" has unsaved changes');
  const cancel = screen.getByRole("button", { name: "Cancel" });
  await vi.waitFor(() => expect(document.activeElement).toBe(cancel));
  const newTab = { key: "t", ctrlKey: true, shiftKey: true };
  fireEvent.keyDown(cancel, newTab);
  fireEvent.keyUp(cancel, newTab);
  fireEvent.keyUp(cancel, { key: "Shift", ctrlKey: true });
  fireEvent.keyUp(cancel, { key: "Control" });
  expect(commands.workspaceCommand).not.toHaveBeenCalled();

  fireEvent.keyDown(cancel, { key: "Escape" });
  flush();
  expect(cancelClose).toHaveBeenCalledOnce();
  expect(screen.queryByRole("alertdialog")).toBeNull();
  fireEvent.keyDown(document.body, newTab);
  expect(commands.workspaceCommand).toHaveBeenCalledWith(
    expect.objectContaining({ kind: "openTab", spaceId: "a" }),
  );
});

it("opens folders as terminal tabs and files as tabs from header picker buttons and header drops", async () => {
  vi.mocked(useTopic).mockImplementation((topic) => {
    if (topic === "workspace")
      return {
        get value() {
          return {
            activeId: "a",
            spaces: [
              {
                id: "a",
                name: "Project",
                root: "/work",
                env: { kind: "local" },
              },
            ],
          };
        },
      };
    if (topic === "space:a")
      return {
        get value() {
          return {
            activeTabId: 1,
            tabMru: [1],
            tabs: [
              {
                id: 1,
                kind: "terminal",
                title: "Shell",
                cold: false,
                blocks: false,
                private: false,
                activeLeafId: 1,
                tree: { kind: "leaf", id: 1, slotId: 1, cwd: "/work" },
                cwd: "/work",
                customTitle: null,
              },
            ],
          };
        },
      };
    return {};
  });

  vi.mocked(commands.fsPickPaths)
    .mockResolvedValueOnce(["/projects/demo"])
    .mockResolvedValueOnce([
      "/projects/demo/main.rs",
      "/projects/demo/README.md",
    ]);
  vi.mocked(commands.fsClassifyPaths).mockResolvedValueOnce([
    { path: "/dropped/folder", kind: "dir" },
    { path: "/dropped/notes.md", kind: "file" },
    { path: "/dropped/app.ts", kind: "file" },
  ]);

  render(() => <App registry={{ editor: () => null, explorer: () => null }} />);
  await vi.dynamicImportSettled();
  flush();

  const headerRoot = screen
    .getByRole("button", { name: "Open folder" })
    .closest("[data-tauri-drag-region]") as HTMLElement;
  headerRoot.getBoundingClientRect = () =>
    ({
      left: 0,
      top: 0,
      right: 1200,
      bottom: 40,
      width: 1200,
      height: 40,
    }) as DOMRect;

  screen.getByRole("button", { name: "Open folder" }).click();
  await vi.waitFor(() =>
    expect(commands.workspaceCommand).toHaveBeenCalledWith({
      kind: "openTab",
      spaceId: "a",
      activate: true,
      tab: {
        kind: "terminal",
        cwd: "/projects/demo",
        blocks: false,
        private: false,
      },
    }),
  );
  expect(commands.fsPickPaths).toHaveBeenCalledWith("folder", "/work");

  screen.getByRole("button", { name: "Open file" }).click();
  await vi.waitFor(() => {
    expect(commands.workspaceCommand).toHaveBeenCalledWith({
      kind: "openTab",
      spaceId: "a",
      activate: true,
      tab: { kind: "editor", path: "/projects/demo/main.rs", pin: true },
    });
    expect(commands.workspaceCommand).toHaveBeenCalledWith({
      kind: "openTab",
      spaceId: "a",
      activate: true,
      tab: { kind: "markdown", path: "/projects/demo/README.md" },
    });
  });
  expect(commands.fsPickPaths).toHaveBeenCalledWith("file", "/work");

  vi.mocked(commands.workspaceCommand).mockClear();
  for (const listener of webviewDropListeners) {
    listener({
      payload: {
        type: "drop",
        paths: ["/dropped/folder", "/dropped/notes.md", "/dropped/app.ts"],
        position: { x: 400, y: 20 },
      },
    });
  }

  await vi.waitFor(() => {
    expect(commands.fsClassifyPaths).toHaveBeenCalledWith(
      ["/dropped/folder", "/dropped/notes.md", "/dropped/app.ts"],
      null,
    );
    expect(commands.workspaceCommand).toHaveBeenCalledWith({
      kind: "openTab",
      spaceId: "a",
      activate: true,
      tab: {
        kind: "terminal",
        cwd: "/dropped/folder",
        blocks: false,
        private: false,
      },
    });
    expect(commands.workspaceCommand).toHaveBeenCalledWith({
      kind: "openTab",
      spaceId: "a",
      activate: true,
      tab: { kind: "markdown", path: "/dropped/notes.md" },
    });
    expect(commands.workspaceCommand).toHaveBeenCalledWith({
      kind: "openTab",
      spaceId: "a",
      activate: true,
      tab: { kind: "editor", path: "/dropped/app.ts", pin: true },
    });
  });
});

it("renders tiled tab groups with dynamic scaling, overlay dividers, and drop-onto-tab grouping", async () => {
  vi.mocked(useTopic).mockImplementation(((topic: string) => {
    if (topic === "workspace")
      return {
        get value() {
          return {
            activeId: "a",
            spaces: [
              {
                id: "a",
                name: "Project",
                root: "/work",
                env: { kind: "local" },
              },
            ],
          };
        },
      };
    if (topic === "space:a")
      return {
        get value() {
          return {
            activeTabId: 2,
            tabMru: [2, 1, 3],
            tabs: [
              {
                id: 1,
                kind: "terminal",
                title: "Shell",
                cold: false,
                blocks: false,
                private: false,
                activeLeafId: 1,
                tree: { kind: "leaf", id: 1, slotId: 1, cwd: "/work" },
                cwd: "/work",
                customTitle: null,
              },
              {
                id: 2,
                kind: "editor",
                title: "a.ts",
                cold: false,
                path: "/work/a.ts",
                dirty: false,
                preview: false,
                overrideLanguage: null,
              },
              {
                id: 3,
                kind: "editor",
                title: "b.ts",
                cold: false,
                path: "/work/b.ts",
                dirty: false,
                preview: false,
                overrideLanguage: null,
              },
            ],
            groups: [
              {
                id: "grp-1",
                name: "Review",
                color: 1,
                tabIds: [1, 2, 3],
                collapsed: false,
                rowRatios: [0.5, 0.5],
                colRatios: [[0.5, 0.5], [1]],
              },
            ],
          };
        },
      };
    return {};
  }) as typeof useTopic);

  const view = render(() => (
    <App
      registry={{
        editor: (pane) => <div>editor:{pane.tab.title}</div>,
        explorer: () => null,
      }}
    />
  ));
  await vi.dynamicImportSettled();
  flush();

  const tile1 = view.container.querySelector<HTMLElement>(
    '[data-group-tile="1"]',
  );
  const tile2 = view.container.querySelector<HTMLElement>(
    '[data-group-tile="2"]',
  );
  const tile3 = view.container.querySelector<HTMLElement>(
    '[data-group-tile="3"]',
  );
  expect(tile1?.style.width).toBe("50%");
  expect(tile1?.style.height).toBe("50%");
  expect(tile2?.style.left).toBe("50%");
  expect(tile3?.style.top).toBe("50%");
  expect(tile3?.style.width).toBe("100%");

  // Shared terminal canvas stays visible while an editor in the group is focused.
  const area = view.container.querySelector<HTMLElement>(
    "[data-terminal-area]",
  );
  expect(area?.classList.contains("opacity-0")).toBe(false);

  // Lazy TabGroupOverlay dividers render (1 col divider in top row + 1 row divider).
  const dividers = view.container.querySelectorAll("[data-group-divider]");
  expect(dividers).toHaveLength(2);
  fireEvent.dblClick(dividers[0]);
  expect(commands.workspaceCommand).toHaveBeenCalledWith({
    kind: "resetTabGroupLayout",
    groupId: "grp-1",
  });

  // Dropping a folder onto tab 1 groups the newly created terminal tab into tab 1's group.
  const headerRoot = screen
    .getByRole("button", { name: "Open folder" })
    .closest("[data-tauri-drag-region]") as HTMLElement;
  headerRoot.getBoundingClientRect = () => new DOMRect(0, 0, 1200, 40);
  const tab1El = view.container.querySelector<HTMLElement>('[data-tab-id="1"]');
  if (tab1El) tab1El.getBoundingClientRect = () => new DOMRect(200, 6, 90, 28);

  vi.mocked(commands.fsClassifyPaths).mockResolvedValueOnce([
    { path: "/dropped/sub", kind: "dir" },
  ]);
  vi.mocked(commands.workspaceCommand)
    .mockResolvedValueOnce(99)
    .mockResolvedValueOnce(null);

  for (const listener of webviewDropListeners) {
    listener({
      payload: {
        type: "drop",
        paths: ["/dropped/sub"],
        position: { x: 240, y: 20 },
      },
    });
  }

  await vi.waitFor(() => {
    expect(commands.workspaceCommand).toHaveBeenCalledWith({
      kind: "groupTabs",
      tabId: 99,
      targetTabId: 1,
    });
  });
});

it("isolates keyboard focus to the single active tab in a grouped layout without ping-ponging", async () => {
  const [activeTabId, setActiveTabId] = createSignal(1);
  vi.mocked(useTopic).mockImplementation(((topic: string) => {
    if (topic === "workspace")
      return {
        get value() {
          return {
            activeId: "a",
            spaces: [
              {
                id: "a",
                name: "Project",
                root: "/work",
                env: { kind: "local" },
              },
            ],
          };
        },
      };
    if (topic === "space:a")
      return {
        get value() {
          return {
            activeTabId: activeTabId(),
            tabMru: [activeTabId(), activeTabId() === 1 ? 2 : 1],
            tabs: [
              {
                id: 1,
                kind: "terminal",
                title: "Term 1",
                cold: false,
                blocks: false,
                private: false,
                activeLeafId: 101,
                tree: { kind: "leaf", id: 101, slotId: 101, cwd: "/work" },
                cwd: "/work",
                customTitle: null,
              },
              {
                id: 2,
                kind: "terminal",
                title: "Term 2",
                cold: false,
                blocks: false,
                private: false,
                activeLeafId: 102,
                tree: { kind: "leaf", id: 102, slotId: 102, cwd: "/work" },
                cwd: "/work",
                customTitle: null,
              },
            ],
            groups: [
              {
                id: "grp-1",
                name: "Terminals",
                color: 0,
                tabIds: [1, 2],
                collapsed: false,
                rowRatios: [1],
                colRatios: [[0.5, 0.5]],
              },
            ],
          };
        },
      };
    return {};
  }) as typeof useTopic);

  const view = render(() => (
    <App registry={{ editor: () => null, explorer: () => null }} />
  ));
  await vi.dynamicImportSettled();
  flush();

  const leaf1 = view.container.querySelector<HTMLElement>(
    '[data-pane-leaf="101"]',
  );
  const leaf2 = view.container.querySelector<HTMLElement>(
    '[data-pane-leaf="102"]',
  );
  expect(leaf1?.getAttribute("data-pane-focused")).toBe("true");
  expect(leaf2?.getAttribute("data-pane-focused")).toBeNull();

  // Hold focusTab(2) in flight and emit a competing focusin on tile 1 to ensure no ping-pong.
  let resolveFocus!: () => void;
  vi.mocked(commands.workspaceCommand).mockClear();
  vi.mocked(commands.workspaceCommand).mockReturnValueOnce(
    new Promise<null>((resolve) => {
      resolveFocus = () => resolve(null);
    }),
  );

  const tile1 = view.container.querySelector<HTMLElement>(
    '[data-group-tile="1"]',
  );
  const tile2 = view.container.querySelector<HTMLElement>(
    '[data-group-tile="2"]',
  );
  if (!tile1 || !tile2) throw new Error("Expected both grouped tiles");

  fireEvent.mouseDown(tile2);
  fireEvent.focusIn(tile1);
  expect(commands.workspaceCommand).toHaveBeenCalledExactlyOnceWith({
    kind: "focusTab",
    tabId: 2,
  });

  resolveFocus();
  setActiveTabId(2);
  flush();
  expect(leaf1?.getAttribute("data-pane-focused")).toBeNull();
  expect(leaf2?.getAttribute("data-pane-focused")).toBe("true");
});
