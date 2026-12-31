import { LitElement, css, html } from "lit";
import { tokens } from "./internal/styles";

export type CardVariant = "default" | "stat" | "empty";

/**
 * `<nsb-card heading="…" hint="…">`: bg-surface, 1 px border, radius 10,
 * 14/16 padding. `variant="stat"` is the small raised tile (bg-elevated,
 * 10/12 padding); `variant="empty"` the dashed empty state (muted, one
 * line, slot an icon first). Slots: default (rows, content), `actions`
 * (top right), and `heading` / `hint` for markup in place of the strings
 * (a `<mark>` around a search hit). `heading` stands in for the brief's
 * "title", which would clash with the global `title` attribute (a native
 * tooltip).
 */
export class NsbCard extends LitElement {
  static properties = {
    heading: {},
    hint: {},
    variant: { reflect: true },
    slotted: { state: true }
  };

  heading = "";
  hint = "";
  variant: CardVariant = "default";
  /** Which of the `heading` / `hint` slots have content. */
  slotted = { heading: false, hint: false };

  static styles = [
    tokens,
    css`
      :host {
        display: block;
        border: 1px solid var(--_border);
        border-radius: var(--_r-lg);
        background: var(--_bg-surface);
        padding: 18px 20px;
        color: var(--_text);
      }
      :host([hidden]) {
        display: none;
      }
      :host([variant="stat"]) {
        background: var(--_bg-app);
        padding: 14px 18px;
      }
      :host([variant="empty"]) {
        border-style: dashed;
        color: var(--_text-muted);
        font: 400 var(--_fs-sm)/1.45 var(--_sans);
      }
      :host([variant="empty"]) .body {
        display: flex;
        align-items: center;
        gap: 10px;
      }
      [hidden] {
        display: none !important;
      }
      header {
        display: flex;
        align-items: flex-start;
        gap: 12px;
      }
      header > div {
        flex: 1;
        min-width: 0;
      }
      h4 {
        margin: 0 0 2px;
        font: 600 var(--_fs-lg)/1.4 var(--_sans);
      }
      .hint {
        margin: 0 0 12px;
        color: var(--_text-muted);
        font: 400 var(--_fs-sm)/1.45 var(--_sans);
      }
      :host([variant="stat"]) h4 {
        margin: 0;
        font: 400 var(--_fs-xs)/1.4 var(--_sans);
        color: var(--_text-muted);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    const has = (n: string) => this.querySelector(`:scope > [slot="${n}"]`) !== null;
    this.slotted = { heading: has("heading"), hint: has("hint") };
  }

  private onSlot(e: Event): void {
    const slot = e.target;
    if (!(slot instanceof HTMLSlotElement)) return;
    const name = slot.name === "hint" ? "hint" : "heading";
    const has = slot.assignedNodes().length > 0;
    if (this.slotted[name] !== has) this.slotted = { ...this.slotted, [name]: has };
  }

  render() {
    const h = Boolean(this.heading) || this.slotted.heading;
    const p = Boolean(this.hint) || this.slotted.hint;
    return html`<header part="header" ?hidden=${!h && !p}>
        <div>
          <h4 part="heading" ?hidden=${!h}><slot name="heading" @slotchange=${this.onSlot}>${this.heading}</slot></h4>
          <p class="hint" part="hint" ?hidden=${!p}><slot name="hint" @slotchange=${this.onSlot}>${this.hint}</slot></p>
        </div>
        <slot name="actions"></slot>
      </header>
      <div class="body" part="body"><slot></slot></div>`;
  }
}

customElements.define("nsb-card", NsbCard);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-card": NsbCard;
  }
}
