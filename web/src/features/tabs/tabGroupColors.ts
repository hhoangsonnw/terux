export const MAX_TAB_GROUP_SIZE = 12;

const DOT_COLORS = [
  "bg-sky-400",
  "bg-emerald-400",
  "bg-amber-400",
  "bg-purple-400",
  "bg-rose-400",
  "bg-cyan-400",
  "bg-orange-400",
  "bg-indigo-400",
] as const;

const PILL_STYLES = [
  "border-sky-500/35 bg-sky-500/10",
  "border-emerald-500/35 bg-emerald-500/10",
  "border-amber-500/35 bg-amber-500/10",
  "border-purple-500/35 bg-purple-500/10",
  "border-rose-500/35 bg-rose-500/10",
  "border-cyan-500/35 bg-cyan-500/10",
  "border-orange-500/35 bg-orange-500/10",
  "border-indigo-500/35 bg-indigo-500/10",
] as const;

const RING_STYLES = [
  "border-sky-500/60",
  "border-emerald-500/60",
  "border-amber-500/60",
  "border-purple-500/60",
  "border-rose-500/60",
  "border-cyan-500/60",
  "border-orange-500/60",
  "border-indigo-500/60",
] as const;

function groupColorIndex(color: number | null | undefined): number {
  if (typeof color !== "number" || !Number.isFinite(color)) return 0;
  return Math.abs(Math.trunc(color)) % DOT_COLORS.length;
}

export function groupDotClass(color: number | null | undefined): string {
  return DOT_COLORS[groupColorIndex(color)];
}

export function groupPillClass(color: number | null | undefined): string {
  return PILL_STYLES[groupColorIndex(color)];
}

export function groupRingClass(color: number | null | undefined): string {
  return RING_STYLES[groupColorIndex(color)];
}
