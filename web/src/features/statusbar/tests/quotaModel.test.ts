import type {
  ProviderQuota_Serialize,
  QuotaCredits_Serialize,
  QuotaSnapshot_Serialize,
} from "@/core/quotaBindings";
import {
  formatCreditsLine,
  formatPercentValue,
  formatResetCountdown,
  formatUpdatedAge,
  normalizePercent,
  QUOTA_OPEN_CACHE_MS,
  QUOTA_POLL_MS,
  quotaSeverity,
  resolveTriggerSeverity,
  selectTightestWindow,
  shouldPollOnFocus,
  shouldRefreshOnOpen,
} from "@/features/statusbar/quotaModel";
import { describe, expect, it } from "vitest";

function makeProvider(
  partial: Partial<ProviderQuota_Serialize> & { id: string; name: string },
): ProviderQuota_Serialize {
  return {
    id: partial.id,
    name: partial.name,
    detected: partial.detected ?? true,
    liveSupported: partial.liveSupported ?? true,
    status: partial.status ?? "ok",
    plan: partial.plan ?? null,
    windows: partial.windows ?? [],
    credits: partial.credits ?? null,
    stale: partial.stale ?? false,
    message: partial.message ?? null,
    updatedAtMs: partial.updatedAtMs ?? null,
  };
}

