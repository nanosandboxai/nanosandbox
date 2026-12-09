import { LitElement, css, html, nothing } from "lit";
import { tokens } from "./internal/styles";

export type CardVariant = "default" | "stat" | "empty";

/**
 * `<nsb-card heading="…" hint="…">`: bg-surface, 1 px border, radius 10,
 * 14/16 padding. `variant="stat"` is the small raised tile (bg-elevated,
 * 10/12 padding); `variant="empty"` the dashed empty state (muted, one
 * line, slot an icon first). Slots: default (rows, content) and `actions`
 * (top right). `heading` stands in for the brief's "title", which would
 * clash with the global `title` attribute (a native tooltip).
 */
export class NsbCard extends LitElement {
  static properties = {
    heading: {},
    hint: {},
    variant: { reflect: true }
  };

  heading = "";
  hint = "";
  variant: CardVariant = "default";

  static styles = [
    tokens,
    css`
      :host {
        display: block;
        border: 1px solid var(--_border);
        border-radius: var(--_r-lg);
        background: var(--_bg-surface);
        padding: 14px 16px;
        color: var(--_text);
      }
      :host([hidden]) {
        display: none;
      }
      :host([variant="stat"]) {
        background: var(--_bg-elevated);
        padding: 10px 12px;
      }
      :host([variant="empty"]) {
        border-style: dashed;
        color: var(--_text-muted);
        font: 400 12px/1.45 var(--_sans);
      }
      :host([variant="empty"]) .body {
        display: flex;
        align-items: center;
        gap: 10px;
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
        font: 600 13px/1.4 var(--_sans);
      }
      .hint {
        margin: 0 0 12px;
        color: var(--_text-muted);
        font: 400 12px/1.45 var(--_sans);
      }
      :host([variant="stat"]) h4 {
        margin: 0;
        font: 400 11.5px/1.4 var(--_sans);
        color: var(--_text-muted);
      }
    `
  ];

  render() {
    const head = this.heading || this.hint;
    return html`${head
        ? html`<header part="header">
            <div>
              ${this.heading ? html`<h4 part="heading">${this.heading}</h4>` : nothing}
              ${this.hint ? html`<p class="hint" part="hint">${this.hint}</p>` : nothing}
            </div>
            <slot name="actions"></slot>
          </header>`
        : nothing}<div class="body" part="body"><slot></slot></div>`;
  }
}

customElements.define("nsb-card", NsbCard);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-card": NsbCard;
  }
}
