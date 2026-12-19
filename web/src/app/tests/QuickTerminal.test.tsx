import { QuickTerminal } from "@/app/QuickTerminal";
import { commands } from "@/core/commands";
import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { hideWindow } = vi.hoisted(() => ({
  hideWindow: vi.fn(async () => {}),
}));

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    hide: hideWindow,
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@/core/commands", () => ({
  commands: {
    windowNew: vi.fn(async () => null),
  },
}));

vi.mock("@/features/terminal/TerminalPane", () => ({
  TerminalPane: (props: {
    initialCwd?: string;
    onCwd?: (leafId: number, cwd: string) => void;
    onExit?: (leafId: number, code: number) => void;
  }) => {
    queueMicrotask(() => props.onCwd?.(1, "/projects/tetra"));
    return (
      <div data-testid="mock-quick-pane">{props.initialCwd ?? "default"}</div>
    );
  },
}));

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(cleanup);

describe("QuickTerminal", () => {
  it("renders header, tracks cwd, launches a new window, and hides on click or Ctrl+`", async () => {
    render(() => <QuickTerminal initialCwd="/projects" />);

    expect(screen.getByText("Quick Terminal")).toBeTruthy();
    expect(await screen.findByText("/projects/tetra")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "New Window" }));
    expect(commands.windowNew).toHaveBeenCalledWith("/projects/tetra");

    fireEvent.click(screen.getByRole("button", { name: "Hide" }));
    expect(hideWindow).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(window, { key: "`", code: "Backquote", ctrlKey: true });
    expect(hideWindow).toHaveBeenCalledTimes(2);
  });
});
