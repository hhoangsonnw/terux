import type { QuotaSnapshot_Serialize } from "@/core/quotaBindings";
import { QuotaStatusPill } from "@/features/statusbar/QuotaStatusPill";
import { QUOTA_POLL_MS } from "@/features/statusbar/quotaModel";
import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@/core/quotaBindings", () => ({
  commands: {
    quotaSnapshot: vi.fn(),
  },
}));

function setFocusState(
  focused: boolean,
  visibility: DocumentVisibilityState = "visible",
) {
  vi.spyOn(document, "hasFocus").mockReturnValue(focused);
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    value: visibility,
  });
}

function makeSnapshot(opts: {
  now: number;
  claude5h?: number;
  codex5h?: number;
  stale?: boolean;
}): QuotaSnapshot_Serialize {
  return {
    fetchedAtMs: opts.now,
    providers: [
      {
        id: "claude",
        name: "Claude Code",
        detected: true,
        liveSupported: true,
        status: opts.stale ? "rate_limited" : "ok",
        plan: "Pro",
        windows: [
          {
            id: "five_hour",
            label: "5h",
            usedPercent: opts.claude5h ?? 42,
            resetsAtMs: opts.now + 2 * 3_600_000 + 14 * 60_000,
          },
          {
            id: "seven_day",
            label: "7d",
            usedPercent: 19,
            resetsAtMs: opts.now + 3 * 86_400_000,
          },
        ],
        credits: { used: 3.5, limit: 100, balance: null, unit: "credits" },
        stale: opts.stale ?? false,
        message: opts.stale ? "Rate limited - using cached usage" : null,
        updatedAtMs: opts.now,
      },
      {
        id: "codex",
        name: "Codex",
        detected: true,
        liveSupported: true,
        status: "ok",
        plan: "Free",
        windows: [
          {
            id: "primary",
            label: "5h",
            usedPercent: opts.codex5h ?? 25,
            resetsAtMs: opts.now + 4 * 3_600_000,
          },
        ],
        credits: { used: null, limit: null, balance: 14.25, unit: "credits" },
        stale: false,
        message: null,
        updatedAtMs: opts.now,
      },
      {
        id: "gemini",
        name: "Gemini",
        detected: true,
        liveSupported: false,
        status: "detected_no_api",
        plan: null,
        windows: [],
        credits: null,
        stale: false,
        message: "Detected · Usage N/A",
        updatedAtMs: null,
      },
      {
        id: "qwen",
        name: "Qwen",
        detected: false,
        liveSupported: false,
        status: "detected_no_api",
        plan: null,
        windows: [],
        credits: null,
        stale: false,
        message: null,
        updatedAtMs: null,
      },
    ],
  };
}

