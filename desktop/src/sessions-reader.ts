/**
 * How a view of a pane's saved conversations (the sandbox panel's Sessions,
 * the Conversations sheet) keeps its list in step with the agent: it reads
 * `pane_sessions` when the app says the pane's conversations changed
 * (`app://pane-sessions`, sessions_watch.rs), one read at a time, and only
 * while the view shows.
 */
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { SessionList } from "./ipc/bindings/SessionList";
import { onPaneSessions, paneSessions, toApiError } from "./ipc/client";

/** What the reader asks of and tells its view. */
export interface SessionsView {
  /** The pane read now (below 0: none). */
  paneId: () => number;
  /** The view shows: reads wait until it does. */
  showing: () => boolean;
  got: (list: SessionList) => void;
  /** A failure to show (one that says nothing new is kept back, {@link SHOWN_AFTER}). */
  failed: (err: unknown) => void;
}

/** An unasked read that fails keeps the last good list until this many failed in a row. */
export const SHOWN_AFTER = 3;
/** After a failure kept back the list is read again, this much later. */
export const RETRY_MS = 1000;
/** A list that left older conversations out (`partial`) is read again this soon, until it is whole. */
export const MORE_MS = 250;

export class SessionsReader {
  /** A read is in flight. */
  private busy = false;
  /** The list may have changed since the last read began. */
  private due = false;
  /** Bumped by {@link drop}: the answer in flight is not shown. */
  private gen = 0;
  private connected = false;
  /** The user asked for the next answer (Refresh, Try again): a failure shows. */
  private asked = false;
  /** The pane whose last good list the view shows; -1: none. */
  private good = -1;
  /** Failures since the last good list. */
  private failures = 0;
  private retry: ReturnType<typeof setTimeout> | null = null;
  private unlisten: UnlistenFn | null = null;

  constructor(private readonly view: SessionsView) {}

  /** Follow the app's event (from `connectedCallback`). */
  async connect(): Promise<void> {
    this.connected = true;
    try {
      const un = await onPaneSessions((id) => {
        if (id === this.view.paneId()) this.changed();
      });
      if (this.connected && this.unlisten === null) this.unlisten = un;
      else un();
    } catch (err) {
      // Refresh still reads it.
      console.warn(`nanosb: live conversations unavailable: ${toApiError(err).message}`);
    }
  }

  disconnect(): void {
    this.connected = false;
    this.drop();
    this.due = false;
    this.stopRetry();
    this.unlisten?.();
    this.unlisten = null;
  }

  /** The list may differ: read it now, once after the read in flight, or when the view shows again ({@link resume}). */
  changed(): Promise<void> {
    this.due = true;
    return this.resume();
  }

  /** {@link changed}, asked for by the user: a failure is shown. */
  refresh(): Promise<void> {
    this.asked = true;
    return this.changed();
  }

  private stopRetry(): void {
    if (this.retry !== null) clearTimeout(this.retry);
    this.retry = null;
  }

  /** An answer for pane `id`: shown, unless it is a failure that can wait. */
  private answer(id: number, list: SessionList | null, err: unknown): void {
    if (list?.partial) this.retry = setTimeout(() => void this.changed(), MORE_MS);
    // Nothing found yet in what one read may take: the next reads tell.
    if (list?.partial && list.supported && !list.readable) return;
    const ok = list !== null && (!list.supported || list.readable);
    if (ok) {
      this.good = id;
      this.failures = 0;
      this.asked = false;
      this.view.got(list);
      return;
    }
    this.failures++;
    if (!this.asked && this.good === id && this.failures < SHOWN_AFTER) {
      this.retry = setTimeout(() => void this.changed(), RETRY_MS);
      return;
    }
    this.asked = false;
    this.good = -1;
    if (list !== null) this.view.got(list);
    else this.view.failed(err);
  }

  /** The answer in flight is out of date (another pane, a newer list at hand). */
  drop(): void {
    this.gen++;
  }

  /** Read what is due, if anything. */
  async resume(): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    try {
      while (this.due && this.connected && this.view.showing() && this.view.paneId() >= 0) {
        this.due = false;
        this.stopRetry();
        const gen = this.gen;
        const id = this.view.paneId();
        const current = () => gen === this.gen && id === this.view.paneId();
        try {
          const list = await paneSessions(id);
          if (current()) this.answer(id, list, null);
        } catch (err) {
          if (current()) this.answer(id, null, err);
        }
      }
    } finally {
      this.busy = false;
    }
  }
}

/** The button of a conversation's row (`data-session`) that has the keyboard focus. */
export interface RowFocus {
  session: string;
  selector: string;
}

/** Which row button of `root` has the focus (from `willUpdate`, before a new list is drawn). */
export function rowFocus(root: ShadowRoot | null): RowFocus | null {
  const el = root?.activeElement;
  const session = el?.closest<HTMLElement>("[data-session]")?.dataset.session;
  if (!el || session === undefined) return null;
  return { session, selector: [el.localName, ...el.classList].join(".") };
}

/**
 * After the new list is drawn: the focus stays on that conversation's
 * button wherever its row is now; when the button is gone or off, it goes
 * to `fallback` (never out of the view).
 */
export function restoreRowFocus(root: ShadowRoot | null, was: RowFocus | null, fallback: string): void {
  if (!root || !was) return;
  const row = [...root.querySelectorAll<HTMLElement>("[data-session]")].find((r) => r.dataset.session === was.session);
  const button = row?.querySelector<HTMLElement & { disabled?: boolean }>(was.selector);
  const target = button && !button.disabled ? button : root.querySelector<HTMLElement>(fallback);
  if (target && root.activeElement !== target) target.focus();
}
