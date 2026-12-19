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
  failed: (err: unknown) => void;
}

export class SessionsReader {
  /** A read is in flight. */
  private busy = false;
  /** The list may have changed since the last read began. */
  private due = false;
  /** Bumped by {@link drop}: the answer in flight is not shown. */
  private gen = 0;
  private connected = false;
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
    this.unlisten?.();
    this.unlisten = null;
  }

  /** The list may differ: read it now, once after the read in flight, or when the view shows again ({@link resume}). */
  changed(): Promise<void> {
    this.due = true;
    return this.resume();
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
        const gen = this.gen;
        const id = this.view.paneId();
        const current = () => gen === this.gen && id === this.view.paneId();
        try {
          const list = await paneSessions(id);
          if (current()) this.view.got(list);
        } catch (err) {
          if (current()) this.view.failed(err);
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
