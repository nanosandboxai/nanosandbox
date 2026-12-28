// The app's one place for notifications. `notify()` is the only way a page
// tells the user that something finished or failed: the shell's toaster
// (bottom right, above the status bar) shows it, and the toolbar's bell keeps
// it in this session's history. Background notices from the core
// (`app://notice`, plus the ones raised before the page loaded: orphan-clone
// cleanup, reconcile results, settings fallbacks, commit-poller messages)
// go the same way, as info. Nothing is persisted.
//
// Never put a secret or provider key value in a notification: name the key.
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onNotice, startupNotices, toApiError } from "./ipc/client";

/** success / info hide after {@link NOTIFY_MS}; warning / error stay until dismissed. */
export type NoticeTone = "success" | "info" | "warning" | "error";

/** One button on the toast (and in the bell): "Open storage", "Retry". */
export interface NoticeAction {
  label: string;
  run: () => void;
}

export interface NotifyOptions {
  tone: NoticeTone;
  /** One plain sentence, no trailing period: "Volume pgdata created". */
  title: string;
  /** A second line: what to do, or the numbers ("785 MB free, 2 GB needed."). */
  detail?: string;
  action?: NoticeAction;
  /** Who reported it ("volumes", "core"); not shown. */
  source?: string;
  /** The raw error (`code: message`), shown only in the bell's entry. */
  raw?: string;
  /** The sandbox or agent it is about ("gemini"): a chip on the bell's card, after the title in a toast. */
  subject?: string;
  /** A URL it carries (a sign-in link): one truncated line on the bell's card, with Copy. */
  link?: string;
}

export interface Notice extends NotifyOptions {
  id: number;
  /** When it arrived (ms since the epoch). */
  at: number;
}

/** Called with the new notice, or null when the read state or the list changed. */
export type NoticeListener = (added: Notice | null) => void;

/** How many notices the bell keeps (newest first). */
export const MAX_NOTICES = 50;

/** How long a success or info toast stays up (paused while hovered or focused). */
export const NOTIFY_MS = 4000;

/** Whether a toast of `tone` stays until dismissed. */
export function sticky(tone: NoticeTone): boolean {
  return tone === "warning" || tone === "error";
}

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

  /** Show `o` (toast) and keep it in the bell. */
  notify(o: NotifyOptions): Notice {
    const notice: Notice = { ...o, id: this.nextId++, at: Date.now() };
    this.items = [notice, ...this.items].slice(0, MAX_NOTICES);
    this.unread++;
    for (const l of [...this.listeners]) l(notice);
    return notice;
  }

  /** A background notice from the core: info, once per text. */
  background(text: string): void {
    if (this.seen.has(text)) return;
    this.seen.add(text);
    this.notify({ tone: "info", title: text, source: "core" });
  }

  /** Drop one notice from the bell (its card's ×). */
  dismiss(id: number): void {
    const before = this.items.length;
    this.items = this.items.filter((n) => n.id !== id);
    if (this.items.length === before) return;
    for (const l of [...this.listeners]) l(null);
  }

  /** Drop every notice from the bell ("Clear all"). */
  clear(): void {
    if (this.items.length === 0 && this.unread === 0) return;
    this.items = [];
    this.unread = 0;
    for (const l of [...this.listeners]) l(null);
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
      this.unlisten = await onNotice((text) => this.background(text));
    } catch (err) {
      console.warn(`nanosb: cannot follow notices: ${toApiError(err).message}`);
    }
    try {
      for (const text of await startupNotices()) this.background(text);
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

/**
 * Tell the user something finished or failed: a toast at the bottom right,
 * kept in the bell. For a caught error use `notifyError` (`errors.ts`),
 * which words it plainly.
 */
export function notify(o: NotifyOptions): Notice {
  return noticeStore.notify(o);
}

/**
 * `notify` a message the core wrote as text (a command's reply, a teardown
 * report): its first line is the title (without a final period), the rest
 * the detail.
 */
export function notifyText(text: string, tone: NoticeTone, source = "workspace"): Notice {
  const [first = "", ...rest] = text.trim().split("\n");
  const detail = rest.join("\n").trim();
  return notify({ tone, title: first.trim().replace(/\.$/, ""), detail: detail === "" ? undefined : detail, source });
}

/** A notice's one-line heading: the title, then its subject ("Sign-in link detected · gemini"). */
export function noticeHeading(n: NotifyOptions): string {
  return n.subject ? `${n.title} · ${n.subject}` : n.title;
}

/**
 * Whether a notice waits on the user (a warning, an error, or one with an
 * action): the bell draws its card with the accent rail and lists it first.
 */
export function needsUser(n: NotifyOptions): boolean {
  return sticky(n.tone) || n.action !== undefined;
}

/** Ask the toolbar's bell to open (the toaster's "+N more"). */
export const OPEN_BELL_EVENT = "nsb-open-notifications";
