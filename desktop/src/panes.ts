// Pure helpers for workspace panes (no DOM, no IPC).
import type { HomeInUse } from "./ipc/bindings/HomeInUse";
import type { Pane } from "./ipc/bindings/Pane";
import type { PaneStatus } from "./ipc/bindings/PaneStatus";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import type { StartupStep } from "./ipc/bindings/StartupStep";
import { projectName } from "./new-agent";

/**
 * The header chip's short state words: "Starting", "Restarting", "Live", "Exited 3",
 * "Disconnected", "Failed", "Stopping", "Stopped". Never a message: the detail goes
 * in the body and the chip's tooltip ({@link paneStatusDetail}).
 */
export function paneStatusText(status: PaneStatus): string {
  switch (status.kind) {
    case "Loading":
      return status.step === RESTART_STEP ? "Restarting" : "Starting";
    case "Connected":
      return "Live";
    case "Exited":
      return status.code !== null ? `Exited ${status.code}` : "Disconnected";
    case "Error":
      return "Failed";
    case "Stopping":
      return "Stopping";
    case "Stopped":
      return status.failed ? "Failed" : "Stopped";
  }
}

/** The chip's tooltip: what the state words stand for, as the core said it (raw; the body shows it in plain words). */
export function paneStatusDetail(status: PaneStatus): string {
  switch (status.kind) {
    case "Loading":
      return status.step;
    case "Connected":
      return "The terminal is connected";
    case "Exited":
      return status.code !== null ? `The session exited with code ${status.code}` : "The terminal lost its session";
    case "Error":
      return status.msg;
    case "Stopping":
      return "The sandbox is stopping";
    case "Stopped":
      return status.reason ?? (status.code !== null ? `The sandbox stopped (exit code ${status.code})` : "The sandbox stopped");
  }
}

/** `Loading` step of a restored pane waiting for the runtime (`persist.rs` `WAITING_STEP`). */
export const WAITING_STEP = "Waiting for runtime";

/** A restarting pane's `Loading` step (`restart.rs` `RESTART_STEP`): it reattaches once back. */
export const RESTART_STEP = "Restarting";

/** Whether a pane is restarting ([`RESTART_STEP`]). */
export function isRestarting(status: PaneStatus): boolean {
  return status.kind === "Loading" && status.step === RESTART_STEP;
}

/** The last `Loading` step before a pane connects (`store.rs` / `pty.rs`). */
export const ATTACH_STEP = "Attaching terminal";

/** A restored pane's last `Loading` step (`persist.rs` `REATTACH_STEP`). */
export const REATTACH_STEP = "Reattaching terminal";

const FINAL_STEPS: readonly string[] = [WAITING_STEP, ATTACH_STEP, REATTACH_STEP];

/**
 * Whether the pane's terminal may open its session now: once it is
 * attaching (or reattaching). Not while a restored pane waits for the
 * runtime, not while its agent is still being created (`Cloning project`,
 * `Booting microVM`, …), and not for a sandbox that already exited
 * (`/reconnect` still opens it on request).
 */
export function canOpenTerminal(status: PaneStatus): boolean {
  switch (status.kind) {
    case "Loading":
      return status.step === ATTACH_STEP || status.step === REATTACH_STEP;
    case "Exited":
    case "Stopping":
    case "Stopped":
      return false;
    case "Connected":
    case "Error":
      return true;
  }
}

/** Whether a `Loading` status is only the terminal (or log view) attaching. */
export function isAttaching(status: PaneStatus): boolean {
  return status.kind === "Loading" && (status.step === ATTACH_STEP || status.step === REATTACH_STEP);
}

/**
 * Whether a headless pane's log view follows the sandbox's logs: once the
 * sandbox exists (attaching, live, failed, or exited — its output stays
 * readable), not while a restored pane waits for the runtime or its agent
 * is still being created.
 */
export function canFollowLogs(status: PaneStatus): boolean {
  if (status.kind === "Stopped" || status.kind === "Stopping") return false;
  return status.kind !== "Loading" || isAttaching(status);
}

/**
 * Whether the pane shows its sandbox as paused: its row (the core's state)
 * says so, over a terminal that is live, attaching or dropped. A stop, a
 * restart or a start under way, and a stopped or failed one, show as such.
 */
export function showsPaused(pane: Pick<Pane, "status" | "startup">, row: Pick<SandboxRow, "state"> | null): boolean {
  if (row?.state !== "paused" && row?.state !== "resuming") return false;
  return !createFailed(pane) && (pane.status.kind === "Connected" || pane.status.kind === "Exited" || pane.status.kind === "Error" || isAttaching(pane.status));
}

