import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/toast";
import type { NsbToast } from "@nanosandbox/ui/toast";
import { NOTIFY_MS, OPEN_BELL_EVENT, noticeStore, sticky, type Notice, type NoticeStore } from "../notices";

/** How many toasts show at once; older ones collapse into "+N more". */
export const MAX_TOASTS = 3;

/**
 * The app's one toaster (sketch `toast-variants.html`, variant A), mounted
 * once by `nsb-shell`: every `notify()` shows here, bottom right, 12 px from
 * the right edge and just above the status bar, newest at the bottom. At most
 * {@link MAX_TOASTS} show; a "+N more" button above them opens the bell.
 * Success and info without an action hide after 4 s (paused while hovered or
 * focused); warnings, errors and toasts with an action stay until dismissed.
 * The toasts are the kit's `nsb-toast` (role=status, role=alert for errors;
 * reduced motion fades only). This is the only place that draws `nsb-toast`.
 */
export class NsbAppToaster extends LitElement {
  static properties = {
    active: { state: true }
  };

  /** The store it follows (the app's one by default). */
  store: NoticeStore = noticeStore;
  /** Toasts not dismissed yet, oldest first. */
  active: Notice[] = [];

  private unsubscribe: (() => void) | null = null;

  static styles = css`
    nsb-toaster {
      /* Above the 24 px status bar, 12 px in from the right (sketch A). */
      inset: auto 12px 34px auto;
      z-index: 60;
    }
    nsb-toast.warning {
      --_bar: var(--warn);
    }
    .more {
      align-self: flex-end;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.unsubscribe = this.store.subscribe((n) => n && this.push(n));
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unsubscribe?.();
    this.unsubscribe = null;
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

  private run(n: Notice, e: Event): void {
    n.action?.run();
    if (e.currentTarget instanceof Element) e.currentTarget.closest<NsbToast>("nsb-toast")?.dismiss();
  }

  render() {
    const shown = this.active.slice(-MAX_TOASTS);
    const more = this.active.length - shown.length;
    if (shown.length === 0) return nothing;
    return html`<nsb-toaster>
      ${more > 0
        ? html`<nsb-button class="more" size="sm" variant="outline" @click=${() => window.dispatchEvent(new CustomEvent(OPEN_BELL_EVENT))}
            >+${more} more</nsb-button
          >`
        : nothing}
      ${repeat(
        shown,
        (n) => n.id,
        (n) => html`<nsb-toast
          class=${n.tone}
          data-id=${n.id}
          .tone=${n.tone === "warning" ? "info" : n.tone}
          .heading=${n.title}
          .message=${n.detail ?? ""}
          .duration=${autoHides(n) ? NOTIFY_MS : 0}
          @close=${() => this.drop(n.id)}
          >${n.action
            ? html`<nsb-button slot="action" size="sm" variant="outline" @click=${(e: Event) => this.run(n, e)}>${n.action.label}</nsb-button>`
            : nothing}</nsb-toast
        >`
      )}
    </nsb-toaster>`;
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
