// The runtime's controls, shared by the status banner (NeedsAttention) and
// Settings → Runtime & storage: Restart runtime (asks first while sandboxes
// run: they keep running, but their terminals and log views reconnect),
// Repair installation (always asks) and Open helper log. Failures go to
// `notifyError`; a restart that ends well says "Runtime restarted" through
// the state event (nsb-shell), not here.
import { notifyError } from "./errors";
import { runtimeLogOpen, runtimeRepair, runtimeRestart } from "./ipc/client";
import type { RuntimeState } from "./ipc/bindings/RuntimeState";

export type RuntimeAction = "restart" | "repair";

/** A runtime action waiting for the user's OK (an `nsb-dialog`). */
export interface RuntimeConfirm {
  action: RuntimeAction;
  heading: string;
  body: string;
  /** The confirm button's label. */
  confirm: string;
}

function sandboxes(n: number): string {
  return n === 1 ? "1 sandbox is running" : `${n} sandboxes are running`;
}

/** What a restart with `running` sandboxes asks first; null: restart at once. */
export function restartConfirm(running: number): RuntimeConfirm | null {
  if (running <= 0) return null;
  return {
    action: "restart",
    heading: "Restart the runtime?",
    body: `${sandboxes(running)}. They keep running; their terminals and log views reconnect when the runtime is back. Open CLI or TUI sessions through it have to reconnect.`,
    confirm: "Restart runtime"
  };
}

/** What Repair installation asks first. */
export function repairConfirm(): RuntimeConfirm {
  return {
    action: "repair",
    heading: "Repair the installation?",
    body: "Puts back the runtime files bundled with this app in NANOSB_HOME, then restarts the runtime. Sandboxes keep running; their terminals and log views reconnect.",
    confirm: "Repair installation"
  };
}

/** Run `action`; false when it failed (already notified). */
export async function runRuntimeAction(action: RuntimeAction): Promise<boolean> {
  try {
    await (action === "restart" ? runtimeRestart() : runtimeRepair());
    return true;
  } catch (err) {
    notifyError(action === "restart" ? "Could not restart the runtime" : "Could not repair the installation", err, { source: "runtime" });
    return false;
  }
}

/** Open `$NANOSB_HOME/logs/helper.log` in the system's viewer. */
export async function openHelperLog(): Promise<void> {
  try {
    await runtimeLogOpen();
  } catch (err) {
    notifyError("Could not open the runtime log", err, { source: "runtime" });
  }
}

/** The chip's dot colour: ok (green), idle (grey), warn (amber), err (red). */
export type ChipTone = "ok" | "idle" | "warn" | "err";

export interface RuntimeChip {
  label: string;
  tone: ChipTone;
}

/**
 * The status bar's runtime chip: Starting / Running / Restarting / Needs
 * attention from the lifecycle state; without one (before the first event),
 * what the connection says.
 */
export function runtimeChip(state: RuntimeState | null, connection: "connecting" | "connected" | "incompatible" | "unavailable"): RuntimeChip {
  switch (state?.kind) {
    case "Starting":
      return { label: "Starting", tone: "idle" };
    case "Restarting":
      return { label: "Restarting", tone: "warn" };
    case "NeedsAttention":
      return { label: "Needs attention", tone: "err" };
    case "Running":
      if (connection === "incompatible") return { label: "Incompatible", tone: "warn" };
      if (connection === "unavailable") return { label: "Unavailable", tone: "err" };
      return { label: "Running", tone: "ok" };
    default:
      switch (connection) {
        case "connecting":
          return { label: "Starting", tone: "idle" };
        case "connected":
          return { label: "Running", tone: "ok" };
        case "incompatible":
          return { label: "Incompatible", tone: "warn" };
        case "unavailable":
          return { label: "Unavailable", tone: "err" };
      }
  }
}
