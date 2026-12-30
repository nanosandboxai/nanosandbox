import { LitElement, css, html, nothing } from "lit";
import type { ControlSize } from "./button";
import { interaction, tokens } from "./internal/styles";

/**
 * `<nsb-icon-button label="…">`: a square glyph button, ghost (default) or
 * outline, md 28 px / sm 22 px. `selected` draws the accent tint; `toggle`
 * makes it a toggle button (aria-pressed follows `selected`). `label` is
 * required: it is the aria-label, and the tooltip text unless `tip` is shorter. `kbd` adds a key
 * hint to the tooltip only ("Close details · Esc"), never to the name.
 */
export class NsbIconButton extends LitElement {
  static shadowRootOptions = { ...LitElement.shadowRootOptions, delegatesFocus: true };

  static properties = {
    label: {},
    variant: { reflect: true },
    size: { reflect: true },
    selected: { type: Boolean, reflect: true },
    toggle: { type: Boolean },
    disabled: { type: Boolean, reflect: true },
    kbd: {},
    tip: {},
    reason: { attribute: "title" }
  };

  /** Accessible name and tooltip (required). */
  label = "";
  variant: "ghost" | "outline" = "ghost";
  size: ControlSize = "md";
  selected = false;
  /** A toggle button: exposes `selected` as aria-pressed. */
  toggle = false;
  disabled = false;
  /** Key hint shown after the label in the tooltip (not in the accessible name). */
  kbd = "";
  /** Shorter tooltip when the name says more: "Delete" for "Delete orders.csv". */
  tip = "";
  /** The host's own `title` (why it is off) stands in for the tooltip. */
  reason: string | null = null;

  static styles = [
    tokens,
    interaction,
    css`
      :host {
        display: inline-flex;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      button {
        --h: 32px;
        width: var(--h);
        height: var(--h);
        display: inline-grid;
        place-items: center;
        margin: 0;
        padding: 0;
        border: 1px solid transparent;
        border-radius: var(--_r-sm);
        background: transparent;
        color: var(--_text-muted);
        cursor: pointer;
        transition:
          color var(--_fast) var(--_ease),
          background-color var(--_fast) var(--_ease);
      }
      :host([size="sm"]) button {
        --h: 28px;
      }
      ::slotted(svg) {
        width: 16px;
        height: 16px;
      }
      :host([size="sm"]) ::slotted(svg) {
        width: 14px;
        height: 14px;
      }
      button:hover,
      button:focus-visible,
      button:active,
      :host([data-state]) button {
        color: var(--_text);
      }
      :host([variant="outline"]) button {
        background: var(--_bg-elevated);
        border-color: var(--_border);
      }
      :host([selected]) button {
        background: var(--_wash);
        color: var(--_text);
      }
      :host([selected]) button::after {
        background: var(--_accent);
      }
      button:disabled {
        opacity: var(--_disabled);
        cursor: default;
      }
    `
  ];

  constructor() {
    super();
    this.addEventListener(
      "click",
      (e) => {
        if (!this.disabled) return;
        e.preventDefault();
        e.stopImmediatePropagation();
      },
      { capture: true }
    );
  }

  connectedCallback(): void {
    super.connectedCallback();
    if (!this.label) console.warn("nsb-icon-button: `label` is required (aria-label + tooltip)", this);
  }

  render() {
    return html`<button
      part="control"
      class="sl fr"
      type="button"
      ?disabled=${this.disabled}
      aria-label=${this.label}
      title=${this.reason === null ? [this.tip || this.label, this.kbd].filter(Boolean).join(" · ") : nothing}
      aria-pressed=${this.toggle ? String(this.selected) : nothing}
    >
      <slot></slot>
    </button>`;
  }
}

customElements.define("nsb-icon-button", NsbIconButton);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-icon-button": NsbIconButton;
  }
}
