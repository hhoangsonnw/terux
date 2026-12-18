import {
  commands,
  type ProviderQuotaStatus,
  type QuotaSnapshot_Serialize,
} from "@/core/quotaBindings";
import { AgentBrandIcon } from "@/features/projects/AgentBrandIcon";
import { Icon } from "@/ui/Icon";
import { Popover } from "@/ui/Popover";
import { RefreshIcon } from "@hugeicons/core-free-icons";
import { createMemo, createSignal, For, onSettled, Show } from "solid-js";
import {
  formatCreditsLine,
  formatPercentValue,
  formatResetCountdown,
  formatUpdatedAge,
  normalizePercent,
  QUOTA_POLL_MS,
  type QuotaSeverity,
  quotaSeverity,
  resolveTriggerSeverity,
  selectTightestWindow,
  shouldPollOnFocus,
  shouldRefreshOnOpen,
} from "./quotaModel";

const TRIGGER_TONE: Record<QuotaSeverity, string> = {
  normal:
    "border-border/50 bg-accent/50 text-muted-foreground hover:bg-accent hover:text-foreground",
  warning:
    "border-amber-500/45 bg-amber-500/15 text-amber-700 hover:bg-amber-500/20 dark:text-amber-300",
  critical:
    "border-rose-500/45 bg-rose-500/15 text-rose-700 hover:bg-rose-500/20 dark:text-rose-300",
};

const BAR_TONE: Record<QuotaSeverity, string> = {
  normal: "bg-emerald-500",
  warning: "bg-amber-500",
  critical: "bg-rose-500",
};

const MESSAGE_TONE: Partial<Record<ProviderQuotaStatus, string>> = {
  error: "text-destructive",
  auth_expired: "text-amber-700 dark:text-amber-300",
  rate_limited: "text-amber-700 dark:text-amber-300",
};

