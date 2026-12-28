// The startup screen's wording and when it shows (sketch 6b–6d,
// docs/desktop.md "Startup screen"). The core runs the steps on the
// runtime supervisor thread and sends them as `app://startup`
// (`LaunchChecks`, desktop/src-tauri/src/launch.rs); the shell decides here
// whether to show them.
import type { LaunchChecks } from "./ipc/bindings/LaunchChecks";

/** A normal launch still not ready this long after the window opened shows the screen. */
export const SHOW_AFTER_MS = 1000;
/** How long "Ready" stays before the screen fades to the workspace. */
export const READY_HOLD_MS = 900;

/** An install (first launch, update) or a failed step shows the screen at once. */
export function showsAtOnce(c: LaunchChecks): boolean {
  return c.reason !== "launch" || c.phase === "failed";
}

/**
 * Whether the screen should be up `elapsedMs` after the window opened: at
 * once for an install or a failure, else only while the steps still run
 * after {@link SHOW_AFTER_MS}. A launch that is ready in time never shows it.
 */
export function shouldShow(c: LaunchChecks | null, elapsedMs: number): boolean {
  if (!c) return false;
  if (showsAtOnce(c)) return true;
  return c.phase === "running" && elapsedMs >= SHOW_AFTER_MS;
}

/** The heading. */
export function startupTitle(c: LaunchChecks): string {
  if (c.phase === "failed") return "Nanosandbox can't start yet";
  if (c.phase === "ready") return "Ready";
  if (c.reason === "update") return "Updating Nanosandbox";
  if (c.reason === "first_launch") return "Setting up Nanosandbox";
  return "Starting Nanosandbox";
}

function keepRunning(n: number): string {
  return n === 1 ? "1 sandbox keeps running" : `${n} sandboxes keep running`;
}

/** The mono line under the heading. */
export function startupSubtitle(c: LaunchChecks): string {
  if (c.phase === "failed") return c.platform ? `Runtime ${c.version} · ${c.platform}` : `Runtime ${c.version}`;
  if (c.reason === "update") {
    const from = c.previous_version ? `Runtime ${c.previous_version} → ${c.version}` : `Runtime ${c.version}`;
    return c.running_sandboxes > 0 ? `${from} · ${keepRunning(c.running_sandboxes)}` : from;
  }
  if (c.reason === "first_launch") return `Runtime ${c.version} · first launch`;
  return `Runtime ${c.version}`;
}

/** Repair installation helps: a failed step the bundled runtime can restore. */
export function offersRepair(c: LaunchChecks): boolean {
  return c.can_repair && c.steps.some((s) => s.status === "failed" && s.repair);
}