describe("quotaModel", () => {
  it("normalizes percentages and classifies severity thresholds at 80 and 95", () => {
    expect(normalizePercent(null)).toBe(0);
    expect(normalizePercent(Number.NaN)).toBe(0);
    expect(normalizePercent(-4)).toBe(0);
    expect(normalizePercent(42.5)).toBe(42.5);
    expect(normalizePercent(1200)).toBe(999);

    expect(quotaSeverity(0)).toBe("normal");
    expect(quotaSeverity(79.9)).toBe("normal");
    expect(quotaSeverity(80)).toBe("warning");
    expect(quotaSeverity(94.9)).toBe("warning");
    expect(quotaSeverity(95)).toBe("critical");
    expect(quotaSeverity(100)).toBe("critical");

    expect(formatPercentValue(79.6)).toBe(79);
    expect(formatPercentValue(80)).toBe(80);
    expect(formatPercentValue(94.6)).toBe(94);
    expect(formatPercentValue(95)).toBe(95);
    expect(formatPercentValue(99.6)).toBe(99);
    expect(formatPercentValue(100)).toBe(100);
  });

  it("picks the tightest live window, breaks ties by earliest reset, and ignores undetected/non-live providers", () => {
    const now = 1_800_000_000_000;
    const snap: QuotaSnapshot_Serialize = {
      fetchedAtMs: now,
      providers: [
        makeProvider({
          id: "claude",
          name: "Claude Code",
          windows: [
            {
              id: "five_hour",
              label: "5h",
              usedPercent: 80,
              resetsAtMs: now + 7_200_000,
            },
            {
              id: "seven_day",
              label: "7d",
              usedPercent: null,
              resetsAtMs: now + 86_400_000,
            },
          ],
        }),
        makeProvider({
          id: "codex",
          name: "Codex",
          windows: [
            {
              id: "primary",
              label: "5h",
              usedPercent: 80,
              resetsAtMs: now + 3_600_000,
            },
          ],
        }),
        makeProvider({
          id: "hidden",
          name: "Hidden",
          detected: false,
          windows: [{ id: "w", label: "5h", usedPercent: 99, resetsAtMs: now }],
        }),
        makeProvider({
          id: "gemini",
          name: "Gemini",
          liveSupported: false,
          status: "detected_no_api",
          windows: [
            { id: "w", label: "5h", usedPercent: 100, resetsAtMs: now },
          ],
        }),
      ],
    };

    expect(selectTightestWindow(null)).toBeNull();
    expect(selectTightestWindow(snap)).toEqual({
      providerId: "codex",
      providerName: "Codex",
      windowId: "primary",
      label: "5h",
      usedPercent: 80,
      resetsAtMs: now + 3_600_000,
      stale: false,
    });
  });

  it("formats reset countdowns, update ages, credits lines, and focus catch-up rules", () => {
    const now = 1_800_000_000_000;
    expect(formatResetCountdown(null, now)).toBeNull();
    expect(formatResetCountdown(now + 30_000, now)).toBe("resets soon");
    expect(formatResetCountdown(now + 25 * 60_000, now)).toBe("resets in 25m");
    expect(formatResetCountdown(now + 2 * 3_600_000, now)).toBe("resets in 2h");
    expect(formatResetCountdown(now + 2 * 3_600_000 + 14 * 60_000, now)).toBe(
      "resets in 2h 14m",
    );
    expect(
      formatResetCountdown(now + 4 * 86_400_000 + 6 * 3_600_000, now),
    ).toBe("resets in 4d 6h");

    expect(formatUpdatedAge(null, now)).toBeNull();
    expect(formatUpdatedAge(now - 20_000, now)).toBe("just now");
    expect(formatUpdatedAge(now - 4 * 60_000, now)).toBe("4m ago");
    expect(formatUpdatedAge(now - 2 * 3_600_000, now)).toBe("2h ago");

    const extra: QuotaCredits_Serialize = {
      used: 12.5,
      limit: 50,
      balance: null,
      unit: "credits",
    };
    const extraUnlimited: QuotaCredits_Serialize = {
      used: 12.5,
      limit: null,
      balance: null,
      unit: "credits",
    };
    const balance: QuotaCredits_Serialize = {
      used: null,
      limit: null,
      balance: 14.25,
      unit: "credits",
    };
    expect(formatCreditsLine(null)).toBeNull();
    expect(formatCreditsLine(extra)).toBe("Extra: 12.50 / 50.00 credits");
    expect(formatCreditsLine(extraUnlimited)).toBe("Extra: 12.50 credits");
    expect(formatCreditsLine(balance)).toBe("Credits: 14.25 credits");

    expect(shouldPollOnFocus(null, now)).toBe(true);
    expect(shouldPollOnFocus(now - QUOTA_POLL_MS + 1, now)).toBe(false);
    expect(shouldPollOnFocus(now - QUOTA_POLL_MS, now)).toBe(true);

    const freshOkSnap: QuotaSnapshot_Serialize = {
      fetchedAtMs: now - (QUOTA_OPEN_CACHE_MS - 1),
      providers: [makeProvider({ id: "claude", name: "Claude Code" })],
    };
    const freshErrSnap: QuotaSnapshot_Serialize = {
      fetchedAtMs: now - 1000,
      providers: [
        makeProvider({ id: "claude", name: "Claude Code", status: "error" }),
      ],
    };
    const staleOkSnap: QuotaSnapshot_Serialize = {
      fetchedAtMs: now - QUOTA_OPEN_CACHE_MS,
      providers: [makeProvider({ id: "claude", name: "Claude Code" })],
    };
    expect(shouldRefreshOnOpen(null, now)).toBe(true);
    expect(shouldRefreshOnOpen(freshOkSnap, now)).toBe(false);
    expect(shouldRefreshOnOpen(freshErrSnap, now)).toBe(true);
    expect(shouldRefreshOnOpen(staleOkSnap, now)).toBe(true);

    expect(resolveTriggerSeverity(freshOkSnap, null)).toBe("normal");
    expect(
      resolveTriggerSeverity(
        {
          fetchedAtMs: now,
          providers: [
            makeProvider({
              id: "claude",
              name: "Claude Code",
              status: "auth_expired",
            }),
          ],
        },
        null,
      ),
    ).toBe("warning");
    expect(
      resolveTriggerSeverity(
        {
          fetchedAtMs: now,
          providers: [
            makeProvider({
              id: "claude",
              name: "Claude Code",
              status: "rate_limited",
            }),
          ],
        },
        {
          providerId: "codex",
          providerName: "Codex",
          windowId: "primary",
          label: "5h",
          usedPercent: 96,
          resetsAtMs: now,
          stale: false,
        },
      ),
    ).toBe("critical");
  });
});
