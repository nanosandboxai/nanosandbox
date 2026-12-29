import { LitElement, css, html, nothing } from "lit";
import { tokens } from "./internal/styles";

export type StatusTone = "ok" | "warn" | "error" | "idle";

/**
 * `<nsb-status-dot tone="warn" pulse>starting</nsb-status-dot>`: a 7 px
 * status dot and its label (slotted). Tones ok (running) / warn (starting)
 * / error / idle (stopped); `pulse` rings it (stops under reduced motion).
 * Without a label, `label` gives the dot an accessible name.
 */
export class NsbStatusDot extends LitElement {
  static properties = {
    tone: { reflect: true },
    pulse: { type: Boolean, reflect: true },
    label: {}
  };

  tone: StatusTone = "ok";
  pulse = false;
  label = "";

  static styles = [
    tokens,
    css`
      :host {
        --_c: var(--_ok);
        --_rgb: var(--_ok-rgb);
        display: inline-flex;
        align-items: center;
        gap: 6px;
        font: var(--_fs-sm)/1.45 var(--_sans);
        color: var(--_text-subtle);
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      :host([tone="warn"]) {
        --_c: var(--_warn);
        --_rgb: var(--_warn-rgb);
      }
      :host([tone="error"]) {
        --_c: var(--_err);
        --_rgb: var(--_err-rgb);
      }
      :host([tone="idle"]) {
        --_c: var(--_idle);
      }
      .dot {
        position: relative;
        width: 8px;
        height: 8px;
        flex: none;
        border-radius: 50%;
        background: var(--_c);
      }
      :host([pulse]) .dot::after {
        content: "";
        position: absolute;
        inset: 0;
        border-radius: 50%;
        opacity: calc(1 - var(--_reduce));
        animation: ring 1.6s var(--_ease) infinite;
      }
      @keyframes ring {
        0% {
          box-shadow: 0 0 0 0 rgba(var(--_rgb), 0.5);
        }
        70%,
        100% {
          box-shadow: 0 0 0 5px rgba(var(--_rgb), 0);
        }
      }
    `
  ];

  render() {
    return html`<span class="dot" part="dot" role=${this.label ? "img" : nothing} aria-label=${this.label || nothing}></span><slot></slot>`;
  }
}

customElements.define("nsb-status-dot", NsbStatusDot);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-status-dot": NsbStatusDot;
  }
}
