// This session's notices, kept in memory for the toolbar's bell: background
// notices from the core (`app://notice`, plus the ones raised before the page
// loaded: orphan-clone cleanup, reconcile results, settings fallbacks,
// commit-poller messages) and errors the shell reports (a failed action, the
// runtime going away). Nothing is persisted.
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onNotice, startupNotices, toApiError } from "./ipc/client";

/** A background notice from the core, or an error the app reported. */
export type NoticeKind = "notice" | "error";

export interface Notice {
  id: number;
  text: string;
  kind: NoticeKind;
  /** When it arrived (ms since the epoch). */
  at: number;
}

/** Called with the new notice, or null when the read state changed. */
export type NoticeListener = (added: Notice | null) => void;

/** How many notices the bell keeps (newest first). */
export const MAX_NOTICES = 50;

export class NoticeStore {
  /** Newest first. */
  items: Notice[] = [];
  /** How many arrived since the bell was last opened. */
  unread = 0;

  private nextId = 1;
  /** Background notice texts already kept (the live event and the startup list overlap). */
  private readonly seen = new Set<string>();
  private readonly listeners = new Set<NoticeListener>();
  private started: Promise<void> | null = null;
  private unlisten: UnlistenFn | null = null;

  /** Keep `text`; a background notice whose text was already kept is ignored. */
  add(text: string, kind: NoticeKind = "notice"): void {
    if (kind === "notice") {
      if (this.seen.has(text)) return;
      this.seen.add(text);
    }
    const notice: Notice = { id: this.nextId++, text, kind, at: Date.now() };
    this.items = [notice, ...this.items].slice(0, MAX_NOTICES);
    this.unread++;
    for (const l of [...this.listeners]) l(notice);
  }

  /** The bell was opened: nothing is unread. */
  markRead(): void {
    if (this.unread === 0) return;
    this.unread = 0;
    for (const l of [...this.listeners]) l(null);
  }

  /**
   * Follow additions (and read-state changes). With `replay`, the notices
   * kept so far are passed first, oldest first. Returns the unsubscribe.
   */
  subscribe(listener: NoticeListener, replay = false): () => void {
    this.listeners.add(listener);
    if (replay) for (const n of [...this.items].reverse()) listener(n);
    return () => this.listeners.delete(listener);
  }

  /** Listen for `app://notice`, then take the startup ones (once per page). */
  start(): Promise<void> {
    this.started ??= this.listen();
    return this.started;
  }

  private async listen(): Promise<void> {
    try {
      this.unlisten = await onNotice((text) => this.add(text));
    } catch (err) {
      console.warn(`nanosb: cannot follow notices: ${toApiError(err).message}`);
    }
    try {
      for (const text of await startupNotices()) this.add(text);
    } catch (err) {
      console.warn(`nanosb: could not read startup notices: ${toApiError(err).message}`);
    }
  }

  /** Forget everything and stop listening (tests). */
  reset(): void {
    this.unlisten?.();
    this.unlisten = null;
    this.started = null;
    this.items = [];
    this.unread = 0;
    this.seen.clear();
    this.listeners.clear();
  }
}

/** The app's one notice store. */
export const noticeStore = new NoticeStore();
