// Bulk delete on the Sandboxes, Images, Volumes, Secrets, Environment and Skills pages: the
// selection rules, the sequential remove loop over the existing single-item
// IPC commands (no protocol verb of its own) and the one result notification.
import { errorText } from "./errors";
import { toApiError } from "./ipc/client";
import type { NotifyOptions } from "./notices";

/** A noun in both numbers: ["sandbox", "sandboxes"]. */
export type Noun = readonly [one: string, many: string];

/** "1 sandbox", "3 sandboxes". */
export function count(n: number, noun: Noun): string {
  return `${n} ${n === 1 ? noun[0] : noun[1]}`;
}

/** "a", "a and b", "a, b and c". */
export function listNames(names: readonly string[]): string {
  if (names.length <= 1) return names.join("");
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/** How many names a confirm lists before "and N more". */
export const SHOWN = 5;

/** The first {@link SHOWN} names, then "and N more" (the result notification lists them all). */
export function shortList(names: readonly string[]): string {
  if (names.length <= SHOWN) return listNames(names);
  return `${names.slice(0, SHOWN).join(", ")} and ${names.length - SHOWN} more`;
}

/** The header checkbox: no row, some rows or every row of `ids` selected. */
export type SelectAll = "none" | "some" | "all";

export function selectAllState(ids: readonly string[], selected: readonly string[]): SelectAll {
  const n = ids.filter((id) => selected.includes(id)).length;
  if (n === 0) return "none";
  return n === ids.length ? "all" : "some";
}

/** `selected` with `id` added or taken out. */
export function toggleId(selected: readonly string[], id: string): string[] {
  return selected.includes(id) ? selected.filter((s) => s !== id) : [...selected, id];
}

/** `selected` without the ids no longer shown (removed, or filtered out); the same array when nothing went. */
export function keepShown(selected: string[], ids: readonly string[]): string[] {
  const next = selected.filter((id) => ids.includes(id));
  return next.length === selected.length ? selected : next;
}

/** One selected row: what it is called, and why it is left alone (null: it is removed). */
export interface BulkTarget<T> {
  label: string;
  item: T;
  skip: string | null;
}

export interface BulkFailure {
  label: string;
  error: unknown;
}

export interface BulkReport {
  removed: string[];
  failed: BulkFailure[];
  skipped: { label: string; reason: string }[];
}

/** The targets that will be removed (not skipped). */
export function removable<T>(targets: readonly BulkTarget<T>[]): BulkTarget<T>[] {
  return targets.filter((t) => t.skip === null);
}

/**
 * Remove every target that is not skipped, one after another: a failure is
 * recorded and the next one still goes (never stops at the first).
 */
export async function runBulk<T>(
  targets: readonly BulkTarget<T>[],
  remove: (item: T) => Promise<void>,
  progress?: (text: string) => void
): Promise<BulkReport> {
  const report: BulkReport = { removed: [], failed: [], skipped: [] };
  const total = removable(targets).length;
  let n = 0;
  for (const t of targets) {
    if (t.skip !== null) {
      report.skipped.push({ label: t.label, reason: t.skip });
      continue;
    }
    n++;
    progress?.(`Removing ${t.label} (${n} of ${total})…`);
    try {
      await remove(t.item);
      report.removed.push(t.label);
    } catch (error) {
      report.failed.push({ label: t.label, error });
    }
  }
  return report;
}

/**
 * "Skipped: a (used by web), b (mounted in pg-test)." ("" when nothing was
 * skipped); `short` lists the first {@link SHOWN} (for a confirm).
 */
export function skippedLine(skipped: BulkReport["skipped"], short = false): string {
  if (skipped.length === 0) return "";
  const items = skipped.map((s) => `${s.label} (${s.reason})`);
  return `Skipped: ${short ? shortList(items) : items.join(", ")}.`;
}

/**
 * The one notification for a bulk delete: "3 sandboxes removed, 1 failed"
 * with each failure ("web: <plain reason>") and each skipped row in the
 * detail, the raw errors for Copy details. Success when nothing failed,
 * a warning when some did, an error when none was removed.
 */
export function bulkNotice(report: BulkReport, noun: Noun, source: string): NotifyOptions {
  const { removed, failed, skipped } = report;
  const parts: string[] = [];
  // The confirm named only the first few: the result names them all.
  if (removed.length > SHOWN) parts.push(`Removed: ${removed.join(", ")}.`);
  if (failed.length > 0) parts.push(`${failed.map((f) => `${f.label}: ${errorText(f.error)}`).join(" ")}`);
  const skip = skippedLine(skipped);
  if (skip !== "") parts.push(skip);
  const detail = parts.length > 0 ? parts.join(" ") : undefined;
  const raw =
    failed.length > 0
      ? failed
          .map((f) => {
            const e = toApiError(f.error);
            return `${f.label}: ${e.code}: ${e.message}`;
          })
          .join("\n")
      : undefined;
  if (failed.length === 0) {
    return { tone: "success", title: `${count(removed.length, noun)} removed${skipped.length > 0 ? `, ${skipped.length} skipped` : ""}`, detail, source };
  }
  if (removed.length === 0) {
    return { tone: "error", title: `Could not remove ${count(failed.length, noun)}`, detail, raw, source };
  }
  return { tone: "warning", title: `${count(removed.length, noun)} removed, ${failed.length} failed`, detail, raw, source };
}

/** The notification when every selected row is skipped: nothing is asked, nothing removed. */
export function nothingNotice(skipped: BulkReport["skipped"], noun: Noun, source: string): NotifyOptions {
  return { tone: "info", title: `No ${noun[1]} to delete`, detail: skippedLine(skipped), source };
}
