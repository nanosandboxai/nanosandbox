// Pure helpers for the Sandboxes view (no DOM, no IPC).
import type { Confirm } from "./components/confirm-dialog";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import type { SandboxList } from "./ipc/bindings/SandboxList";
import type { SandboxesPatch } from "./ipc/bindings/SandboxesPatch";

export type SandboxFilter = "all" | "running" | "stopped" | "agents";

export const FILTERS: readonly { key: SandboxFilter; label: string }[] = [
  { key: "all", label: "All" },
  { key: "running", label: "Running" },
  { key: "stopped", label: "Stopped" },
  { key: "agents", label: "Agents" }
];

/** Apply a backend patch: upserts replace by name, removals drop; sorted by name. */
export function applyPatch(rows: readonly SandboxRow[], patch: Pick<SandboxesPatch, "upserted" | "removed">): SandboxRow[] {
  const byName = new Map(rows.map((r) => [r.name, r] as const));
  for (const name of patch.removed) byName.delete(name);
  for (const row of patch.upserted) byName.set(row.name, row);
  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * The rows as the core last sent them. A list's answer and the patches take
 * different ways here, so either may overtake the other: a patch counts
 * only over an older revision, and a list keeps the patches newer than it.
 */
export class RowFeed {
  rows: SandboxRow[] = [];
  private revision = 0;
  /** The newest list taken: the patches after it say nothing about an older one. */
  private listed = 0;
  /** Lists asked for and not answered yet. */
  private loading = 0;
  /** The patches that arrived meanwhile. */
  private held: SandboxesPatch[] = [];

  patch(p: SandboxesPatch): void {
    if (this.loading > 0) this.held.push(p);
    if (p.revision <= this.revision) return;
    this.revision = p.revision;
    this.rows = applyPatch(this.rows, p);
  }

  /** Ask for the list and take its answer (an older one changes nothing). */
  async load(ask: () => Promise<SandboxList>): Promise<void> {
    this.loading++;
    try {
      const list = await ask();
      if (list.revision < this.listed) return;
      const newer = this.held.filter((p) => p.revision > list.revision).sort((a, b) => a.revision - b.revision);
      const revision = newer.at(-1)?.revision ?? list.revision;
      if (revision < this.revision) return;
      this.listed = list.revision;
      this.revision = revision;
      this.rows = newer.reduce(applyPatch, list.rows);
    } finally {
      this.loading--;
      if (this.loading === 0) this.held = [];
    }
  }
}

/** Stopped for the filter and prune: the sandbox is not running any more. */
export function isStopped(row: SandboxRow): boolean {
  return row.state === "stopped" || row.state === "error";
}

/** The exit code to show, if one is known: the runtime's 255 says "not known". */
export function exitCode(row: SandboxRow): number | null {
  return row.exit_code === 255 ? null : row.exit_code;
}

type Named = Pick<SandboxRow, "name" | "state">;

/** The states of an action under way (activity.rs), as a sentence says them. */
const UNDER_WAY: Partial<Record<SandboxRow["state"], string>> = {
  pausing: "is being paused",
  resuming: "is being resumed",
  stopping: "is stopping",
  restarting: "is restarting",
  removing: "is being deleted"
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
 * its grace (`overdue`), or a pause nothing answers, takes a Kill again. The
 * core refuses the same (activity.rs `blocked`; one table checks both,
 * tests/control-cases.json).
 */
export function blocked(control: Control, row: Pick<SandboxRow, "name" | "state" | "overdue">): string | null {
  const busy = busyReason(row);
  if (busy) return row.overdue && control === "kill" ? null : busy;
  const { name } = row;
  switch (row.state) {
    case "running":
      // Resume too: a pause from the CLI, or one an older runtime does not report, shows as running.
      return null;
    case "starting":
      return control === "open" || control === "stop" || control === "kill" || control === "remove" ? null : `${name} is starting`;
    case "snapshotting":
    case "held":
      // A stop or a restart goes ahead, and the snapshot is discarded. Its guest answers until its VM is on hold for the copy.
      if (control === "open" || control === "guest") return row.state === "held" ? `${name} is on hold while its disk is copied` : null;
      return control === "pause" || control === "resume" ? `${name} is being snapshotted` : null;
    case "paused":
      return control === "open" || control === "guest" ? `${name} is paused. Resume it first` : control === "pause" ? `${name} is already paused` : null;
    default:
      return control === "restart" || control === "remove" ? null : `${name} is not running`;
  }
}

/** Whether a snapshot of it is being taken. */
export function snapshotted(row: { state: string } | null | undefined): boolean {
  return row?.state === "snapshotting" || row?.state === "held";
}

/** What a confirm that stops `row` adds while a snapshot of it is taken. */
export function snapshotLost(row: { state: string } | null | undefined): string {
  return snapshotted(row) ? " The snapshot being taken of it is discarded." : "";
}

/** What {@link endsWith} and {@link restartEnds} need of a row. */
export type Ending = { ends_with_run?: string | null } | null | undefined;

/**
 * What a confirm that ends the runs of `rows` says of the files that go with
 * them (`Confirm.ends`): the core's text for each sandbox that v0.3.0
 * started, whose disk lasts as long as its run.
 */
export function endsWith(...rows: readonly Ending[]): string[] {
  return rows.flatMap((row) => row?.ends_with_run ?? []);
}

/** What a restart adds for those: it goes on in the same run, with its files, unless it fails. */
export function restartEnds(ends: readonly string[]): string {
  return ends.length === 0 ? "" : ` ${ends.length === 1 ? "It goes on with its files, but if it can't start again, its run ends" : "They go on with their files, but if one can't start again, its run ends"}, and files with it.`;
}

/**
 * The confirm of a Restart, asked only while a snapshot of `row` is taken or
 * when files hang on its run: any other restart just runs.
 */
export function restartConfirm(name: string, row: ({ state: string } & NonNullable<Ending>) | null | undefined, run: Confirm["run"]): Confirm | null {
  const lost = snapshotLost(row);
  const ends = endsWith(row);
  if (lost === "" && ends.length === 0) return null;
  return { title: `Restart ${name}?`, body: `The sandbox stops and starts again.${restartEnds(ends)}${lost}`, label: "Restart", ends, run };
}

/** {@link snapshotLost} for several rows: it names them. */
export function snapshotsLost(rows: readonly Pick<SandboxRow, "state" | "name">[]): string {
  const names = rows.filter(snapshotted).map((r) => r.name);
  if (names.length === 0) return "";
  return names.length === 1 ? ` The snapshot being taken of ${names[0]} is discarded.` : ` The snapshots being taken of ${names.slice(0, -1).join(", ")} and ${names[names.length - 1]} are discarded.`;
}

export function runningCount(rows: readonly SandboxRow[]): number {
  // One being paused or snapshotted still runs; a paused, stopping or restarting one does not.
  return rows.filter((r) => r.state === "running" || r.state === "pausing" || snapshotted(r)).length;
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
