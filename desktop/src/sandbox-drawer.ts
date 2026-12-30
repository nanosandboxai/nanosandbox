// Pure helpers for the Sandboxes drawer (sketch 2c–2c‴): its header's
// actions and status line, the ••• menu, the tab counts and dots, the
// Overview's usage history, details and recent log lines, and its width.
import type { LastRun } from "./ipc/bindings/LastRun";
import type { LogLineDto } from "./ipc/bindings/LogLineDto";
import type { McpAuthStatus } from "./ipc/bindings/McpAuthStatus";
import type { MetricsEvent } from "./ipc/bindings/MetricsEvent";
import type { SandboxAction } from "./ipc/bindings/SandboxAction";
import type { SandboxDetails } from "./ipc/bindings/SandboxDetails";
import type { SandboxMcpView } from "./ipc/bindings/SandboxMcpView";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import type { SandboxSkillsView } from "./ipc/bindings/SandboxSkillsView";
import { count } from "./bulk";
import { logTime } from "./drawer";
import { needsAction } from "./mcp-check";
import { blocked, busyReason, exitCode, snapshotted } from "./sandboxes";
import { CUSTOM, sizeName } from "./sizes";
import { unappliedText } from "./skill-picks";

// ── width ────────────────────────────────────────────────────────────────

/** The drawer's width (px): default and range (persist.rs `SANDBOXES_DRAWER_WIDTH_*`). */
export const SANDBOXES_DRAWER_WIDTH = { default: 480, min: 420, max: 720 } as const;

/** The splitter's range on a page `page` px wide: 420 up to 720 and at most half the page (never under 420). */
export function sandboxesDrawerBounds(page: number): { min: number; max: number } {
  const { min, max } = SANDBOXES_DRAWER_WIDTH;
  const half = page > 0 ? Math.floor(page / 2) : max;
  return { min, max: Math.max(min, Math.min(max, half)) };
}

/** `width` clamped to the drawer's range on a page `page` px wide. */
export function clampSandboxesDrawer(width: number, page: number): number {
  const { min, max } = sandboxesDrawerBounds(page);
  return Math.min(max, Math.max(min, Math.round(width)));
}

// ── times ────────────────────────────────────────────────────────────────

/** A span as the sketch writes it: `12 s`, `14 min`, `1 h 12 min`, `2 h`, `3 d`. */
export function span(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 === 0 ? `${h} h` : `${h} h ${m % 60} min`;
  return `${Math.floor(h / 24)} d`;
}

