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

/**
 * The runtime's canonical form of an image reference (mirrors
 * `ImageRef::parse` + `full_ref` in `runtime/crates/runtime/src/image.rs`):
 * `alpine:3.19` → `docker.io/library/alpine:3.19`, `bitnami/redis` →
 * `docker.io/bitnami/redis:latest`, `ghcr.io/a/b` → `ghcr.io/a/b:latest`,
 * a digest kept as `@sha256:…`. Matches a pull to its table row.
 */
export function normalizeReference(reference: string): string {
  let ref = reference.trim();
  const first = ref.split(":")[0];
  if (!first.includes("/") && !first.includes(".") && !ref.startsWith("localhost")) ref = `library/${ref}`;
  const head = ref.split("/")[0];
  const hasRegistry = ref.includes("/") && (head.includes(".") || head.includes(":") || head === "localhost");
  const registry = hasRegistry ? head : "docker.io";
  const rest = hasRegistry ? ref.slice(head.length + 1) : ref;
  const at = rest.indexOf("@");
  if (at >= 0) return `${registry}/${rest.slice(0, at).split(":")[0]}@${rest.slice(at + 1)}`;
  const colon = rest.indexOf(":");
  return colon >= 0 ? `${registry}/${rest}` : `${registry}/${rest}:latest`;
}

/**
 * The Image and Tag columns of `reference` (mirrors the core's
 * `split_reference`): Docker Hub names without `docker.io/(library/)`.
 */
export function splitReference(reference: string): { name: string; tag: string } {
  const full = normalizeReference(reference);
  const at = full.indexOf("@");
  let repo: string;
  let tag: string;
  if (at >= 0) {
    repo = full.slice(0, at);
    tag = full.slice(at + 1);
  } else {
    const slash = full.lastIndexOf("/") + 1;
    const colon = full.slice(slash).lastIndexOf(":");
    repo = colon >= 0 ? full.slice(0, slash + colon) : full;
    tag = colon >= 0 ? full.slice(slash + colon + 1) : "latest";
  }
  const name = repo.startsWith("docker.io/library/") ? repo.slice(18) : repo.startsWith("docker.io/") ? repo.slice(10) : repo;
  return { name, tag };
}

/** The short status in a pulling row: `Resolving`, `Pulling 45 / 120 MB`, `Extracting`. */
export function pullStatus(p: PullState): string {
  const t = pullTotals(p);
  if (t.layers === 0) return "Resolving";
  if (t.done === t.layers) return "Extracting";
  if (t.total === 0) return "Pulling";
  const [cur, tot] = [size(t.current), size(t.total)];
  const [cn, cu] = cur.split(" ");
  const [, tu] = tot.split(" ");
  // One unit when both share it: `45 / 120 MB`, else `900 MB / 1.2 GB`.
  return cu === tu ? `Pulling ${cn} / ${tot}` : `Pulling ${cur} / ${tot}`;
}
