import type {
  QuotaCredits_Serialize,
  QuotaSnapshot_Serialize,
} from "@/core/quotaBindings";

export const QUOTA_POLL_MS = 5 * 60 * 1000;

export type QuotaSeverity = "normal" | "warning" | "critical";

export type TightestWindow = {
  providerId: string;
  providerName: string;
  windowId: string;
  label: string;
  usedPercent: number;
  resetsAtMs: number | null;
  stale: boolean;
};

export function normalizePercent(raw: number | null | undefined): number {
  if (typeof raw !== "number" || !Number.isFinite(raw) || raw <= 0) return 0;
  return Math.min(raw, 999);
}

export function quotaSeverity(percent: number): QuotaSeverity {
  if (percent >= 95) return "critical";
  if (percent >= 80) return "warning";
  return "normal";
}

export function selectTightestWindow(
  snapshot: QuotaSnapshot_Serialize | null,
): TightestWindow | null {
  if (!snapshot) return null;
  let best: TightestWindow | null = null;
  for (const provider of snapshot.providers) {
    if (!provider.detected || !provider.liveSupported) continue;
    for (const win of provider.windows) {
      const usedPercent = normalizePercent(win.usedPercent);
      const resetsAtMs = win.resetsAtMs ?? null;
      if (!best) {
        best = {
          providerId: provider.id,
          providerName: provider.name,
          windowId: win.id,
          label: win.label,
          usedPercent,
          resetsAtMs,
          stale: provider.stale,
        };
        continue;
      }
      if (usedPercent > best.usedPercent) {
        best = {
          providerId: provider.id,
          providerName: provider.name,
          windowId: win.id,
          label: win.label,
          usedPercent,
          resetsAtMs,
          stale: provider.stale,
        };
      } else if (usedPercent === best.usedPercent && resetsAtMs !== null) {
        if (best.resetsAtMs === null || resetsAtMs < best.resetsAtMs) {
          best = {
            providerId: provider.id,
            providerName: provider.name,
            windowId: win.id,
            label: win.label,
            usedPercent,
            resetsAtMs,
            stale: provider.stale,
          };
        }
      }
    }
  }
  return best;
}

export function formatResetCountdown(
  resetsAtMs: number | null,
  nowMs = Date.now(),
): string | null {
  if (resetsAtMs === null) return null;
  const deltaMs = resetsAtMs - nowMs;
  if (deltaMs <= 60_000) return "resets soon";
  if (deltaMs < 3_600_000) {
    return `resets in ${Math.ceil(deltaMs / 60_000)}m`;
  }
  if (deltaMs < 86_400_000) {
    const h = Math.floor(deltaMs / 3_600_000);
    const m = Math.floor((deltaMs % 3_600_000) / 60_000);
    return m > 0 ? `resets in ${h}h ${m}m` : `resets in ${h}h`;
  }
  const d = Math.floor(deltaMs / 86_400_000);
  const h = Math.floor((deltaMs % 86_400_000) / 3_600_000);
  return h > 0 ? `resets in ${d}d ${h}h` : `resets in ${d}d`;
}

export function formatUpdatedAge(
  fetchedAtMs: number | null,
  nowMs = Date.now(),
): string | null {
  if (fetchedAtMs === null) return null;
  const delta = Math.max(0, nowMs - fetchedAtMs);
  if (delta < 60_000) return "just now";
  if (delta < 3_600_000) return `${Math.floor(delta / 60_000)}m ago`;
  return `${Math.floor(delta / 3_600_000)}h ago`;
}

export function formatCreditsLine(
  credits: QuotaCredits_Serialize | null,
): string | null {
  if (!credits) return null;
  if (credits.used !== null && credits.limit !== null) {
    return `Extra: ${credits.used.toFixed(2)} / ${credits.limit.toFixed(2)} ${credits.unit}`;
  }
  if (credits.balance !== null) {
    return `Credits: ${credits.balance.toFixed(2)} ${credits.unit}`;
  }
  return null;
}

export function shouldPollOnFocus(
  lastFetchedAtMs: number | null,
  nowMs = Date.now(),
  pollMs = QUOTA_POLL_MS,
): boolean {
  return lastFetchedAtMs === null || nowMs - lastFetchedAtMs >= pollMs;
}