/** Whether the sandbox's VM is on hold for a snapshot's copy, under the pane's live terminal. */
export function showsHeld(pane: Pick<Pane, "status" | "startup">, row: Pick<SandboxRow, "state"> | null): boolean {
  return row?.state === "held" && showsPaused(pane, { state: "paused" });
}

/** Status-dot modifier class (sketch: none = live, w = starting, i = idle, e = error). */
export function statusDot(status: PaneStatus): string {
  switch (status.kind) {
    case "Loading":
      return "w";
    case "Connected":
      return "";
    case "Exited":
      return "i";
    case "Error":
      return "e";
    case "Stopping":
      return "w";
    case "Stopped":
      return status.failed ? "e" : "i";
  }
}

/**
 * The short id shown next to the agent: `nanosb/<id>` → `<id>`; else the
 * sandbox name without its `<agent>-` prefix; else the sandbox name.
 */
export function shortId(pane: Pick<Pane, "sandbox" | "branch"> & { agent?: string | null }): string {
  const m = pane.branch?.match(/^nanosb\/(.+)$/);
  if (m) return m[1];
  const prefix = pane.agent ? `${pane.agent}-` : null;
  if (prefix && pane.sandbox.startsWith(prefix) && pane.sandbox.length > prefix.length) {
    return pane.sandbox.slice(prefix.length);
  }
  return pane.sandbox;
}

/** Only web URLs are handed to the OS opener (the capability allows nothing else). */
export function isWebUrl(url: string): boolean {
  return /^https?:\/\//i.test(url);
}

export type StepState = "done" | "now" | "pending";

export interface LoadingStep {
  label: string;
  state: StepState;
}

/**
 * The loading pane's step list (sketch `.steps`): the steps seen earlier are
 * done, the current one runs, and attaching the terminal — always the last
 * step — is pending until it (or the restore wait/reattach) is the current one.
 */
export function loadingSteps(seen: readonly string[], current: string): LoadingStep[] {
  const steps: LoadingStep[] = seen.filter((s) => s !== current).map((label) => ({ label, state: "done" }));
  steps.push({ label: current, state: "now" });
  if (!FINAL_STEPS.includes(current)) steps.push({ label: ATTACH_STEP, state: "pending" });
  return steps;
}

/** A step's time: "1.2 s" under a minute, "2 m 05 s" after. */
export function formatElapsed(ms: number): string {
  const s = Math.max(0, ms) / 1000;
  if (s < 60) return `${s.toFixed(1)} s`;
  const m = Math.floor(s / 60);
  return `${m} m ${String(Math.floor(s % 60)).padStart(2, "0")} s`;
}

/**
 * The time shown at the right of a start-up step: a finished (done or
 * failed) step's duration, the running step's time so far at `now` (epoch
 * ms); nothing for a pending or skipped step.
 */
export function stepTime(step: StartupStep, now: number): string {
  if (step.elapsed_ms !== null) return formatElapsed(step.elapsed_ms);
  if (step.state === "active" && step.started_ms !== null) return formatElapsed(now - step.started_ms);
  return "";
}

/** A pulling step's progress in percent, when its size is known. */
export function pullPercent(step: StartupStep): number | null {
  if (step.bytes_done === null || step.bytes_total === null || step.bytes_total <= 0) return null;
  return Math.min(100, (step.bytes_done / step.bytes_total) * 100);
}

/**
 * Whether a pane shows its start-up step list: a creating (or starting)
 * pane while it loads (not once a headless pane's log view is up), a failed
 * create and a failed Start (their failing step marked).
 */
export function showsStartup(pane: Pick<Pane, "status" | "startup" | "mode">): boolean {
  if (!pane.startup) return false;
  if (pane.status.kind === "Error" || pane.status.kind === "Stopped") return true;
  return pane.status.kind === "Loading" && !(pane.mode === "Headless" && isAttaching(pane.status));
}

/**
 * Whether the pane's create failed: it is `Error` and still shows its
 * start-up steps (a session that ends in an error has none). Its sandbox
 * was never created, so nothing may dial it: no terminal, no log follow,
 * no metrics, no panel reads of the sandbox.
 */
export function createFailed(pane: Pick<Pane, "status" | "startup">): boolean {
  return pane.status.kind === "Error" && pane.startup !== null;
}

