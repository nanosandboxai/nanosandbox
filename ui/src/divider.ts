import { LitElement, css } from "lit";
import { tokens } from "./internal/styles";

/**
 * `<nsb-divider>`: a hairline (`role="separator"`). Default subtle (between
 * rows); `strong` around tables and fields; `inset` indents 16 px inside
 * lists; `vertical` separates toolbar or status-bar groups.
 */
export class NsbDivider extends LitElement {
  static properties = {
    strong: { type: Boolean, reflect: true },
    inset: { type: Boolean, reflect: true },
    vertical: { type: Boolean, reflect: true }
  };

  strong = false;
  inset = false;
  vertical = false;

  static styles = [
    tokens,
    css`
      :host {
        display: block;
        border-top: 1px solid var(--_border-subtle);
      }
      :host([strong]) {
        border-top-color: var(--_border);
      }
      :host([inset]) {
        margin-left: 16px;
      }
      :host([vertical]) {
        display: inline-block;
        align-self: stretch;
        width: 0;
        min-height: 1em;
        border-top: 0;
        border-left: 1px solid var(--_border);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute("role", "separator");
  }

  // A divider draws itself with host borders; it renders no content.
  protected updated(): void {
    this.setAttribute("aria-orientation", this.vertical ? "vertical" : "horizontal");
  }
}

customElements.define("nsb-divider", NsbDivider);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-divider": NsbDivider;
  }
}
