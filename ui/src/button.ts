import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { spinner } from "./internal/icons";
import { interaction, tokens } from "./internal/styles";

export type ButtonVariant = "filled" | "tonal" | "outline" | "ghost" | "text" | "danger";
export type ControlSize = "md" | "sm";

/**
 * `<nsb-button>`: filled / tonal / outline / ghost / text / danger (`solid`
 * makes danger a filled destructive confirm), md 28 px or sm 22 px. `text` is
 * a row's one plain action in accent ink, no box until hovered (Connect,
 * Add token at the end of a list row). Slots: default
 * (text) and `icon` (leading glyph); `kbd` shows a key hint; `icon-only`
 * squares it (then `label` is its accessible name). `loading` keeps the
 * width, swaps the icon for a circular progress, sets aria-busy and blocks
 * clicks. `type="submit"` submits the enclosing form.
 */
export class NsbButton extends LitElement {
  static shadowRootOptions = { ...LitElement.shadowRootOptions, delegatesFocus: true };

  static properties = {
    variant: { reflect: true },
    size: { reflect: true },
    solid: { type: Boolean, reflect: true },
    disabled: { type: Boolean, reflect: true },
    loading: { type: Boolean, reflect: true },
    iconOnly: { type: Boolean, reflect: true, attribute: "icon-only" },
    label: {},
    kbd: {},
    type: {},
    lockedWidth: { state: true }
  };

  variant: ButtonVariant = "outline";
  size: ControlSize = "md";
  /** Danger only: filled red, for the confirm button of a destructive dialog. */
  solid = false;
  disabled = false;
  loading = false;
  iconOnly = false;
  /** Accessible name (required with `icon-only`). */
  label = "";
  /** Keyboard hint drawn after the text, e.g. "⌘K". */
  kbd = "";
  type: "button" | "submit" | "reset" = "button";
  /** Width frozen while loading, so the button does not jump. */
  lockedWidth: number | undefined = undefined;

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
        --h: var(--_h);
        display: inline-flex;
        align-items: center;
        justify-content: center;
        gap: 6px;
        width: 100%;
        height: var(--h);
        padding: 0 18px;
        margin: 0;
        border: 1px solid transparent;
        border-radius: var(--_r-full);
        background: transparent;
        color: var(--_text);
        font: 600 var(--_fs-md)/1 var(--_sans);
        white-space: nowrap;
        cursor: pointer;
        user-select: none;
        transition:
          background-color var(--_fast) var(--_ease),
          border-color var(--_fast) var(--_ease),
          color var(--_fast) var(--_ease);
      }
      :host([size="sm"]) button {
        --h: var(--_h-sm);
        padding: 0 13px;
        font-size: var(--_fs-sm);
        gap: 6px;
      }
      :host([icon-only]) button {
        width: var(--h);
        padding: 0;
      }
      ::slotted(svg),
      :host([variant="filled"]) .kbd {
        border-color: currentColor;
        color: inherit;
        opacity: 0.65;
      }
      .spinner {
        width: 14px;
        height: 14px;
        flex: none;
      }
      :host([size="sm"]) ::slotted(svg),
      :host([size="sm"]) .spinner {
        width: 13px;
        height: 13px;
      }
      :host([variant="filled"]) button {
        background: var(--_accent);
        border-color: var(--_accent);
        color: var(--_on-accent);
      }
      :host([variant="tonal"]) button {
        background: var(--_wash);
        color: var(--_accent-ink);
      }
      :host([variant="outline"]) button,
      :host(:not([variant])) button {
        border-color: var(--_border);
      }
      :host([variant="outline"]) button:hover,
      :host(:not([variant])) button:hover,
      :host([variant="outline"][data-state="hover"]) button {
        border-color: var(--_accent);
      }
      :host([variant="ghost"]) button {
        color: var(--_text-subtle);
      }
      :host([variant="text"]) button {
        padding: 0 10px;
        color: var(--_accent-ink);
      }
      :host([variant="text"]) button:hover,
      :host([variant="text"][data-state="hover"]) button {
        background: rgba(var(--_accent-rgb), 0.1);
      }
      :host([variant="danger"]) button {
        border-color: var(--_err);
        color: var(--_err);
      }
      :host([variant="danger"][solid]) button {
        background: var(--_err);
        border-color: var(--_err);
        color: var(--_on-err);
      }
      button:disabled {
        opacity: var(--_disabled);
        cursor: default;
      }
      :host([loading]) button {
        pointer-events: none;
      }
      .kbd {
        margin-left: 2px;
        padding: 0 5px;
        border: 1px solid var(--_border);
        border-radius: var(--_r-xs);
        color: var(--_text-muted);
        font: var(--_fs-xs)/14px var(--_mono);
      }
      .spinner {
        animation: spin 0.9s linear infinite;
      }
      .spinner circle {
        fill: none;
        stroke: currentColor;
        stroke-width: 2.6;
        stroke-linecap: round;
        stroke-dasharray: 38 100;
      }
      .spinner .track {
        opacity: 0.18;
        stroke-dasharray: none;
      }
      @keyframes spin {
        to {
          transform: rotate(360deg);
        }
      }
      @media (prefers-reduced-motion: reduce) {
        .spinner {
          animation-duration: 2.4s;
        }
      }
    `
  ];

  constructor() {
    super();
    // Registered first, so a disabled or loading button swallows the click
    // before any listener the page adds.
    this.addEventListener("click", (e) => this.guardClick(e), { capture: true });
  }

  private guardClick(e: MouseEvent): void {
    if (this.disabled || this.loading) {
      e.preventDefault();
      e.stopImmediatePropagation();
      return;
    }
    if (this.type === "submit" || this.type === "reset") {
      const form = this.closest("form");
      if (!form) return;
      if (this.type === "submit") form.requestSubmit();
      else form.reset();
    }
  }

  protected willUpdate(changed: PropertyValues<this>): void {
    if (!changed.has("loading")) return;
    if (this.loading) {
      const w = this.renderRoot.querySelector("button")?.offsetWidth ?? 0;
      this.lockedWidth = w > 0 ? w : undefined;
    } else {
      this.lockedWidth = undefined;
    }
  }

  render() {
    const width = this.lockedWidth === undefined ? nothing : `width:${this.lockedWidth}px`;
    return html`<button
      part="control"
      class="sl fr"
      type="button"
      style=${width}
      ?disabled=${this.disabled}
      aria-disabled=${this.loading ? "true" : nothing}
      aria-busy=${this.loading ? "true" : nothing}
      aria-label=${this.label || nothing}
    >
      ${this.loading ? spinner : html`<slot name="icon"></slot>`}${this.iconOnly && this.loading
        ? nothing
        : html`<slot></slot>`}${this.kbd ? html`<span class="kbd" aria-hidden="true">${this.kbd}</span>` : nothing}
    </button>`;
  }
}

customElements.define("nsb-button", NsbButton);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-button": NsbButton;
  }
}