/** The home volume in use that stopped the pane's create, or null: the pane asks how to go on. */
export function asksHome(pane: Pick<Pane, "status" | "startup">): HomeInUse | null {
  return createFailed(pane) ? (pane.startup?.home_in_use ?? null) : null;
}

/** Whether a create or a Start failed: its steps are kept with the failing one marked. */
export function startFailed(pane: Pick<Pane, "status" | "startup">): boolean {
  return createFailed(pane) || (pane.status.kind === "Stopped" && pane.status.failed && pane.startup !== null);
}

/** Why a failed create or Start failed, as the core said it ("" for any other pane). */
export function failureCause(pane: Pick<Pane, "status">): string {
  if (pane.status.kind === "Error") return pane.status.msg;
  if (pane.status.kind === "Stopped") return pane.status.reason ?? "";
  return "";
}

/**
 * The panes of `next` whose create or Start failed since `prev` (they were
 * starting there): each gets one notification. A pane already failed in
 * `prev`, or not in it (a WebView reload), gets none.
 */
export function newCreateFailures(prev: readonly Pane[], next: readonly Pane[]): Pane[] {
  const before = new Map(prev.map((p) => [p.id, p]));
  return next.filter((p) => startFailed(p) && before.get(p.id)?.status.kind === "Loading");
}

/**
 * The start-up steps a pane lists: those done (or failed) and the one
 * running; steps still to come are not listed, so the list grows as the
 * start goes on.
 */
export function visibleSteps(steps: readonly StartupStep[]): StartupStep[] {
  return steps.filter((s) => s.state !== "pending");
}

/** Whether the pane's sandbox is not running (stopped, failed or gone): it offers Start, never Reconnect. */
export function isStopped(pane: Pick<Pane, "status">): boolean {
  return pane.status.kind === "Stopped";
}

/**
 * Whether Start is offered: a stopped sandbox that once ran and still has
 * its mounts (`startable`, stopped.rs). A failed create never offers Start
 * (it isn't Stopped: Retry), nor does a sandbox whose project clone is gone
 * (Recreate).
 */
export function canStart(pane: Pick<Pane, "status">): boolean {
  return pane.status.kind === "Stopped" && pane.status.startable;
}

/**
 * Whether a new conversation can be asked for: an interactive pane whose
 * agent continues its last conversation on every open, as the core says
 * (`Pane.resumable`, resume.rs `can_continue`): not a shell, not Aider, not
 * a custom command, not Crush in a Folder-mode pane.
 */
export function continuesConversation(pane: Pick<Pane, "resumable" | "mode">): boolean {
  return pane.mode === "Interactive" && pane.resumable;
}

/**
 * Whether the pane shows its state view (what happened, with Start or
 * Retry, Recreate, Show log and Close pane) over the terminal: a failed
 * create, or a sandbox that is not running.
 */
export function showsStateView(pane: Pick<Pane, "status" | "startup">): boolean {
  return createFailed(pane) || isStopped(pane);
}

/** The state view's headline. */
export function stateHeadline(pane: Pick<Pane, "status" | "startup" | "project">): string {
  const home = asksHome(pane);
  if (home) return `The home of ${pane.project ? projectName(pane.project) : home.volume} is in use`;
  if (createFailed(pane)) return "Could not start";
  if (pane.status.kind === "Stopped") return pane.status.failed ? "Failed" : "Stopped";
  return "";
}

/** Whether a stop or restart the app asked for is under way (`Pane.stopping` applies). */
export function inTransition(status: PaneStatus): boolean {
  return status.kind === "Stopping" || isRestarting(status);
}

/**
 * `steps` moved to step `id` at `now` (the core's `StartupProgress::advance`):
 * earlier ones done (a running one with its time, one never reached
 * without), `id` running from `now`, later ones as they were.
 */
export function advanceSteps(steps: readonly StartupStep[], id: string, now: number): StartupStep[] {
  const at = steps.findIndex((s) => s.id === id);
  if (at < 0) return [...steps];
  return steps.map((s, i): StartupStep => {
    if (i < at) {
      if (s.state === "active") return { ...s, state: "done", elapsed_ms: s.started_ms !== null ? Math.max(0, now - s.started_ms) : null, detail: null, bytes_done: null, bytes_total: null };
      if (s.state === "pending") return { ...s, state: "done" };
      return s;
    }
    if (i === at && s.state !== "active") return { ...s, state: "active", started_ms: now, elapsed_ms: null };
    return s;
  });
}
