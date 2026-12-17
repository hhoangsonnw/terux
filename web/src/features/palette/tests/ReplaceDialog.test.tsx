import { commands, type ReplaceReport } from "@/core/commands";
import { ReplaceDialog } from "@/features/palette/ReplaceDialog";
import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("ReplaceDialog", () => {
  it("previews matches with flags and globs, applies replacements, and opens clicked files", async () => {
    const previewReport: ReplaceReport = {
      files: [
        {
          path: "/repo/src/app.ts",
          rel: "src/app.ts",
          matches: 2,
          preview: "const oldName = 1;",
        },
      ],
      totalMatches: 2,
      filesChanged: 1,
      applied: false,
      truncated: false,
    };
    const appliedReport: ReplaceReport = {
      ...previewReport,
      applied: true,
    };

    const fsReplaceInFiles = vi
      .spyOn(commands, "fsReplaceInFiles")
      .mockResolvedValueOnce(previewReport)
      .mockResolvedValueOnce(appliedReport);

    const onOpenFile = vi.fn();
    const onDismiss = vi.fn();

    render(() => (
      <ReplaceDialog
        root="/repo"
        workspace={{ kind: "local" }}
        onOpenFile={onOpenFile}
        onDismiss={onDismiss}
      />
    ));

    await screen.findByRole("dialog", {}, { timeout: 5000 });

    const findInput = screen.getByLabelText("Find") as HTMLInputElement;
    const replaceInput = screen.getByLabelText(
      "Replace with",
    ) as HTMLInputElement;
    const globInput = screen.getByLabelText(
      "Include globs",
    ) as HTMLInputElement;

    fireEvent.input(findInput, { target: { value: "oldName" } });
    fireEvent.input(replaceInput, { target: { value: "newName" } });
    fireEvent.input(globInput, { target: { value: "src/**, *.ts" } });

    fireEvent.click(screen.getByRole("button", { name: "Aa" }));
    fireEvent.click(screen.getByRole("button", { name: ".*" }));

    const previewBtn = screen.getByRole("button", {
      name: "Preview",
    }) as HTMLButtonElement;
    await vi.waitFor(() => expect(previewBtn.disabled).toBe(false));
    fireEvent.click(previewBtn);

    await vi.waitFor(() =>
      expect(fsReplaceInFiles).toHaveBeenNthCalledWith(
        1,
        "/repo",
        "oldName",
        "newName",
        true,
        true,
        ["src/**", "*.ts"],
        true,
        { kind: "local" },
      ),
    );

    expect(await screen.findByText("2 matches across 1 files.")).toBeTruthy();
    expect(screen.getByText("src/app.ts")).toBeTruthy();

    const replaceAllBtn = screen.getByRole("button", {
      name: "Replace All",
    }) as HTMLButtonElement;
    await vi.waitFor(() => expect(replaceAllBtn.disabled).toBe(false));
    fireEvent.click(replaceAllBtn);

    await vi.waitFor(() =>
      expect(fsReplaceInFiles).toHaveBeenNthCalledWith(
        2,
        "/repo",
        "oldName",
        "newName",
        true,
        true,
        ["src/**", "*.ts"],
        false,
        { kind: "local" },
      ),
    );

    expect(
      await screen.findByText("Replaced 2 matches across 1 files."),
    ).toBeTruthy();

    fireEvent.click(screen.getByText("src/app.ts"));
    expect(onOpenFile).toHaveBeenCalledWith("/repo/src/app.ts");
    expect(onDismiss).toHaveBeenCalledOnce();
  });
});
