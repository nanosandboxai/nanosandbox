import { LitElement, html, nothing, render } from "lit";
import { repeat } from "lit/directives/repeat.js";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/toast";
import type { NsbToast, NsbToaster } from "@nanosandbox/ui/toast";
import { NOTIFY_MS, OPEN_BELL_EVENT, noticeHeading, noticeStore, sticky, type Notice, type NoticeStore } from "../notices";

/** How many toasts show at once; older ones collapse into "+N more". */
export const MAX_TOASTS = 3;

/** How long "Copied" stays on an error toast's Copy details button. */
export const COPIED_MS = 1500;

/** What an error toast's Copy details puts on the clipboard: the raw error the bell keeps, else the words shown. */
export function errorDetails(n: Notice): string {
  return n.raw ?? [n.title, n.detail].filter(Boolean).join("\n");
}

/** What can open a modal: the toaster looks again after each. */
const INTERACTIONS = ["click", "keyup", "focusin"] as const;

/** A kit modal (`nsb-dialog` / `nsb-sheet`, opened with `showModal()`). */
type Modal = HTMLElement & { open: boolean };

/** The open kit modals under `root` (shadow roots included), in tree order. */
export function openModals(root: ParentNode): Modal[] {
  const found: Modal[] = [];
  const walk = (node: ParentNode): void => {
    for (const el of node.querySelectorAll("*")) {
      if ((el.localName === "nsb-dialog" || el.localName === "nsb-sheet") && "open" in el && el.open === true && el instanceof HTMLElement) {
        found.push(el as Modal);
      }
      if (el.shadowRoot) walk(el.shadowRoot);
    }
  };
  walk(root);
  return found;
}

/**
 * The app's one toaster (sketch `toast-variants.html`, variant A), mounted
 * once by `nsb-shell`: every `notify()` shows here, bottom right, 12 px from
 * the right edge and just above the status bar, newest at the bottom. At most
 * {@link MAX_TOASTS} show; a "+N more" button above them opens the bell.
 * Success and info without an action hide after 4 s (paused while hovered or
 * focused); warnings, errors and toasts with an action stay until dismissed.
 * The toasts are the kit's `nsb-toast` (role=status, role=alert for errors;
 * reduced motion fades only). This is the only place that draws `nsb-toast`.
 * An error toast also has **Copy details**: it copies the raw error the
 * bell keeps (`Notice.raw`) and says "Copied" for a moment.
 *
 * Above modals: the stack (`nsb-toaster`) is a manual popover, so it is in
 * the top layer, shown again on every new toast and after a click, key or
 * focus change that opened a modal, so it stays above the newest modal.
 *
 * A modal makes everything outside it inert, so while one is open the stack
 * lives in that modal's light DOM (its `actions` slot, a sheet's default
 * slot): a flat-tree descendant of the modal, not inert, still drawn from
 * the top layer at the bottom right. It comes back here when the modal
 * closes. A toast's own `close` (it bubbles and is composed) stops at the
 * stack, so it never reaches the modal and closes it.
 */
export class NsbAppToaster extends LitElement {
  static properties = {
    active: { state: true }
  };

  /** The store it follows (the app's one by default). */
  store: NoticeStore = noticeStore;
  /** Toasts not dismissed yet, oldest first. */
  active: Notice[] = [];

  /** The stack, rendered here by hand so it can move into an open modal. */
  private readonly stack: NsbToaster = document.createElement("nsb-toaster");
  /** Error toasts whose Copy details just ran: what its button says now. */
  private readonly copied = new Map<number, string>();
  /** The modal the stack is in, or null when it is home. */
  private host: Modal | null = null;
  private unsubscribe: (() => void) | null = null;
  /**
   * After a click, key or focus change (what opens a modal), let a modal
   * that opened since take the stack. Nothing moves while the newest modal
   * is the one it is in, so a click on a toast is never disturbed.
   */
  private readonly onInteraction = () => {
    if (this.active.length === 0) return;
    setTimeout(() => {
      if (this.active.length > 0 && (openModals(document).at(-1) ?? null) !== this.host) this.place();
    }, 0);
  };
  /** The modal itself closed (not something inside it): the stack goes home. */
  private readonly onModalClose = (e: Event) => {
    if (e.target !== e.currentTarget) return;
    // Its dialog stays up for the leave motion; the stack goes home now.
    this.place(true);
  };
  /**
   * A toast's `close` bubbles (composed): stop it at the stack, after the
   * toast's own listener ran (target phase), so a modal holding the stack
   * never takes it for its own close.
   */
  private readonly onToastClose = (e: Event) => {
    if (e.target instanceof Element && e.target.localName === "nsb-toast") e.stopPropagation();
  };

  constructor() {
    super();
    // Above the 24 px status bar, 12 px in from the right (sketch A).
    this.stack.style.inset = "auto 12px 34px auto";
    this.stack.setAttribute("popover", "manual");
    this.stack.addEventListener("close", this.onToastClose);
  }

