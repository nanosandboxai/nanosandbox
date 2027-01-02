import { LitElement, css, html, nothing } from "lit";
import type { AddOnBox } from "../ipc/bindings/AddOnBox";
import { boxSizing } from "../styles/shared";

/**
 * The add-on's box at the menu's foot: a label, a value and a note. In the
 * slim menu it is the short value with the rest in its tooltip. `choose`
 * (detail: the item) fires when it can be chosen and was.
 */
export class NsbAddonBox extends LitElement {
  static properties = {
    box: { attribute: false },
    slim: { type: Boolean, reflect: true }
  };

  box: AddOnBox | null = null;
  slim = false;

  static styles = css`
    ${boxSizing}
    :host {
      display: block;
      min-width: 0;
    }
    .box {
      display: grid;
      grid-template-columns: 1fr auto;
      gap: 2px 8px;
      width: 100%;
      padding: 8px 12px;
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
      background: none;
      color: var(--text-muted);
      font: var(--fs-xs)/1.4 var(--sans);
      text-align: left;
    }
    button.box {
      cursor: pointer;
    }
    button.box:hover {
      border-color: var(--border-strong);
      color: var(--text);
    }
    button.box:focus-visible {
      outline: 2px solid var(--accent);
      outline-offset: 2px;
    }
    strong {
      color: var(--text);
      font-weight: 600;
      font-variant-numeric: tabular-nums;
    }
    .success strong {
      color: var(--ok);
    }
    .warning strong {
      color: var(--warn);
    }
    .error strong {
      color: var(--err);
    }
    .note {
      grid-column: 1 / -1;
    }
    :host([slim]) .box {
      display: block;
      padding: 0;
      border: 0;
      text-align: center;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    :host([slim]) :is(.name, .note) {
      display: none;
    }
  `;

  render() {
    const b = this.box;
    if (!b) return nothing;
    const value = (this.slim && b.short) || b.value;
    const title = [b.value ? `${b.label} ${b.value}` : b.label, b.note].filter(Boolean).join(". ");
    const inner = html`<span class="name">${b.label}</span>${value ? html`<strong>${value}</strong>` : nothing}${b.note ? html`<span class="note">${b.note}</span>` : nothing}`;
    return b.item === null
      ? html`<div class="box ${b.tone}" title=${title}>${inner}</div>`
      : html`<button class="box ${b.tone}" title=${title} aria-label=${title} @click=${() => this.dispatchEvent(new CustomEvent("choose", { detail: b.item }))}>${inner}</button>`;
  }
}

customElements.define("nsb-addon-box", NsbAddonBox);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-addon-box": NsbAddonBox;
  }
}