export function QuotaStatusPill(props: {
  pollMs?: number;
  fetchSnapshot?: (force: boolean) => Promise<QuotaSnapshot_Serialize>;
}) {
  const pollMs = props.pollMs ?? QUOTA_POLL_MS;
  const [snapshot, setSnapshot] = createSignal<QuotaSnapshot_Serialize | null>(
    null,
  );
  const [loading, setLoading] = createSignal(false);
  const [forcing, setForcing] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [nowMs, setNowMs] = createSignal(Date.now());

  let disposed = false;
  let inFlight = false;
  let queuedForce = false;
  let lastFetchedAt: number | null = null;

  const isWindowActive = () =>
    document.visibilityState === "visible" && document.hasFocus();

  async function refresh(force: boolean) {
    if (disposed) return;
    if (inFlight) {
      if (force) {
        queuedForce = true;
        setForcing(true);
      }
      return;
    }
    inFlight = true;
    setLoading(true);
    if (force) setForcing(true);
    try {
      const fetchFn =
        props.fetchSnapshot ?? ((f: boolean) => commands.quotaSnapshot(f));
      const next = await fetchFn(force);
      if (disposed) return;
      const now = Date.now();
      lastFetchedAt =
        next.fetchedAtMs > 0 && next.fetchedAtMs <= now
          ? next.fetchedAtMs
          : now;
      setNowMs(now);
      setSnapshot(next);
      setError(null);
    } catch (cause) {
      if (!disposed) setError(String(cause));
    } finally {
      inFlight = false;
      if (!disposed && queuedForce) {
        queuedForce = false;
        void refresh(true);
      } else if (!disposed) {
        setLoading(false);
        setForcing(false);
      }
    }
  }

  onSettled(() => {
    const timer = setInterval(() => {
      if (!disposed && isWindowActive()) void refresh(false);
    }, pollMs);

    const onFocusOrVisibility = () => {
      if (
        isWindowActive() &&
        shouldPollOnFocus(lastFetchedAt, Date.now(), pollMs)
      ) {
        void refresh(false);
      }
    };
    window.addEventListener("focus", onFocusOrVisibility);
    document.addEventListener("visibilitychange", onFocusOrVisibility);

    if (!disposed && isWindowActive()) void refresh(false);

    return () => {
      disposed = true;
      queuedForce = false;
      clearInterval(timer);
      window.removeEventListener("focus", onFocusOrVisibility);
      document.removeEventListener("visibilitychange", onFocusOrVisibility);
    };
  });

  const detectedProviders = createMemo(() =>
    (snapshot()?.providers ?? []).filter((p) => p.detected),
  );
  const liveProviders = createMemo(() =>
    detectedProviders().filter((p) => p.liveSupported),
  );
  const otherProviders = createMemo(() =>
    detectedProviders().filter((p) => !p.liveSupported),
  );
  const tightest = createMemo(() => selectTightestWindow(snapshot()));
  const triggerTone = createMemo<QuotaSeverity>(() =>
    resolveTriggerSeverity(snapshot(), tightest()),
  );
  const triggerLabel = createMemo(() => {
    const t = tightest();
    if (!t) return "AI Quota";
    return `${t.providerName} quota: ${t.label} ${formatPercentValue(t.usedPercent)}% used${t.stale ? " (stale)" : ""}`;
  });

  return (
    <Show when={detectedProviders().length > 0}>
      <Popover
        label="AI quota"
        side="top"
        align="end"
        onOpen={() => {
          const now = Date.now();
          setNowMs(now);
          if (shouldRefreshOnOpen(snapshot(), now)) void refresh(false);
        }}
        class="w-80 p-3 text-xs [&_button]:cursor-pointer"
        trigger={({ id, open, toggle }) => (
          <button
            type="button"
            class={`terax-pill-in flex h-6 shrink-0 cursor-pointer items-center gap-1 rounded-full border px-2 text-[10.5px] font-medium tabular-nums transition-colors duration-200 ${TRIGGER_TONE[triggerTone()]}`}
            aria-label={triggerLabel()}
            aria-expanded={open() ? "true" : "false"}
            aria-controls={open() ? id : undefined}
            title={triggerLabel()}
            onClick={toggle}
          >
            <Show when={tightest()} fallback={<span>AI Quota</span>}>
              {(t) => (
                <>
                  <AgentBrandIcon agentId={t().providerId} size={12} />
                  <span>
                    {t().label} {formatPercentValue(t().usedPercent)}%
                  </span>
                </>
              )}
            </Show>
          </button>
        )}
      >
        {() => (
          <div class="flex flex-col gap-2.5">
            <div class="flex items-center justify-between gap-2">
              <div class="flex items-baseline gap-1.5">
                <span class="font-medium text-foreground">AI Quota</span>
                <Show
                  when={formatUpdatedAge(
                    snapshot()?.fetchedAtMs ?? null,
                    nowMs(),
                  )}
                >
                  {(age) => (
                    <span class="text-[10.5px] text-muted-foreground">
                      Updated {age()}
                    </span>
                  )}
                </Show>
              </div>
              <button
                type="button"
                aria-label="Refresh AI quota"
                class="flex items-center gap-1 rounded-md border border-border px-2 py-0.5 text-[10.5px] font-medium text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-60"
                disabled={forcing()}
                onClick={() => void refresh(true)}
              >
                <Icon
                  icon={RefreshIcon}
                  size={11}
                  strokeWidth={2}
                  class={loading() ? "animate-spin" : undefined}
                />
                <span>Refresh</span>
              </button>
            </div>

            <Show when={error()}>
              {(msg) => <p class="text-[11px] text-destructive">{msg()}</p>}
            </Show>

            <Show when={liveProviders().length > 0}>
              <div class="flex flex-col gap-2">
                <For each={liveProviders()}>
                  {(provider) => (
                    <div class="rounded-md border border-border/60 bg-muted/30 p-2">
                      <div class="mb-1.5 flex items-center justify-between gap-1.5">
                        <div class="flex items-center gap-1.5">
                          <AgentBrandIcon agentId={provider.id} size={13} />
                          <span class="font-medium text-foreground">
                            {provider.name}
                          </span>
                          <Show when={provider.plan}>
                            {(plan) => (
                              <span class="rounded bg-foreground/10 px-1 py-px text-[9.5px] font-medium text-foreground/80">
                                {plan()}
                              </span>
                            )}
                          </Show>
                        </div>
                        <Show when={provider.stale}>
                          <span class="rounded bg-amber-500/15 px-1 py-px text-[9.5px] font-medium text-amber-700 dark:text-amber-300">
                            Stale
                          </span>
                        </Show>
                      </div>

                      <Show when={provider.windows.length > 0}>
                        <div class="flex flex-col gap-1.5">
                          <For each={provider.windows}>
                            {(win) => {
                              const pct = () =>
                                normalizePercent(win.usedPercent);
                              const sev = () => quotaSeverity(pct());
                              const resetText = () =>
                                formatResetCountdown(win.resetsAtMs, nowMs());
                              return (
                                <div class="flex flex-col gap-0.5">
                                  <div class="flex items-center justify-between text-[10.5px]">
                                    <span class="text-foreground/85">
                                      {win.label}
                                      <Show when={resetText()}>
                                        {(reset) => (
                                          <span class="ml-1 text-muted-foreground">
                                            ({reset()})
                                          </span>
                                        )}
                                      </Show>
                                    </span>
                                    <span class="font-medium tabular-nums text-foreground">
                                      {formatPercentValue(pct())}%
                                    </span>
                                  </div>
                                  <div class="h-1.5 w-full overflow-hidden rounded-full bg-foreground/10">
                                    <div
                                      class={`h-full rounded-full ${BAR_TONE[sev()]}`}
                                      style={{
                                        width: `${Math.min(100, Math.max(0, pct()))}%`,
                                      }}
                                    />
                                  </div>
                                </div>
                              );
                            }}
                          </For>
                        </div>
                      </Show>

                      <Show when={formatCreditsLine(provider.credits)}>
                        {(line) => (
                          <div class="mt-1.5 text-[10.5px] text-muted-foreground">
                            {line()}
                          </div>
                        )}
                      </Show>

                      <Show
                        when={
                          provider.status !== "ok" ||
                          provider.windows.length === 0
                            ? provider.message
                            : null
                        }
                      >
                        {(msg) => (
                          <div
                            class={`mt-1 text-[10.5px] ${MESSAGE_TONE[provider.status] ?? "text-muted-foreground"}`}
                          >
                            {msg()}
                          </div>
                        )}
                      </Show>
                    </div>
                  )}
                </For>
              </div>
            </Show>

            <Show when={otherProviders().length > 0}>
              <div class="flex flex-col gap-1 border-t border-border/50 pt-2">
                <span class="text-[10px] font-medium uppercase tracking-wider text-muted-foreground">
                  Detected CLIs
                </span>
                <For each={otherProviders()}>
                  {(provider) => (
                    <div class="flex items-center justify-between gap-2 text-[11px]">
                      <div class="flex items-center gap-1.5 text-foreground/85">
                        <AgentBrandIcon agentId={provider.id} size={12} />
                        <span>{provider.name}</span>
                      </div>
                      <span class="text-[10.5px] text-muted-foreground">
                        {provider.message ?? "Detected · Usage N/A"}
                      </span>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        )}
      </Popover>
    </Show>
  );
}

export default QuotaStatusPill;
