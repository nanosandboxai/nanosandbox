import { LitElement, css, html, nothing } from "lit";
import { boxSizing, buttonStyles } from "../styles/shared";
import { ago } from "../format";
import { OPEN_BELL_EVENT, needsUser, noticeStore, type Notice, type NoticeStore } from "../notices";
import { barIcon, barIconStyles, iconButtonStyles } from "./icons";
import { toolbarStyles } from "./toolbar.styles";

/** How long a card's Copy link says "Copied". */
export const LINK_COPIED_MS = 1500;

/** The bell's order: notices that wait on the user first, then newest first. */
export function bellOrder(items: readonly Notice[]): Notice[] {
  return [...items.filter(needsUser), ...items.filter((n) => !needsUser(n))];
}

/**
 * The bell at the menu's foot: a badge dot while a notice is unread, and a
 * popover, above it, of
 * this session's notifications as action cards (notifications-variants.html,
 * option B): every `notify()` (the toaster shows them too) and the core's
 * background notices (startup cleanup, reconcile results, …). A card has its
 * tone dot, the title, the sandbox it is about as a chip, the time, one line
 * of detail, a link as one truncated mono line, and its action (plus Copy for
 * a link). Cards that wait on the user (warnings, errors, an action) carry an
 * accent rail and come first. Hovering a card shows × to dismiss it; "Clear
 * all" empties the list. An error's card keeps the raw `code: message` under
 * its plain words. Opening it marks them read; Esc or an outside click
 * closes it; Tab cycles through its buttons; the toaster's "+N more" opens it.
 */
export class NsbNotifications extends LitElement {
  static properties = {
    open: { state: true },
    items: { state: true },
    unread: { state: true },
    copied: { state: true }
  };

  /** The store it shows (the app's one by default). */
  store: NoticeStore = noticeStore;
  open = false;
  items: Notice[] = [];
  unread = 0;
  /** The card whose Copy link just ran. */
  copied: number | null = null;

  private unsubscribe: (() => void) | null = null;
  private copiedTimer: ReturnType<typeof setTimeout> | undefined;
  private readonly onOpenRequest = () => {
    if (!this.open) this.toggle();
  };

