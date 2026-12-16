// In-app updates in the WebView (sketch 7d / 7e; docs/desktop.md, Runtime →
// Updates). The core checks, downloads and installs
// (desktop/src-tauri/src/updater.rs) and sends its state as `app://update`;
// this module keeps the latest state for Settings → About, tells the user
// once per version that an update is ready (or, for an install that can't
// update itself, available), and runs Check now / Restart to update.
import { notifyError } from "./errors";
import { bytes, ago } from "./format";
import { notify } from "./notices";
import { onUpdate, toApiError, updateCheck, updateGet, updateRestart } from "./ipc/client";
import type { UpdateInfo } from "./ipc/bindings/UpdateInfo";

/** The window event the shell listens to for "Open Settings → About". */
export const OPEN_ABOUT_EVENT = "nsb-open-about";

/** What the Updates card's first row says. */
export interface UpdateRow {
  /** The row's label: the update's state in one line. */
  status: string;
  /** Under the label. */
  help: string;
  /** The row's control. */
  control: "restart" | "check" | "progress" | "none";
  /** Release notes to open ("What's new"), when the manifest gave a URL. */
  notes: string | null;
  /** Show the install command with Copy (an install that can't update itself). */
  command: string | null;
  /** Downloading: bytes so far and in all. */
  progress: { done: number; total: number | null } | null;
  /** The label is a warning (a failed check). */
  warn: boolean;
}

function notesUrl(notes: string | null): string | null {
  return notes && /^https:\/\//.test(notes.trim()) ? notes.trim() : null;
}

/** "Checked 2m ago" / "Not checked yet". */
export function checkedText(info: UpdateInfo, now: number): string {
  const when = info.last_checked_ms === null ? null : ago(info.last_checked_ms, now);
  return when === null ? "Not checked yet" : when === "just now" ? "Checked just now" : `Checked ${when}`;
}

/** The Updates card's first row for `info` at `now`. */
export function updateRow(info: UpdateInfo, now: number): UpdateRow {
  const base = { notes: null, command: null, progress: null, warn: false } as const;
  const p = info.phase;
  switch (p.kind) {
    case "off":
      return { ...base, status: "Updates are off", help: p.reason, control: "none" };
    case "idle":
      return { ...base, status: `Nanosandbox ${info.current_version}`, help: "Not checked yet", control: "check" };
    case "checking":
      return { ...base, status: "Checking for updates…", help: checkedText(info, now), control: "progress" };
    case "up_to_date":
      return { ...base, status: "Nanosandbox is up to date", help: checkedText(info, now), control: "check" };
    case "downloading":
      return {
        ...base,
        status: `Downloading ${p.version}…`,
        help: p.total_bytes ? `${bytes(p.done_bytes)} of ${bytes(p.total_bytes)}` : bytes(p.done_bytes),
        control: "progress",
        progress: { done: p.done_bytes, total: p.total_bytes }
      };
    case "ready":
      return {
        ...base,
        status: `Nanosandbox ${p.version} is ready`,
        help: "Downloaded and checked. Running sandboxes keep running.",
        control: "restart",
        notes: notesUrl(p.notes)
      };
    case "available":
      return {
        ...base,
        status: `Nanosandbox ${p.version} is available`,
        help: "This install can't update itself. Run this command to install it:",
        control: "none",
        notes: notesUrl(p.notes),
        command: info.command
      };
    case "failed":
      return { ...base, status: "Could not check for updates", help: p.message, control: "check", warn: true };
  }
}

/** The version to announce when `next` arrives after `prev` (ready or available, once per version). */
export function announcement(next: UpdateInfo, announced: ReadonlySet<string>): { kind: "ready" | "available"; version: string } | null {
  const p = next.phase;
  if ((p.kind === "ready" || p.kind === "available") && !announced.has(`${p.kind}:${p.version}`)) {
    return { kind: p.kind, version: p.version };
  }
  return null;
}

let current: UpdateInfo | null = null;
const listeners = new Set<(info: UpdateInfo) => void>();
const announced = new Set<string>();
let started = false;

/** The latest state (null until the first answer). */
export function updateInfo(): UpdateInfo | null {
  return current;
}

/** Follow the state; returns the unsubscribe. */
export function onUpdateInfo(cb: (info: UpdateInfo) => void): () => void {
  listeners.add(cb);
  return () => listeners.delete(cb);
}

function apply(info: UpdateInfo): void {
  current = info;
  for (const cb of listeners) cb(info);
  const a = announcement(info, announced);
  if (!a) return;
  announced.add(`${a.kind}:${a.version}`);
  if (a.kind === "ready") {
    notify({
      tone: "info",
      title: `Nanosandbox ${a.version} is ready`,
      detail: "Running sandboxes keep running.",
      action: { label: "Restart to update", run: () => void restartToUpdate() },
      source: "updates"
    });
  } else {
    notify({
      tone: "info",
      title: `Nanosandbox ${a.version} is available`,
      detail: "Settings → About has the command that installs it.",
      action: { label: "Open About", run: () => window.dispatchEvent(new CustomEvent(OPEN_ABOUT_EVENT)) },
      source: "updates"
    });
  }
}

/** Start following the core's update state (once; the shell calls it at launch). */
export async function startUpdates(): Promise<void> {
  if (started) return;
  started = true;
  await onUpdate(apply);
  try {
    apply(await updateGet());
  } catch (err) {
    console.info(`nanosb: no update state yet: ${toApiError(err).message}`);
  }
}

/** Check now (Settings → About). */
export async function checkForUpdates(): Promise<void> {
  try {
    await updateCheck();
  } catch (err) {
    notifyError("Could not check for updates", err, { source: "updates" });
  }
}

/** Restart to update. On success the app restarts and this never returns. */
export async function restartToUpdate(): Promise<void> {
  try {
    await updateRestart();
  } catch (err) {
    notifyError("Could not install the update", err, { source: "updates" });
  }
}

/** For tests: forget the state and the announced versions. */
export function resetUpdatesForTests(): void {
  current = null;
  listeners.clear();
  announced.clear();
  started = false;
}

/** For tests: feed a state as if the core sent it. */
export function applyForTests(info: UpdateInfo): void {
  apply(info);
}

