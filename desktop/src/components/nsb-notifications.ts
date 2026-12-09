import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { ago } from "../format";
import { noticeStore, type Notice, type NoticeStore } from "../notices";
import { barIcon, barIconStyles } from "./icons";
import { toolbarStyles } from "./toolbar.styles";

/**
 * The toolbar's bell (Variant A): a badge dot while a notice is unread, and
 * a popover listing this session's notices, newest first — background ones
 * from the core (startup cleanup, reconcile results, …) and errors the app
 * reported. Opening it marks them read; Esc or an outside click closes it.
 */
export class NsbNotifications extends LitElement {
  static properties = {
    open: { state: true },
    items: { state: true },
    unread: { state: true }
  };

  /** The store it shows (the app's one by default). */
  store: NoticeStore = noticeStore;
  open = false;
  items: Notice[] = [];
  unread = 0;

  private unsubscribe: (() => void) | null = null;

  static styles = [
    toolbarStyles,
    barIconStyles,
    css`
      ${boxSizing}
      :host {
        position: relative;
        display: inline-flex;
        flex: none;
      }
      .bell {
        position: relative;
      }
      .badge {
        position: absolute;
        top: 3px;
        right: 4px;
        width: 7px;
        height: 7px;
        border-radius: 50%;
        background: var(--accent);
        box-shadow: 0 0 0 2px var(--bg-header);
      }
      .menu {
        right: 0;
        width: 320px;
        max-height: 360px;
        overflow: auto;
      }
      .head {
        display: flex;
        align-items: center;
        padding: 4px 8px 6px;
        border-bottom: 1px solid var(--border-subtle);
        margin-bottom: 4px;
        font-weight: 600;
        font-size: 12.5px;
      }
      .head .d {
        margin-left: auto;
        color: var(--text-muted);
        font: 400 11px var(--sans);
      }
      .n {
        display: flex;
        gap: 8px;
        padding: 6px 8px;
        font-size: 12px;
        border-radius: 6px;
      }
      .n i {
        flex: none;
        width: 7px;
        height: 7px;
        margin-top: 6px;
        border-radius: 50%;
        background: var(--accent-2);
      }
      .n.error i {
        background: var(--err);
      }
      .n p {
        margin: 0;
        flex: 1;
        min-width: 0;
        overflow-wrap: anywhere;
      }
      .n time {
        flex: none;
        color: var(--text-muted);
        font-size: 11px;
      }
      .empty {
        padding: 10px 8px;
        color: var(--text-muted);
        font-size: 12px;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.sync();
    this.unsubscribe = this.store.subscribe(() => this.sync());
    void this.store.start();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unsubscribe?.();
    this.unsubscribe = null;
  }

  private sync(): void {
    this.items = this.store.items;
    this.unread = this.open ? 0 : this.store.unread;
    if (this.open) this.store.markRead();
  }

  private toggle(): void {
    this.open = !this.open;
    if (this.open) this.store.markRead();
    this.sync();
  }

  /** Close, then give focus back to the button that opened it. */
  private async close(): Promise<void> {
    this.open = false;
    await this.updateComplete;
    this.renderRoot.querySelector<HTMLButtonElement>(".bell")?.focus();
  }

  private renderMenu() {
    if (!this.open) return nothing;
    const now = Date.now();
    return html`<div class="backdrop" @click=${() => (this.open = false)}></div>
      <div
        class="menu"
        role="dialog"
        aria-label="Notifications"
        tabindex="-1"
        @keydown=${(e: KeyboardEvent) => {
          // Nothing in the list takes focus: Tab stays here (the focus trap).
          if (e.key === "Tab") e.preventDefault();
          if (e.key !== "Escape") return;
          e.preventDefault();
          e.stopPropagation();
          void this.close();
        }}
      >
        <div class="head">Notifications<span class="d">${this.items.length > 0 ? `${this.items.length} this session` : ""}</span></div>
        ${this.items.length === 0
          ? html`<div class="empty">No notifications yet.</div>`
          : this.items.map(
              (n) => html`<div class="n ${n.kind}" role=${n.kind === "error" ? "alert" : "status"}>
                <i aria-hidden="true"></i>
                <p>${n.text}</p>
                <time>${ago(n.at, now) ?? ""}</time>
              </div>`
            )}
      </div>`;
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("open") && this.open) this.renderRoot.querySelector<HTMLElement>(".menu")?.focus();
  }

  render() {
    const label = this.unread > 0 ? `Notifications (${this.unread} unread)` : "Notifications";
    return html`<button
        class="btn icon bell"
        title=${label}
        aria-label=${label}
        aria-haspopup="dialog"
        aria-expanded=${this.open ? "true" : "false"}
        @click=${() => this.toggle()}
      >
        ${barIcon("bell")}${this.unread > 0 ? html`<span class="badge" aria-hidden="true"></span>` : nothing}
      </button>
      ${this.renderMenu()}`;
  }
}

customElements.define("nsb-notifications", NsbNotifications);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-notifications": NsbNotifications;
  }
}
