import { commands, type SshHostEntry_Serialize } from "@/core/commands";
import { SshConnectDialog } from "@/features/spaces/SshConnectDialog";
import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const configHost: SshHostEntry_Serialize = {
  id: "config:prod",
  label: "prod (203.0.113.10)",
  host: "prod",
  user: "deploy",
  port: 2222,
  remoteCwd: null,
  source: "config",
};

const savedHost: SshHostEntry_Serialize = {
  id: "saved:dev@box:22",
  label: "dev@box",
  host: "box",
  user: "dev",
  port: 22,
  remoteCwd: "/srv/app",
  source: "saved",
};

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

describe("SshConnectDialog", () => {
  it("lists discovered and saved hosts, connects on click, and deletes saved entries", async () => {
    vi.spyOn(commands, "sshListHosts").mockResolvedValue([
      configHost,
      savedHost,
    ]);
    const sshDeleteHost = vi
      .spyOn(commands, "sshDeleteHost")
      .mockResolvedValue([configHost]);
    const onConnect = vi.fn();
    const onDismiss = vi.fn();

    const view = render(() => (
      <SshConnectDialog onConnect={onConnect} onDismiss={onDismiss} />
    ));

    await screen.findByRole("dialog", {}, { timeout: 5000 });
    expect(await screen.findByText("prod (203.0.113.10)")).toBeTruthy();
    expect(screen.getByText("dev@box")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Delete dev@box" }));
    await vi.waitFor(() =>
      expect(sshDeleteHost).toHaveBeenCalledWith("saved:dev@box:22"),
    );

    fireEvent.click(screen.getByText("prod (203.0.113.10)"));
    expect(onConnect).toHaveBeenCalledWith(
      { kind: "ssh", host: "prod", user: "deploy", port: 2222 },
      null,
      "prod (203.0.113.10)",
    );
    expect(onDismiss).toHaveBeenCalledOnce();
    view.unmount();
  });

  it("saves and connects a custom SSH host from the form", async () => {
    vi.spyOn(commands, "sshListHosts").mockResolvedValue([]);
    const sshSaveHost = vi
      .spyOn(commands, "sshSaveHost")
      .mockResolvedValue([savedHost]);
    const onConnect = vi.fn();
    const onDismiss = vi.fn();

    render(() => (
      <SshConnectDialog onConnect={onConnect} onDismiss={onDismiss} />
    ));

    await screen.findByRole("dialog", {}, { timeout: 5000 });

    fireEvent.input(screen.getByLabelText("Host", { exact: true }), {
      target: { value: "gpu.internal" },
    });
    fireEvent.input(screen.getByLabelText("User", { exact: true }), {
      target: { value: "ml" },
    });
    fireEvent.input(screen.getByLabelText("Port", { exact: true }), {
      target: { value: "2202" },
    });
    fireEvent.input(
      screen.getByLabelText("Remote directory", { exact: true }),
      {
        target: { value: "/workspace" },
      },
    );

    const connectBtn = screen.getByRole("button", {
      name: "Connect",
    }) as HTMLButtonElement;
    await vi.waitFor(() => expect(connectBtn.disabled).toBe(false));
    fireEvent.click(connectBtn);

    await vi.waitFor(() =>
      expect(sshSaveHost).toHaveBeenCalledWith({
        id: "",
        label: "ml@gpu.internal:2202",
        host: "gpu.internal",
        user: "ml",
        port: 2202,
        remoteCwd: "/workspace",
        source: "saved",
      }),
    );

    expect(onConnect).toHaveBeenCalledWith(
      { kind: "ssh", host: "gpu.internal", user: "ml", port: 2202 },
      "/workspace",
      "ml@gpu.internal:2202",
    );
    expect(onDismiss).toHaveBeenCalledOnce();
  });
});