  /** No shadow root of its own: the stack is a plain child (or a modal's). */
  protected createRenderRoot(): HTMLElement {
    return this;
  }

  connectedCallback(): void {
    super.connectedCallback();
    this.unsubscribe = this.store.subscribe((n) => n && this.push(n));
    for (const type of INTERACTIONS) window.addEventListener(type, this.onInteraction, true);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.copied.clear();
    this.unsubscribe?.();
    this.unsubscribe = null;
    for (const type of INTERACTIONS) window.removeEventListener(type, this.onInteraction, true);
    this.host?.removeEventListener("close", this.onModalClose);
    this.host = null;
    this.stack.remove();
  }

  /** Add `n`; hidden toasts that would have hidden themselves anyway are dropped (the bell keeps them). */
  private push(n: Notice): void {
    const next = [...this.active, n];
    const hidden = next.length - MAX_TOASTS;
    this.active = hidden > 0 ? next.filter((t, i) => i >= hidden || !autoHides(t)) : next;
  }

  private drop(id: number): void {
    this.active = this.active.filter((t) => t.id !== id);
  }

  /** Copy `n`'s details; the button says "Copied" (or why not) for {@link COPIED_MS}. */
  private async copy(n: Notice): Promise<void> {
    try {
      await navigator.clipboard.writeText(errorDetails(n));
      this.copied.set(n.id, "Copied");
    } catch (err) {
      console.warn(`nanosb: could not copy the error details: ${err instanceof Error ? err.message : String(err)}`);
      this.copied.set(n.id, "Could not copy");
    }
    this.requestUpdate();
    setTimeout(() => {
      this.copied.delete(n.id);
      this.requestUpdate();
    }, COPIED_MS);
  }

  private run(n: Notice, e: Event): void {
    n.action?.run();
    if (e.currentTarget instanceof Element) e.currentTarget.closest<NsbToast>("nsb-toast")?.dismiss();
  }

  /**
   * Put the stack where it is not inert (the newest open modal, else here)
   * and show it on top of the top layer. `leaving`: the current modal is
   * closing, so it does not count.
   */
  private place(leaving = false): void {
    const modals = this.isConnected ? openModals(document).filter((m) => !(leaving && m === this.host)) : [];
    const target = this.active.length === 0 ? null : (modals.at(-1) ?? null);
    if (target !== this.host) {
      this.host?.removeEventListener("close", this.onModalClose);
      this.host = target;
      target?.addEventListener("close", this.onModalClose);
    }
    if (this.active.length === 0) {
      if (this.stack.isConnected) this.stack.remove();
      return;
    }
    const parent: HTMLElement = target ?? this;
    this.stack.slot = target?.localName === "nsb-dialog" ? "actions" : "";
    if (this.stack.parentElement !== parent) parent.append(this.stack);
    if (typeof this.stack.showPopover !== "function") return;
    if (this.stack.matches(":popover-open")) this.stack.hidePopover();
    this.stack.showPopover();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    const shown = this.active.slice(-MAX_TOASTS);
    const more = this.active.length - shown.length;
    render(
      html`${more > 0
        ? html`<nsb-button
            style="align-self: flex-end"
            class="more"
            size="sm"
            variant="outline"
            @click=${() => window.dispatchEvent(new CustomEvent(OPEN_BELL_EVENT))}
            >+${more} more</nsb-button
          >`
        : nothing}
      ${repeat(
        shown,
        (n) => n.id,
        (n) => html`<nsb-toast
          class=${n.tone}
          data-id=${n.id}
          .tone=${n.tone}
          .heading=${noticeHeading(n)}
          .message=${n.detail ?? n.link ?? ""}
          .duration=${autoHides(n) ? NOTIFY_MS : 0}
          @close=${() => this.drop(n.id)}
          >${n.action
            ? html`<nsb-button slot="action" size="sm" variant="outline" @click=${(e: Event) => this.run(n, e)}>${n.action.label}</nsb-button>`
            : nothing}${n.tone === "error"
            ? html`<nsb-button class="copy" slot="action" size="sm" variant=${n.action ? "ghost" : "outline"} aria-live="polite" @click=${() => void this.copy(n)}
                >${this.copied.get(n.id) ?? "Copy details"}</nsb-button
              >`
            : nothing}</nsb-toast
        >`
      )}`,
      this.stack
    );
    const before = changed.get("active");
    const grew = Array.isArray(before) && this.active.some((n) => !before.includes(n));
    // A new toast: raise the stack above everything shown since; a dismissal only re-homes it.
    if (grew || this.active.length === 0 || !this.stack.isConnected) this.place();
  }

  render() {
    return nothing;
  }
}

/** success / info with nothing to click hide themselves. */
export function autoHides(n: Notice): boolean {
  return !sticky(n.tone) && !n.action;
}

customElements.define("nsb-app-toaster", NsbAppToaster);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-app-toaster": NsbAppToaster;
  }
}