  static styles = [
    toolbarStyles,
    buttonStyles,
    barIconStyles,
    iconButtonStyles,
    css`
      ${boxSizing}
      :host {
        position: relative;
        display: inline-flex;
        flex: none;
      }
      /* Beside the account button: small and quiet, no box of its own. */
      .bell {
        position: relative;
        width: 32px;
        height: 32px;
        border-color: transparent;
        background: transparent;
      }
      .bell:hover {
        background: rgba(var(--text-rgb), 0.07);
      }
      .badge {
        position: absolute;
        top: 5px;
        right: 6px;
        width: 7px;
        height: 7px;
        border-radius: 50%;
        background: var(--accent);
        box-shadow: 0 0 0 2px var(--bg-surface);
      }
      /* Fixed, so that the menu's panel does not cut it off (placed in place()). */
      .backdrop {
        z-index: 45;
      }
      .menu {
        position: fixed;
        top: auto;
        z-index: 46;
        width: 380px;
        max-height: min(460px, calc(100vh - 100px));
        padding: 0;
        display: flex;
        flex-direction: column;
        overflow: hidden;
        outline: 0;
      }
      .head {
        flex: none;
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 10px 12px 9px 14px;
        border-bottom: 1px solid var(--border-subtle);
        font-weight: 600;
        font-size: var(--fs-md);
      }
      .head .d {
        color: var(--text-muted);
        font: 400 var(--fs-xs) var(--sans);
      }
      .ghost {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        border: 0;
        border-radius: var(--radius-sm);
        background: transparent;
        color: var(--text-muted);
        padding: 3px 6px;
        font: 500 var(--fs-xs) var(--sans);
        cursor: pointer;
      }
      .ghost:hover,
      .ghost:focus-visible {
        background: rgba(var(--text-rgb), 0.07);
        color: var(--text);
        outline: 0;
      }
      .head .ghost {
        margin-left: auto;
      }
      .list {
        flex: 1;
        min-height: 0;
        overflow: auto;
        display: flex;
        flex-direction: column;
        gap: 8px;
        padding: 10px;
      }
      .n {
        position: relative;
        padding: 10px 12px;
        border: 1px solid var(--border);
        border-radius: var(--radius-md);
        background: var(--bg-surface);
        font-size: var(--fs-sm);
      }
      .n.need {
        border-color: rgba(var(--accent-2-rgb), 0.45);
        box-shadow: inset 3px 0 0 var(--accent-2);
      }
      .n.need.warning {
        border-color: rgba(var(--warn-rgb), 0.45);
        box-shadow: inset 3px 0 0 var(--warn);
      }
      .n.need.error {
        border-color: rgba(var(--err-rgb), 0.5);
        box-shadow: inset 3px 0 0 var(--err);
      }
      .r1 {
        display: flex;
        align-items: center;
        gap: 7px;
        min-width: 0;
        padding-right: 18px;
      }
      .r1 i {
        flex: none;
        width: 7px;
        height: 7px;
        border-radius: 50%;
        background: var(--accent-2);
      }
      .n.success .r1 i {
        background: var(--ok);
      }
      .n.warning .r1 i {
        background: var(--warn);
      }
      .n.error .r1 i {
        background: var(--err);
      }
      .r1 p {
        margin: 0;
        font-size: var(--fs-sm);
        overflow-wrap: anywhere;
      }
      .chip {
        flex: none;
        max-width: 160px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        padding: 1px 7px;
        border: 1px solid var(--border);
        border-radius: var(--radius-full);
        background: var(--bg-input);
        color: var(--text-subtle);
        font: 500 var(--fs-micro) var(--mono);
      }
      .r1 time {
        flex: none;
        margin-left: auto;
        color: var(--text-muted);
        font-size: var(--fs-xs);
      }
      .n .d {
        margin: 4px 0 0;
        color: var(--text-muted);
        font-size: var(--fs-xs);
        overflow-wrap: anywhere;
      }
      .url {
        display: flex;
        align-items: center;
        gap: 6px;
        margin-top: 6px;
        padding: 4px 8px;
        border-radius: var(--radius-sm);
        background: var(--bg-input);
        color: var(--text-muted);
        font: var(--fs-micro) var(--mono);
        white-space: nowrap;
        user-select: text;
        -webkit-user-select: text;
      }
      .url span {
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .n code {
        display: block;
        margin-top: 4px;
        color: var(--text-muted);
        font: var(--fs-micro)/1.4 var(--mono);
        overflow-wrap: anywhere;
        user-select: text;
        -webkit-user-select: text;
      }
      .acts {
        display: flex;
        gap: 6px;
        margin-top: 9px;
      }
      .acts .btn {
        min-height: 28px;
        padding: 0 12px;
        font-size: var(--fs-xs);
      }
      .acts .btn.v {
        border-color: var(--accent);
        background: var(--wash);
      }
      .x {
        position: absolute;
        top: 6px;
        right: 6px;
        padding: 3px;
        opacity: 0;
      }
      .n:hover .x,
      .x:focus-visible {
        opacity: 1;
      }
      .empty {
        padding: 18px 14px;
        color: var(--text-muted);
        font-size: var(--fs-sm);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.sync();
    this.unsubscribe = this.store.subscribe(() => this.sync());
    window.addEventListener(OPEN_BELL_EVENT, this.onOpenRequest);
    void this.store.start();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unsubscribe?.();
    this.unsubscribe = null;
    clearTimeout(this.copiedTimer);
    window.removeEventListener(OPEN_BELL_EVENT, this.onOpenRequest);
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

  private async copyLink(n: Notice): Promise<void> {
    if (!n.link) return;
    try {
      await navigator.clipboard.writeText(n.link);
    } catch (err) {
      console.warn(`nanosb: could not copy the link: ${err instanceof Error ? err.message : String(err)}`);
      return;
    }
    clearTimeout(this.copiedTimer);
    this.copied = n.id;
    this.copiedTimer = setTimeout(() => (this.copied = null), LINK_COPIED_MS);
  }

  /** Keep Tab inside the popover: it cycles through the popover's buttons. */
  private trapTab(e: KeyboardEvent): void {
    e.preventDefault();
    const menu = this.renderRoot.querySelector<HTMLElement>(".menu");
    const buttons = [...(menu?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
    if (buttons.length === 0) return;
    const at = buttons.indexOf(this.shadowRoot?.activeElement as HTMLButtonElement);
    const next = at < 0 ? (e.shiftKey ? buttons.length - 1 : 0) : (at + (e.shiftKey ? -1 : 1) + buttons.length) % buttons.length;
    buttons[next]?.focus();
  }

  private renderCard(n: Notice, now: number) {
    const need = needsUser(n);
    return html`<div class="n ${n.tone} ${need ? "need" : ""}" data-id=${n.id}>
      <div class="r1">
        <i aria-hidden="true"></i>
        <p>${n.title}</p>
        ${n.subject ? html`<span class="chip" title=${n.subject}>${n.subject}</span>` : nothing}
        <time>${ago(n.at, now) ?? ""}</time>
      </div>
      ${n.detail ? html`<p class="d">${n.detail}</p>` : nothing}
      ${n.link ? html`<div class="url" title=${n.link}>${barIcon("open")}<span>${n.link}</span></div>` : nothing}
      ${n.raw ? html`<code>${n.raw}</code>` : nothing}
      ${n.action || n.link
        ? html`<div class="acts">
            ${n.action ? html`<button class="btn ${need ? "v" : ""} run" @click=${() => n.action?.run()}>${n.action.label}</button>` : nothing}
            ${n.link
              ? html`<button class="btn copy" aria-live="polite" @click=${() => void this.copyLink(n)}>
                  ${barIcon("copy")}${this.copied === n.id ? "Copied" : "Copy link"}
                </button>`
              : nothing}
          </div>`
        : nothing}
      <button class="ghost x" aria-label="Dismiss: ${n.title}" title="Dismiss" @click=${() => this.store.dismiss(n.id)}>${barIcon("x")}</button>
    </div>`;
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
          if (e.key === "Tab") this.trapTab(e);
          if (e.key !== "Escape") return;
          e.preventDefault();
          e.stopPropagation();
          void this.close();
        }}
      >
        <div class="head">
          Notifications<span class="d">${this.items.length > 0 ? `${this.items.length} this session` : ""}</span>
          ${this.items.length > 0 ? html`<button class="ghost clear" @click=${() => this.store.clear()}>Clear all</button>` : nothing}
        </div>
        ${this.items.length === 0
          ? html`<div class="empty">No notifications yet.</div>`
          : html`<div class="list">${bellOrder(this.items).map((n) => this.renderCard(n, now))}</div>`}
      </div>`;
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (!changed.has("open") || !this.open) return;
    this.place();
    this.renderRoot.querySelector<HTMLElement>(".menu")?.focus();
  }

  /** Put the popover above the bell, inside the window. */
  private place(): void {
    const menu = this.renderRoot.querySelector<HTMLElement>(".menu");
    if (!menu) return;
    const bell = this.getBoundingClientRect();
    menu.style.left = `${Math.max(8, Math.min(bell.left, window.innerWidth - menu.offsetWidth - 8))}px`;
    menu.style.bottom = `${window.innerHeight - bell.top + 6}px`;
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
