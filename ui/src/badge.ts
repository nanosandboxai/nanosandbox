import { LitElement, css, html, nothing } from "lit";
import { tokens } from "./internal/styles";

/**
 * `<nsb-badge count="5">`: a small accent count (rail items, tabs); above
 * `max` (99) it shows "99+". Without a count it is a 7 px dot ("new").
 * `label` names it for assistive tech (e.g. "5 running"); without one the
 * count is read as text and the dot is hidden from it.
 */
export class NsbBadge extends LitElement {
  static properties = {
    count: { type: Number, reflect: true },
    max: { type: Number },
    label: {}
  };

  count: number | undefined = undefined;
  max = 99;
  label = "";

  static styles = [
    tokens,
    css`
      :host {
        display: inline-grid;
        place-items: center;
        min-width: 18px;
        height: 16px;
        padding: 0 5px;
        border-radius: var(--_r-full);
        background: var(--_accent);
        color: var(--_on-accent);
        font: 600 var(--_fs-micro)/1 var(--_mono);
        vertical-align: middle;
        box-sizing: border-box;
      }
      :host(:not([count])) {
        min-width: 0;
        width: 7px;
        height: 7px;
        padding: 0;
      }
      :host([hidden]) {
        display: none;
      }
    `
  ];

  render() {
    const dot = this.count === undefined || Number.isNaN(this.count);
    const text = dot ? "" : this.count !== undefined && this.count > this.max ? `${this.max}+` : String(this.count);
    if (this.label) return html`<span role="img" aria-label=${this.label}>${text}</span>`;
    return html`<span aria-hidden=${dot ? "true" : nothing}>${text}</span>`;
  }
}

customElements.define("nsb-badge", NsbBadge);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-badge": NsbBadge;
  }
}
