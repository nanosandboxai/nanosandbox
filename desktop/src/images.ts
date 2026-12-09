// Pure helpers for the Images view (sketch screen 5, upper half).
import type { ImagePullEvent } from "./ipc/bindings/ImagePullEvent";
import type { ImageRow } from "./ipc/bindings/ImageRow";
import { size } from "./drawer";

/** The head's subtitle: `7 cached · 6.4 GB`. */
export function imageSummary(rows: readonly ImageRow[]): string {
  return `${rows.length} cached · ${size(rows.reduce((n, r) => n + r.size_bytes, 0))}`;
}

/**
 * The Used by column: `1 sandbox`, `3 sandboxes`, or null (shown muted as
 * `unused`). When the runtime could not tell every sandbox's image
 * (`used_by_unknown`): `unknown`, or `2 sandboxes + unknown`.
 */
export function usedByLabel(row: ImageRow): string | null {
  const n = row.used_by.length;
  const known = n === 0 ? null : n === 1 ? "1 sandbox" : `${n} sandboxes`;
  if (!row.used_by_unknown) return known;
  return known ? `${known} + unknown` : "unknown";
}

/** The Used by cell's tooltip when usage is unknown. */
export const USED_BY_UNKNOWN_TITLE =
  "A sandbox directory has no readable config yet (a create in progress), so which images it uses is unknown; removal is refused until it is readable";

/** The Pulled column: `just now`, `5h ago`, `2d ago`, `1w ago`; unknown → `—`. */
export function pulledAgo(ms: number, now: number): string {
  if (ms <= 0) return "—";
  const s = Math.max(0, Math.floor((now - ms) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)}h ago`;
  const d = Math.floor(s / 86_400);
  if (d < 7) return `${d}d ago`;
  return `${Math.floor(d / 7)}w ago`;
}

/** Images no sandbox uses (what Prune unused removes); unknown usage is not unused. */
export function unusedImages(rows: readonly ImageRow[]): ImageRow[] {
  return rows.filter((r) => r.used_by.length === 0 && !r.used_by_unknown);
}

/** A pull's progress, summed over its layers. */
export interface PullState {
  reference: string;
  layers: Record<string, { current: number; total: number; done: boolean }>;
  /** Set once the pull ended. */
  ended: boolean;
  error: string | null;
  cancelled: boolean;
}

export function newPull(reference: string): PullState {
  return { reference, layers: {}, ended: false, error: null, cancelled: false };
}

/** Fold one channel event into `s` (returns a new object). */
export function applyPullEvent(s: PullState, ev: ImagePullEvent): PullState {
  if (ev.kind === "Progress") {
    return { ...s, layers: { ...s.layers, [ev.layer]: { current: ev.current, total: ev.total, done: ev.done } } };
  }
  return { ...s, ended: true, error: ev.error, cancelled: ev.cancelled };
}

/** `{ done, layers, current, total }` over every layer seen so far. */
export function pullTotals(s: PullState): { done: number; layers: number; current: number; total: number } {
  const ls = Object.values(s.layers);
  return {
    done: ls.filter((l) => l.done).length,
    layers: ls.length,
    current: ls.reduce((n, l) => n + l.current, 0),
    total: ls.reduce((n, l) => n + Math.max(l.total, l.current), 0)
  };
}

/** A reference the runtime can parse (non-empty, no whitespace). */
export function validReference(ref: string): boolean {
  return ref.trim().length > 0 && !/\s/.test(ref.trim());
}

/** Why `ref` cannot be pulled ("" when it can): empty, or has spaces. */
export function referenceError(ref: string): string {
  const r = ref.trim();
  if (r === "") return "Type an image reference";
  if (/\s/.test(r)) return "An image reference has no spaces";
  return "";
}

/** The pull's progress line: `Pulling alpine:3.20 · 1/2 layers · 15 MB / 20 MB`. */
export function pullLine(p: PullState): string {
  const t = pullTotals(p);
  const layers = t.layers > 0 ? ` · ${t.done}/${t.layers} layers` : "";
  const bytes = t.total > 0 ? ` · ${size(t.current)} / ${size(t.total)}` : "";
  return `Pulling ${p.reference}${layers}${bytes}`;
}

/** The pull's percent done, or undefined while the total is unknown (indeterminate). */
export function pullPercent(p: PullState): number | undefined {
  const t = pullTotals(p);
  return t.total > 0 ? Math.min(100, Math.round((100 * t.current) / t.total)) : undefined;
}
