// Unsaved edits in the editor drawer are asked about (Save / Discard /
// Cancel, the drawer's own dialog) before the app lets them go: before the
// app removes a sandbox whose file is open (`nsb-sandboxes`), before the
// window closes (`onCloseRequested`) and before ⌘Q quits (the core's own
// Quit item sends `app://quit-asked` when it was told of unsaved edits:
// `quit_guard_set`; `desktop/src-tauri/src/quit.rs`). Save or Discard goes
// on; Cancel stops it. The shell answers the asks (`setUnsavedAsker`): it
// shows the Workspace, where the drawer is, and asks it.
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call, toApiError } from "./ipc/client";

/** The core's event for a Quit asked for with unsaved edits (`quit::QUIT_EVENT`). */
export const QUIT_EVENT = "app://quit-asked";

/**
 * Asks about the unsaved edits of the file open for one of `sandboxes`
 * (`null`: whichever sandbox it is of); whether to go on.
 */
export type UnsavedAsker = (sandboxes: readonly string[] | null) => Promise<boolean>;

let asker: UnsavedAsker | null = null;

/** The shell's asker (`null`: none, nothing is asked). */
export function setUnsavedAsker(a: UnsavedAsker | null): void {
  asker = a;
}

/** Ask about unsaved edits of a file of `sandboxes` (`null`: any) first; whether to go on. */
export function askUnsaved(sandboxes: readonly string[] | null = null): Promise<boolean> {
  return asker ? asker(sandboxes) : Promise.resolve(true);
}

/** Window event: the app's remove of a sandbox started (`removing`) or ended. */
export const REMOVING_EVENT = "nsb-sandbox-removing";
export type RemovingDetail = { name: string; removing: boolean };

/**
 * Runs the app's remove of `name` (`fn`), telling the Workspace from its
 * start to its end (`REMOVING_EVENT`): the file of that sandbox in the
 * editor drawer is read-only meanwhile, the stop before the remove
 * included (the core refuses a save throughout: `edit_file::refuse_removing`).
 */
export async function whileRemoving<T>(name: string, fn: () => Promise<T>): Promise<T> {
  const tell = (removing: boolean) =>
    window.dispatchEvent(new CustomEvent<RemovingDetail>(REMOVING_EVENT, { detail: { name, removing } }));
  tell(true);
  try {
    return await fn();
  } finally {
    tell(false);
  }
}

/** Whether to go on closing or quitting: nothing unsaved, or saved / discarded after `ask`. */
export async function mayLeave(dirty: boolean, ask: () => Promise<boolean>): Promise<boolean> {
  return !dirty || (await ask());
}

let told: boolean | null = null;

/** Tell the core whether the drawer has unsaved edits (⌘Q asks then); only a change is sent. */
export function reportUnsaved(unsaved: boolean): void {
  if (told === unsaved) return;
  told = unsaved;
  call<void>("quit_guard_set", { unsaved }).catch((err: unknown) => {
    told = null;
    console.info(`nanosb: ⌘Q does not know of unsaved edits: ${toApiError(err).message}`);
  });
}

export interface QuitDeps {
  /** The drawer has unsaved edits now. */
  dirty: () => boolean;
  /** Save / Discard / Cancel; whether to go on. */
  ask: () => Promise<boolean>;
  /** Whether a `/discard` runs, which the app waits for before it goes (`discards_run`). */
  waits: () => Promise<boolean>;
  /** Quit the app (`app_quit`). */
  quit: () => Promise<void>;
}

/**
 * Close of the window: held while the user is asked, cancelled by Cancel
 * (Tauri destroys the window after the handler unless it was prevented).
 * While a `/discard` runs the app quits with the window still there: the
 * core waits for it, says so in the window, and goes then.
 */
export async function onClose(event: { preventDefault(): void }, deps: QuitDeps): Promise<void> {
  if (!(await mayLeave(deps.dirty(), deps.ask))) return event.preventDefault();
  if (!(await deps.waits())) return;
  event.preventDefault();
  await deps.quit();
}

/** ⌘Q with unsaved edits (`app://quit-asked`): quit after Save or Discard. */
export async function onQuitAsked(deps: QuitDeps): Promise<void> {
  if (await mayLeave(deps.dirty(), deps.ask)) await deps.quit();
}

/** Follow the window's close and the core's Quit; the returned function stops it. */
export async function installQuitGuard(deps: QuitDeps): Promise<() => void> {
  const un: UnlistenFn[] = [];
  try {
    un.push(await getCurrentWindow().onCloseRequested((e) => onClose(e, deps)));
    un.push(await listen(QUIT_EVENT, () => void onQuitAsked(deps)));
  } catch (err) {
    console.warn(`nanosb: closing does not ask about unsaved edits: ${toApiError(err).message}`);
  }
  return () => {
    for (const u of un) u();
  };
}

/** Whether a `/discard` runs (`discards_run`); a core that can't say so holds no window. */
export function discardsRun(): Promise<boolean> {
  return call<boolean>("discards_run").catch(() => false);
}

/** Quit now (`app_quit`): after the edits were saved or discarded. */
export function appQuit(): Promise<void> {
  return call<void>("app_quit");
}
