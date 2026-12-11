// Pure helpers for workspace panes (no DOM, no IPC).
import type { Pane } from "./ipc/bindings/Pane";
import type { PaneStatus } from "./ipc/bindings/PaneStatus";
import type { StartupStep } from "./ipc/bindings/StartupStep";

/** Header status text for a pane. */
export function paneStatusText(status: PaneStatus): string {
  switch (status.kind) {
    case "Loading":
      return status.step;
    case "Connected":
      return "live";
    case "Exited":
      return status.code !== null ? `exited ${status.code}` : "disconnected";
    case "Error":
      return `failed: ${status.msg}`;
  }
}

/** `Loading` step of a restored pane waiting for the runtime (`persist.rs` `WAITING_STEP`). */
export const WAITING_STEP = "Waiting for runtime";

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
  return status.kind !== "Loading" || isAttaching(status);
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
 * Whether a pane shows its start-up step list: a creating pane while it
 * loads (not once a headless pane's log view is up), and a failed create
 * (its failing step marked).
 */
export function showsStartup(pane: Pick<Pane, "status" | "startup" | "mode">): boolean {
  if (!pane.startup) return false;
  if (pane.status.kind === "Error") return true;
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

/**
 * The panes of `next` whose create failed since `prev` (they were creating
 * there): each gets one notification. A pane already failed in `prev`, or
 * not in it (a WebView reload), gets none.
 */
export function newCreateFailures(prev: readonly Pane[], next: readonly Pane[]): Pane[] {
  const before = new Map(prev.map((p) => [p.id, p]));
  return next.filter((p) => createFailed(p) && before.get(p.id)?.status.kind === "Loading");
}
