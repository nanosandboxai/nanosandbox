// Pure helpers for the Sandboxes view (no DOM, no IPC).
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import type { SandboxesPatch } from "./ipc/bindings/SandboxesPatch";

export type SandboxFilter = "all" | "running" | "stopped" | "agents";

export const FILTERS: readonly { key: SandboxFilter; label: string }[] = [
  { key: "all", label: "All" },
  { key: "running", label: "Running" },
  { key: "stopped", label: "Stopped" },
  { key: "agents", label: "Agents" }
];

/** Apply a backend patch: upserts replace by name, removals drop; sorted by name. */
export function applyPatch(rows: readonly SandboxRow[], patch: SandboxesPatch): SandboxRow[] {
  const byName = new Map(rows.map((r) => [r.name, r] as const));
  for (const name of patch.removed) byName.delete(name);
  for (const row of patch.upserted) byName.set(row.name, row);
  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
}

/** Stopped for the filter and prune: the sandbox is not running any more. */
export function isStopped(row: SandboxRow): boolean {
  return row.state === "stopped" || row.state === "error";
}

type Named = Pick<SandboxRow, "name" | "state">;

/** The states of an action under way (activity.rs), as a sentence says them. */
const UNDER_WAY: Partial<Record<SandboxRow["state"], string>> = {
  pausing: "is being paused",
  resuming: "is being resumed",
  stopping: "is stopping",
  restarting: "is restarting",
  removing: "is being removed"
};

/** Why every control of `row` is off while the app acts on it ("web is stopping"); null when it does not. */
export function busyReason(row: Named): string | null {
  const what = UNDER_WAY[row.state];
  return what ? `${row.name} ${what}` : null;
}

/** Its VM is up (running, paused, or being acted on): the Running filter keeps it. */
export function isUp(row: Pick<SandboxRow, "state">): boolean {
  return row.state !== "starting" && row.state !== "stopped" && row.state !== "error" && row.state !== "removing";
}

/** What can be asked of a sandbox; `guest`: anything its guest answers (terminal input, files, uploads). */
export type Control = "open" | "guest" | "pause" | "resume" | "restart" | "stop" | "kill" | "remove";

/**
 * Why `control` is off in the state the core sent for `row` (its tooltip),
 * or null when it can be asked for: the one rule the table, the drawer, the
 * Workspace's pane and panel and the palette share. A stop or restart past
 * its grace (`overdue`) takes a Kill again.
 */
export function blocked(control: Control, row: Pick<SandboxRow, "name" | "state" | "overdue">): string | null {
  const busy = busyReason(row);
  if (busy) return row.overdue && control === "kill" ? null : busy;
  const { name } = row;
  switch (row.state) {
    case "running":
      return control === "resume" ? `${name} is not paused` : null;
    case "starting":
      return control === "open" || control === "stop" || control === "kill" || control === "remove" ? null : `${name} is starting`;
    case "paused":
      return control === "open" || control === "guest" ? `${name} is paused. Resume it first` : control === "pause" ? `${name} is already paused` : null;
    default:
      return control === "restart" || control === "remove" ? null : `${name} is not running`;
  }
}

export function runningCount(rows: readonly SandboxRow[]): number {
  // One being paused still runs; a paused, stopping or restarting one does not.
  return rows.filter((r) => r.state === "running" || r.state === "pausing").length;
}

export function startingCount(rows: readonly SandboxRow[]): number {
  return rows.filter((r) => r.state === "starting").length;
}

function matchesQuery(row: SandboxRow, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const hay = [row.name, row.image, row.agent ?? "", row.model ?? "", row.project ?? "", row.branch ?? ""];
  for (const [k, v] of Object.entries(row.labels)) hay.push(k, v, `${k}=${v}`);
  return hay.some((h) => h.toLowerCase().includes(q));
}

export function filterRows(rows: readonly SandboxRow[], filter: SandboxFilter, query: string): SandboxRow[] {
  return rows.filter((r) => {
    if (filter === "running" && !isUp(r)) return false;
    if (filter === "stopped" && !isStopped(r)) return false;
    if (filter === "agents" && r.agent === null) return false;
    return matchesQuery(r, query);
  });
}