/** How long ago, coarse: `just now`, `3 min ago`, `2 h ago`, `3 d ago`. */
export function agoText(ms: number, now: number): string {
  const s = Math.max(0, Math.floor((now - ms) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86_400)} d ago`;
}

const pad = (n: number) => String(n).padStart(2, "0");

/** A moment as the sketch writes it: `Today 14:02`, `Yesterday 18:40`, else the date and time. */
export function whenText(ms: number, now: number): string {
  const d = new Date(ms);
  const time = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const day = (t: number) => new Date(t).toDateString();
  if (day(ms) === day(now)) return `Today ${time}`;
  if (day(ms) === day(now - 86_400_000)) return `Yesterday ${time}`;
  return `${d.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" })} ${time}`;
}

// ── header ───────────────────────────────────────────────────────────────

/** A header button: a sandbox action, or Open terminal / Show log. */
export interface HeaderButton {
  kind: "action" | "open" | "showlog";
  /** The sandbox action (kind `action`). */
  action?: SandboxAction;
  label: string;
  /** Its in-flight wording ("Starting", "Restarting"). */
  doing?: string;
  icon?: "term" | "play" | "refresh" | "stop";
  /** Why it is unavailable (its tooltip), if it is. */
  disabled: string | null;
  /** Its action is under way (the spinner and `doing`). */
  busy?: boolean;
}

/** The header's actions for the row's state (sketch 2c / 2c′ / 2c‴). */
export interface HeaderPlan {
  /** The one filled button. */
  primary: HeaderButton;
  /** A second labelled button (Error: Show log; Starting: Stop). */
  secondary: HeaderButton | null;
  /** The state's icon buttons (Running: Restart, Stop; Paused: Stop). */
  icons: HeaderButton[];
  /** Why ••• is off too, while the app acts on the sandbox. */
  busy?: string;
}

function capped(action: SandboxAction, label: string, doing: string, icon: HeaderButton["icon"], caps: readonly string[], cap: string | null): HeaderButton {
  const ok = cap === null || caps.includes(cap);
  return { kind: "action", action, label, doing, icon, disabled: ok ? null : `${label} needs a runtime with the \`${cap}\` capability` };
}

/**
 * What the header offers for `row`'s live state: Running → Open terminal,
 * Restart, Stop; Stopped → Start (the restart action); Error → Start and
 * Show log; Starting → Open terminal (its pane waits for the boot) and
 * Stop (the row's Kill path: a starting sandbox is killed, after the row's
 * confirm); Paused → Resume and Stop. While the app acts on it (the core's
 * Pausing, Resuming, Stopping, Restarting, Removing) the buttons stay where
 * they were, all off with the reason, the one under way with its spinner.
 * Kill is here only once a stop or restart takes too long (`overdue`); the
 * table row and the palette keep it otherwise.
 */
export function headerPlan(row: SandboxRow, caps: readonly string[]): HeaderPlan {
  const stop = capped("stop", "Stop", "Stopping", "stop", caps, null);
  const start = capped("restart", "Start", "Starting", "play", caps, "restart");
  const open: HeaderButton = { kind: "open", label: "Open terminal", icon: "term", disabled: null };
  const restart = capped("restart", "Restart", "Restarting", "refresh", caps, "restart");
  const why = busyReason(row);
  const off = (b: HeaderButton, busy = false): HeaderButton => ({ ...b, disabled: why, ...(busy ? { busy } : {}) });
  const kill: HeaderButton | null = row.overdue ? { kind: "action", action: "kill", label: "Kill", doing: "Killing", disabled: null } : null;
  // Past its grace, Kill takes the place of Restart and Stop: the name keeps its room.
  switch (row.state) {
    case "running":
      return { primary: open, secondary: null, icons: [restart, stop] };
    case "pausing":
      return { primary: off(open), secondary: kill, icons: kill ? [] : [off(restart), off(stop)], busy: why ?? undefined };
    case "snapshotting":
    case "held":
      return { primary: { ...open, disabled: blocked("open", row) }, secondary: null, icons: [restart, stop] };
    case "resuming":
      return { primary: off(capped("resume", "Resume", "Resuming", "play", caps, "pause"), true), secondary: kill, icons: [off(stop)], busy: why ?? undefined };
    case "stopping":
      return { primary: off(open), secondary: kill, icons: kill ? [] : [off(restart), off(stop, true)], busy: why ?? undefined };
    case "restarting":
      return { primary: off(open), secondary: kill, icons: kill ? [] : [off(restart, true), off(stop)], busy: why ?? undefined };
    case "removing":
      return { primary: off(start), secondary: null, icons: [], busy: why ?? undefined };
    case "stopped":
      return { primary: start, secondary: null, icons: [] };
    case "error":
      return { primary: start, secondary: { kind: "showlog", label: "Show log", disabled: caps.includes("logs") ? null : "Logs need a runtime with the `logs` capability" }, icons: [] };
    case "starting":
      // The row's Kill path for a starting sandbox (its confirm), labelled Stop as the sketch.
      return { primary: open, secondary: { kind: "action", action: "kill", label: "Stop", doing: "Stopping", disabled: null }, icons: [] };
    case "paused":
      return { primary: capped("resume", "Resume", "Resuming", "play", caps, "pause"), secondary: null, icons: [stop] };
  }
}

/** Said of a stop or restart past its grace. */
export const SLOW = "taking longer than usual";

/** A stop's save of its work that moves on (`saving_bytes`): "Saving its work · 12 MB", below 1 MB (git at work counts a little too) without a size (the Rust `stopping::saving_words`). */
export function savingWords(bytes: number): string {
  if (bytes < 1_000_000) return "Saving its work";
  return `Saving its work · ${Math.ceil(bytes / 1_000_000)} MB`;
}

/** What follows "Stopping" / "Restarting": the save under way, else "taking longer than usual" once overdue. */
function stopping(row: SandboxRow): StatusPart[] {
  if (row.saving_bytes !== null) return [{ text: savingWords(row.saving_bytes) }];
  return row.overdue ? [{ text: SLOW }] : [];
}

/** One part of the status line ("Running", "up 14 min"); `tone` err for Failed. */
export interface StatusPart {
  text: string;
  tone?: "err";
  /** The exact time, as a tooltip. */
  title?: string;
}

/**
 * The status line under the name, joined by " · ": `Running · up 14 min`,
 * `Stopped · exit 0 · 2 h ago`, `Failed · exit 1 · 3 min ago`,
 * `Starting · <boot phase> · 12 s`, `Paused`. A stopped sandbox never says
 * "started".
 */
export function statusLine(row: SandboxRow, lastRun: LastRun | null, now: number, phase: string | null = null): StatusPart[] {
  const started = row.started_at_ms;
  switch (row.state) {
    case "running":
      return started === null
        ? [{ text: "Running" }]
        : [{ text: "Running" }, { text: `up ${span(now - started)}`, title: `Started ${whenText(started, now).replace(/^T/, "t").replace(/^Y/, "y")}` }];
    case "starting":
      return [{ text: "Starting" }, ...(phase ? [{ text: phase }] : []), ...(started !== null ? [{ text: span(now - started) }] : [])];
    case "paused":
      return [{ text: "Paused" }];
    case "pausing":
      return [{ text: "Pausing" }, ...(row.overdue ? [{ text: SLOW }] : [])];
    case "snapshotting":
    case "held":
      return [{ text: "Taking a snapshot" }];
    case "resuming":
      return [{ text: "Resuming" }, ...(row.overdue ? [{ text: SLOW }] : [])];
    case "stopping":
      return [{ text: "Stopping" }, ...stopping(row)];
    case "restarting":
      return [{ text: "Restarting" }, ...stopping(row)];
    case "removing":
      return [{ text: "Deleting" }];
    case "stopped":
    case "error": {
      // The last run's word once it is there: a stop the app asked for is no
      // failure, whatever the list's state is.
      const failed = lastRun ? lastRun.failed : row.state === "error";
      // (None in the last run: nothing says how it ended, which the row calls 255.)
      const code = lastRun ? lastRun.exit_code : exitCode(row);
      const stopped = lastRun?.stopped_ms ?? null;
      return [
        failed ? { text: "Failed", tone: "err" } : { text: "Stopped" },
        ...(code !== null && code !== undefined ? [{ text: `exit ${code}` }] : []),
        ...(stopped !== null ? [{ text: agoText(stopped, now), title: whenText(stopped, now) }] : [])
      ];
    }
  }
}

// ── ••• menu ─────────────────────────────────────────────────────────────

export type MenuAction = "snapshot" | "fork" | "recreate" | "copy" | "reveal" | "remove";

/** One ••• item (icons from icons.ts `BAR_ICONS`). */
export type DrawerMenuEntry = { value: MenuAction; label: string; icon: "snapshot" | "fork" | "reset" | "copy" | "folder" | "trash"; danger?: boolean; disabled?: boolean; title?: string } | { separator: true };

/**
 * The ••• menu (sketch 2c″), in order: Snapshot, Fork, Recreate, Copy name,
 * Reveal folder, a separator, Delete. An item that does not apply is left
 * out: Snapshot and Fork without `snapshots`, Recreate for a sandbox the app
 * did not create, Reveal folder with no project. Snapshot and Fork are off
 * while it is paused: its guest can't write out what it holds in memory; and
 * while another one is taken.
 */
export function drawerMenu(row: SandboxRow, caps: readonly string[], canRecreate: boolean): DrawerMenuEntry[] {
  const snaps = caps.includes("snapshots");
  const why = snapshotted(row) ? blocked("pause", row) : row.state === "paused" ? blocked("guest", row) : null;
  const held = why ? { disabled: true, title: why } : {};
  return [
    ...(snaps
      ? [
          { value: "snapshot", label: "Snapshot", icon: "snapshot", ...held } as const,
          { value: "fork", label: "Fork", icon: "fork", ...held } as const
        ]
      : []),
    ...(canRecreate ? [{ value: "recreate", label: "Recreate", icon: "reset" } as const] : []),
    { value: "copy", label: "Copy name", icon: "copy" },
    ...(row.project ? [{ value: "reveal", label: "Reveal folder", icon: "folder" } as const] : []),
    { separator: true },
    { value: "remove", label: "Delete", icon: "trash", danger: true }
  ];
}

// ── tabs ─────────────────────────────────────────────────────────────────

/** A tab's count, dot and whether it is hidden (its agent can't use it). */
export interface TabStatus {
  count?: number;
  dot: boolean;
  dotLabel: string;
  hidden: boolean;
}

const NONE: TabStatus = { dot: false, dotLabel: "", hidden: false };

/** The Skills tab: the sandbox's skills, a dot for changes not applied; hidden for an agent with no skills. */
export function skillsTab(view: SandboxSkillsView | null): TabStatus {
  if (!view) return NONE;
  if (!view.supported) return { ...NONE, hidden: true };
  const n = view.pending_changes;
  return { count: view.effective.length + view.readonly_files.length, dot: n > 0, dotLabel: n > 0 ? unappliedText(n) : "", hidden: false };
}

/**
 * The MCP tab: the sandbox's servers, a dot when one needs Connect or a
 * token ("1 server needs Connect") or changes are not applied; hidden for
 * an agent with no MCP (Aider, the oh-my agents).
 */
export function mcpTab(view: SandboxMcpView | null, status: (id: string) => McpAuthStatus | undefined, proxyDown = false): TabStatus {
  if (!view) return NONE;
  if (!view.supported) return { ...NONE, hidden: true };
  let connect = 0;
  let token = 0;
  for (const e of view.effective) {
    if (view.skipped_ids.includes(e.id)) continue;
    const need = needsAction(e, status(e.id), proxyDown);
    if (need === "connect") connect++;
    else if (need === "token") token++;
  }
  const server = (n: number, what: string) => `${count(n, ["server", "servers"])} ${n === 1 ? "needs" : "need"} ${what}`;
  const parts = [
    ...(connect > 0 ? [server(connect, "Connect")] : []),
    ...(token > 0 ? [server(token, "a token")] : []),
    ...(view.pending_changes > 0 ? [unappliedText(view.pending_changes)] : [])
  ];
  return { count: view.effective.length + view.yml.length, dot: parts.length > 0, dotLabel: parts.join(", "), hidden: false };
}

// ── Overview ─────────────────────────────────────────────────────────────

/** Lines the Overview's Recent logs shows. */
export const RECENT_LINES = 20;

/** How often Recent logs re-reads the tail while a running sandbox's Overview shows (ms). */
export const RECENT_REFRESH_MS = 5000;

/** A read slower than this shows the skeleton (ms). */
export const SKELETON_AFTER_MS = 300;

/** The usage sparklines' window (ms). */
export const USAGE_WINDOW_MS = 120_000;

/** One usage sample (from a metrics event). */
export interface UsageSample {
  t: number;
  cpu: number;
  mem: number;
  disk: number;
}

/** `list` with `m` (taken at `t`) added, keeping the last {@link USAGE_WINDOW_MS}. */
export function pushUsage(list: readonly UsageSample[], m: MetricsEvent, t: number): UsageSample[] {
  return [...list.filter((s) => s.t > t - USAGE_WINDOW_MS), { t, cpu: m.cpu_pct, mem: m.mem_bytes, disk: m.disk_bytes }];
}

/** A recent log line as the box prints it; `time` null when the line has no time (a file line without one). */
export function recentLine(l: LogLineDto): { time: string | null; source: string; data: string } {
  return { time: l.timestamp_ms > 0 ? logTime(l.timestamp_ms) : null, source: l.source, data: l.data };
}

/** `path` with the home folder written as `~`. */
export function tilde(path: string, home: string | null): string {
  if (!home) return path;
  const h = home.replace(/\/+$/, "");
  return path === h ? "~" : path.startsWith(`${h}/`) ? `~${path.slice(h.length)}` : path;
}

/** Memory in MB as the sketch writes it: `512 MB`, `4 GB`, `1.5 GB`. */
export function memText(mb: number): string {
  if (mb < 1024) return `${mb} MB`;
  return `${Number((mb / 1024).toFixed(1))} GB`;
}

/**
 * The Resources line: `Standard · 2 vCPU · 4 GB · no timeout`, for numbers no
 * size has `Custom (8 vCPU, 16 GB) · no timeout`; null when nothing is known.
 */
export function resourcesText(d: SandboxDetails | null): string | null {
  if (!d || (d.cpus === null && d.memory_mb === null && d.timeout_secs === null)) return null;
  const numbers = [...(d.cpus !== null ? [`${d.cpus} vCPU`] : []), ...(d.memory_mb !== null ? [memText(d.memory_mb)] : [])];
  const name = sizeName(d.cpus, d.memory_mb);
  return [
    ...(name !== CUSTOM ? [name, ...numbers] : numbers.length === 2 ? [`${name} (${numbers.join(", ")})`] : numbers),
    ...(d.timeout_secs !== null ? [d.timeout_secs === 0 ? "no timeout" : `timeout ${span(d.timeout_secs * 1000)}`] : [])
  ].join(" · ");
}
