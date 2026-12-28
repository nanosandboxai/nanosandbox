import { LitElement, css, html } from "lit";
import { tokens } from "./internal/styles";

/**
 * `<nsb-skeleton style="width:40%">`: a placeholder bar (10 px high; set
 * `height` in CSS) or `circle`, for first loads over 300 ms only; shapes
 * match the content. A shimmer sweeps across it (static under reduced
 * motion). Hidden from assistive tech: mark the loading region aria-busy.
 */
export class NsbSkeleton extends LitElement {
  static properties = {
    circle: { type: Boolean, reflect: true }
  };

  circle = false;

  static styles = [
    tokens,
    css`
      :host {
        position: relative;
        display: block;
        height: 10px;
        overflow: hidden;
        border-radius: var(--_r-xs);
        background: rgba(var(--_text-rgb), 0.06);
      }
      :host([circle]) {
        border-radius: 50%;
      }
      :host([hidden]) {
        display: none;
      }
      i {
        position: absolute;
        inset: 0;
        background: linear-gradient(90deg, transparent, rgba(var(--_text-rgb), 0.05), transparent);
        background-size: 200% 100%;
        opacity: calc(1 - var(--_reduce));
        animation: shimmer 1.6s linear infinite;
      }
      @keyframes shimmer {
        from {
          background-position: 100% 0;
        }
        to {
          background-position: -100% 0;
        }
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute("aria-hidden", "true");
  }

  render() {
    return html`<i></i>`;
  }
}

customElements.define("nsb-skeleton", NsbSkeleton);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-skeleton": NsbSkeleton;
  }
}
