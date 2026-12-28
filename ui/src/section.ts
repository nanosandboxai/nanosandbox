import { LitElement, css, html, nothing } from "lit";
import { tokens } from "./internal/styles";

/**
 * `<nsb-section overline="Settings" heading="Sandboxes" sub="…">`: a
 * screen section with its header (overline, 16 px title, muted sub line,
 * `actions` slot at the right) above the slotted cards.
 */
export class NsbSection extends LitElement {
  static properties = {
    overline: {},
    heading: {},
    sub: {}
  };

  overline = "";
  heading = "";
  sub = "";

  static styles = [
    tokens,
    css`
      :host {
        display: flex;
        flex-direction: column;
        gap: 14px;
        color: var(--_text);
      }
      :host([hidden]) {
        display: none;
      }
      header {
        display: flex;
        align-items: flex-end;
        gap: 12px;
      }
      header > div {
        min-width: 0;
      }
      .overline {
        display: block;
        margin-bottom: 4px;
        font: 600 10.5px/1.4 var(--_sans);
        text-transform: uppercase;
        letter-spacing: 0.07em;
        color: var(--_text-muted);
      }
      h2 {
        margin: 0;
        font: 600 16px/1.3 var(--_sans);
      }
      .sub {
        margin-top: 2px;
        font: 400 12px/1.45 var(--_sans);
        color: var(--_text-muted);
      }
      .actions {
        margin-left: auto;
        display: flex;
        gap: 8px;
      }
    `
  ];

  render() {
    return html`<header part="header">
        <div>
          ${this.overline ? html`<span class="overline">${this.overline}</span>` : nothing}
          <h2 part="heading">${this.heading}</h2>
          ${this.sub ? html`<div class="sub">${this.sub}</div>` : nothing}
        </div>
        <div class="actions"><slot name="actions"></slot></div>
      </header>
      <slot></slot>`;
  }
}

customElements.define("nsb-section", NsbSection);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-section": NsbSection;
  }
}
