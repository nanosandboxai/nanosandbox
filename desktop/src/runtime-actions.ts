// The runtime's controls, shared by the status banner (NeedsAttention) and
// Settings → Runtime & storage: Restart runtime (asks first while sandboxes
// run: they keep running, but their terminals and log views reconnect; and
// while other programs are connected, or may be when that cannot be told),
// Repair installation (always asks) and Open helper log. A manual action
// says how it ended itself ("Runtime restarted" / "Installation repaired",
// or `notifyError`); the shell's own "Runtime restarted" toast is for
// automatic restarts only (`takeManualRestart`).
import { notifyError } from "./errors";
import { notify } from "./notices";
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

function clients(n: number): string {
  return n === 1 ? "Another program (CLI, TUI or SDK) is connected" : `${n} other programs (CLI, TUI or SDK) are connected`;
}

/** The confirm's line when the other clients cannot be counted (Linux). */
export const UNKNOWN_CLIENTS = "Other tools connected to the runtime may be disconnected.";

/**
 * What a restart asks first while sandboxes run or another client is
 * connected, or may be (`otherClients`: null when that cannot be told, as on
 * Linux); null: restart at once.
 */
export function restartConfirm(running: number, otherClients: number | null = 0): RuntimeConfirm | null {
  if (running <= 0 && otherClients === 0) return null;
  const parts: string[] = [];
  if (running > 0) parts.push(`${sandboxes(running)}. They keep running; their terminals and log views reconnect when the runtime is back.`);
  if (otherClients === null) parts.push(UNKNOWN_CLIENTS);
  else if (otherClients > 0) parts.push(`${clients(otherClients)} to the runtime.`);
  parts.push("Open terminal sessions through the runtime will disconnect.");
  return { action: "restart", heading: "Restart the runtime?", body: parts.join(" "), confirm: "Restart runtime" };
}

/** What Repair installation asks first. */
export function repairConfirm(): RuntimeConfirm {
  return {
    action: "repair",
    heading: "Repair the installation?",
    body: "Copies the runtime bundled with this app into its own runtime folder again, then restarts the runtime. Sandboxes keep running; their terminals and log views reconnect.",
    confirm: "Repair installation"
  };
}

/**
 * The confirm for `what` from fresh runtime facts (`runtime_info`; null when
 * it did not answer: then the sandboxes are `fallbackRunning` and the other
 * clients unknown, so Restart asks).
 */
export function confirmFor(what: RuntimeAction, info: { running_sandboxes: number; other_clients: number | null } | null, fallbackRunning: number): RuntimeConfirm | null {
  if (what === "repair") return repairConfirm();
  if (!info) return restartConfirm(fallbackRunning, null);
  return restartConfirm(info.running_sandboxes, info.other_clients);
}

/** How long after a manual action its Restarting → Running still counts as manual (the state event may trail the reply). */
const MANUAL_GRACE_MS = 3000;
/** Until when a recovery is the manual action's (Infinity while it runs). */
let manualUntil = 0;

/**
 * Whether the recovery the shell just saw came from a manual Restart /
 * Repair (which says so itself); consumes it, so a later automatic restart
 * still gets its toast.
 */
export function takeManualRestart(now: number = Date.now()): boolean {
  if (now >= manualUntil) return false;
  manualUntil = 0;
  return true;
}

/** Run `action`; false when it failed (already notified). */
export async function runRuntimeAction(action: RuntimeAction): Promise<boolean> {
  manualUntil = Number.POSITIVE_INFINITY;
  try {
    await (action === "restart" ? runtimeRestart() : runtimeRepair());
    if (manualUntil !== 0) manualUntil = Date.now() + MANUAL_GRACE_MS;
    notify({ tone: "success", title: action === "restart" ? "Runtime restarted" : "Installation repaired", source: "runtime" });
    return true;
  } catch (err) {
    manualUntil = 0;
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
