import type {
  QuotaCredits_Serialize,
  QuotaSnapshot_Serialize,
} from "@/core/quotaBindings";

export const QUOTA_POLL_MS = 5 * 60 * 1000;
export const QUOTA_OPEN_CACHE_MS = 60_000;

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

export function formatPercentValue(raw: number | null | undefined): number {
  return Math.floor(normalizePercent(raw));
}

export function quotaSeverity(percent: number): QuotaSeverity {
  if (percent >= 95) return "critical";
  if (percent >= 80) return "warning";
  return "normal";
}

export function resolveTriggerSeverity(
  snapshot: QuotaSnapshot_Serialize | null,
  tightest: TightestWindow | null,
): QuotaSeverity {
  const base = tightest ? quotaSeverity(tightest.usedPercent) : "normal";
  if (
    base === "normal" &&
    snapshot?.providers.some(
      (p) =>
        p.detected &&
        p.liveSupported &&
        (p.status === "auth_expired" || p.status === "rate_limited"),
    )
  ) {
    return "warning";
  }
  return base;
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
  const used =
    typeof credits.used === "number" && Number.isFinite(credits.used)
      ? credits.used
      : null;
  const limit =
    typeof credits.limit === "number" && Number.isFinite(credits.limit)
      ? credits.limit
      : null;
  const balance =
    typeof credits.balance === "number" && Number.isFinite(credits.balance)
      ? credits.balance
      : null;
  if (used !== null && limit !== null) {
    return `Extra: ${used.toFixed(2)} / ${limit.toFixed(2)} ${credits.unit}`;
  }
  if (used !== null) {
    return `Extra: ${used.toFixed(2)} ${credits.unit}`;
  }
  if (balance !== null) {
    return `Credits: ${balance.toFixed(2)} ${credits.unit}`;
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

export function shouldRefreshOnOpen(
  snapshot: QuotaSnapshot_Serialize | null,
  nowMs = Date.now(),
): boolean {
  if (!snapshot) return true;
  if (
    snapshot.providers.some(
      (p) => p.detected && p.liveSupported && p.status === "error",
    )
  ) {
    return true;
  }
  return (
    snapshot.fetchedAtMs > nowMs ||
    nowMs - snapshot.fetchedAtMs >= QUOTA_OPEN_CACHE_MS
  );
}