describe("QuotaStatusPill", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.useRealTimers();
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "visible",
    });
  });

  it("renders severity chip (amber at 80%, rose at 95%), detailed popover, and manual force refresh", async () => {
    setFocusState(true, "visible");
    const now = Date.now();
    const fetchSnapshot = vi
      .fn<(force: boolean) => Promise<QuotaSnapshot_Serialize>>()
      .mockResolvedValueOnce(makeSnapshot({ now, claude5h: 82 }))
      .mockResolvedValueOnce(makeSnapshot({ now, claude5h: 96, stale: true }));

    const ui = render(() => <QuotaStatusPill fetchSnapshot={fetchSnapshot} />);
    const pill = await ui.findByRole("button", { name: /5h 82%/i });
    expect(pill.className).toContain("amber");
    expect(pill.getAttribute("aria-label")).toBe(
      "Claude Code quota: 5h 82% used",
    );

    fireEvent.click(pill);
    const refreshBtn = await screen.findByRole("button", {
      name: "Refresh AI quota",
    });
    expect(fetchSnapshot).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("Claude Code")).toBeDefined();
    expect(await screen.findByText("Codex")).toBeDefined();
    expect(await screen.findByText("Detected CLIs")).toBeDefined();
    expect(await screen.findByText("Gemini")).toBeDefined();
    expect(await screen.findByText("Detected · Usage N/A")).toBeDefined();
    expect(screen.queryByText("Qwen")).toBeNull();
    expect(await screen.findByText("Credits: 14.25 credits")).toBeDefined();

    fireEvent.click(refreshBtn);
    await vi.waitFor(() => {
      expect(fetchSnapshot).toHaveBeenCalledTimes(2);
      expect(fetchSnapshot).toHaveBeenLastCalledWith(true);
    });
    const criticalPill = await ui.findByRole("button", { name: /5h 96%/i });
    expect(criticalPill.className).toContain("rose");
    expect(criticalPill.getAttribute("aria-label")).toBe(
      "Claude Code quota: 5h 96% used (stale)",
    );
    expect(await screen.findByText("Stale")).toBeDefined();
  });

  it("floors fractional percentages, queues forced refresh behind in-flight open fetch, and warns on auth_expired", async () => {
    setFocusState(true, "visible");
    const now = Date.now();

    let resolvePending!: (snap: QuotaSnapshot_Serialize) => void;
    const pendingOpenFetch = new Promise<QuotaSnapshot_Serialize>((resolve) => {
      resolvePending = resolve;
    });

    const staleAgedSnap = makeSnapshot({ now: now - 65_000, claude5h: 79.6 });
    const expiredSnap: QuotaSnapshot_Serialize = {
      fetchedAtMs: now,
      providers: [
        {
          id: "claude",
          name: "Claude Code",
          detected: true,
          liveSupported: true,
          status: "auth_expired",
          plan: "Pro",
          windows: [],
          credits: null,
          stale: false,
          message: "Token expired - run claude to refresh",
          updatedAtMs: now,
        },
      ],
    };

    const fetchSnapshot = vi
      .fn<(force: boolean) => Promise<QuotaSnapshot_Serialize>>()
      .mockResolvedValueOnce(staleAgedSnap)
      .mockImplementationOnce(() => pendingOpenFetch)
      .mockResolvedValueOnce(expiredSnap);

    const ui = render(() => <QuotaStatusPill fetchSnapshot={fetchSnapshot} />);
    const pill = await ui.findByRole("button", { name: /5h 79%/i });
    expect(pill.className).not.toContain("amber");
    expect(pill.getAttribute("aria-label")).toBe(
      "Claude Code quota: 5h 79% used",
    );

    // Opening > 60s old snapshot triggers non-forced refresh; clicking Refresh queues force=true.
    fireEvent.click(pill);
    await vi.waitFor(() => {
      expect(fetchSnapshot).toHaveBeenCalledTimes(2);
      expect(fetchSnapshot).toHaveBeenLastCalledWith(false);
    });
    const refreshBtn = await screen.findByRole("button", {
      name: "Refresh AI quota",
    });
    fireEvent.click(refreshBtn);
    expect(fetchSnapshot).toHaveBeenCalledTimes(2);

    resolvePending(staleAgedSnap);
    await vi.waitFor(() => {
      expect(fetchSnapshot).toHaveBeenCalledTimes(3);
      expect(fetchSnapshot).toHaveBeenLastCalledWith(true);
    });

    const warnPill = await ui.findByRole("button", { name: "AI Quota" });
    expect(warnPill.className).toContain("amber");
    const expiredMsg = await screen.findByText(
      "Token expired - run claude to refresh",
    );
    expect(expiredMsg.className).toContain("amber");
  });

  it("polls every 5 minutes only while focused and performs focus catch-up once stale", async () => {
    vi.useFakeTimers();
    let focused = false;
    let visibility: DocumentVisibilityState = "visible";
    vi.spyOn(document, "hasFocus").mockImplementation(() => focused);
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => visibility,
    });

    const fetchSnapshot = vi
      .fn<(force: boolean) => Promise<QuotaSnapshot_Serialize>>()
      .mockImplementation(async () => makeSnapshot({ now: Date.now() }));

    render(() => <QuotaStatusPill fetchSnapshot={fetchSnapshot} />);

    // Mounted unfocused: must NOT fetch on mount or on 5-minute interval ticks.
    await Promise.resolve();
    expect(fetchSnapshot).toHaveBeenCalledTimes(0);
    await vi.advanceTimersByTimeAsync(QUOTA_POLL_MS * 2);
    expect(fetchSnapshot).toHaveBeenCalledTimes(0);

    // Gaining focus with no prior fetch triggers an immediate non-forced poll.
    focused = true;
    window.dispatchEvent(new Event("focus"));
    await vi.waitFor(() => {
      expect(fetchSnapshot).toHaveBeenCalledTimes(1);
    });
    expect(fetchSnapshot).toHaveBeenLastCalledWith(false);

    // Focused + hidden tab does NOT poll on interval.
    visibility = "hidden";
    await vi.advanceTimersByTimeAsync(QUOTA_POLL_MS);
    expect(fetchSnapshot).toHaveBeenCalledTimes(1);

    // Returning visible & focused after >= 5m triggers immediate catch-up poll.
    visibility = "visible";
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.waitFor(() => {
      expect(fetchSnapshot).toHaveBeenCalledTimes(2);
    });

    // Regular 5-minute interval fires while focused + visible.
    await vi.advanceTimersByTimeAsync(QUOTA_POLL_MS);
    await vi.waitFor(() => {
      expect(fetchSnapshot).toHaveBeenCalledTimes(3);
    });

    // Focusing again right after a fresh poll (< 5m) skips duplicate fetch.
    window.dispatchEvent(new Event("focus"));
    await Promise.resolve();
    expect(fetchSnapshot).toHaveBeenCalledTimes(3);
  });

  it("renders live Antigravity windows with agy icon and lets them win the status pill", async () => {
    setFocusState(true, "visible");
    const now = Date.now();
    const agySnap = makeSnapshot({ now, claude5h: 20, codex5h: 15 });
    agySnap.providers.splice(2, 0, {
      id: "agy",
      name: "Antigravity",
      detected: true,
      liveSupported: true,
      status: "ok",
      plan: null,
      windows: [
        {
          id: "gemini-5h",
          label: "Gemini 5h",
          usedPercent: 3.3,
          resetsAtMs: now + 4 * 3_600_000,
        },
        {
          id: "3p-weekly",
          label: "Claude/GPT 7d",
          usedPercent: 59.1,
          resetsAtMs: now + 5 * 86_400_000,
        },
      ],
      credits: null,
      stale: false,
      message: null,
      updatedAtMs: now,
    });

    const fetchSnapshot = vi
      .fn<(force: boolean) => Promise<QuotaSnapshot_Serialize>>()
      .mockResolvedValueOnce(agySnap);

    const ui = render(() => <QuotaStatusPill fetchSnapshot={fetchSnapshot} />);
    const pill = await ui.findByRole("button", { name: /Claude\/GPT 7d 59%/i });
    expect(pill.getAttribute("aria-label")).toBe(
      "Antigravity quota: Claude/GPT 7d 59% used",
    );
    expect(pill.querySelector('[data-agent="agy"]')).toBeTruthy();

    fireEvent.click(pill);
    expect(await screen.findByText("Antigravity")).toBeDefined();
    expect(await screen.findByText("Gemini 5h")).toBeDefined();
    expect(await screen.findByText("Claude/GPT 7d")).toBeDefined();
    expect(
      document.querySelectorAll('[data-agent="agy"]').length,
    ).toBeGreaterThanOrEqual(2);
  });

  it("renders live Cursor windows/credits and OpenCode local summary without OpenCode overriding the % chip", async () => {
    setFocusState(true, "visible");
    const now = Date.now();
    const mixedSnap = makeSnapshot({ now, claude5h: 12, codex5h: 10 });
    mixedSnap.providers.push(
      {
        id: "cursor",
        name: "Cursor",
        detected: true,
        liveSupported: true,
        status: "ok",
        plan: "Pro",
        windows: [
          {
            id: "plan",
            label: "Plan",
            usedPercent: 25,
            resetsAtMs: now + 7 * 86_400_000,
          },
          {
            id: "auto",
            label: "Auto",
            usedPercent: 8,
            resetsAtMs: now + 7 * 86_400_000,
          },
          {
            id: "api",
            label: "API",
            usedPercent: 12,
            resetsAtMs: now + 7 * 86_400_000,
          },
        ],
        credits: { used: 5, limit: 20, balance: null, unit: "USD" },
        stale: false,
        message: null,
        updatedAtMs: now,
      },
      {
        id: "opencode",
        name: "OpenCode",
        detected: true,
        liveSupported: true,
        status: "ok",
        plan: "Local",
        windows: [],
        credits: null,
        stale: false,
        message: "7d: 0 · All: 2.9M tokens (8 sessions)",
        updatedAtMs: now,
      },
    );

    const fetchSnapshot = vi
      .fn<(force: boolean) => Promise<QuotaSnapshot_Serialize>>()
      .mockResolvedValueOnce(mixedSnap);

    const ui = render(() => <QuotaStatusPill fetchSnapshot={fetchSnapshot} />);
    const pill = await ui.findByRole("button", { name: /Plan 25%/i });
    expect(pill.getAttribute("aria-label")).toBe("Cursor quota: Plan 25% used");
    expect(pill.querySelector('[data-agent="cursor"]')).toBeTruthy();

    fireEvent.click(pill);
    expect(await screen.findByText("Cursor")).toBeDefined();
    expect(await screen.findByText("Auto")).toBeDefined();
    expect(await screen.findByText("API")).toBeDefined();
    expect(await screen.findByText("Extra: 5.00 / 20.00 USD")).toBeDefined();
    expect(await screen.findByText("OpenCode")).toBeDefined();
    expect(await screen.findByText("Local")).toBeDefined();
    expect(
      await screen.findByText("7d: 0 · All: 2.9M tokens (8 sessions)"),
    ).toBeDefined();
    expect(document.querySelector('[data-agent="opencode"]')).toBeTruthy();
  });
});
