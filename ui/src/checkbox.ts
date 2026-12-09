import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { emit, internalsFor, setFormValue } from "./internal/form";
import { icons } from "./internal/icons";
import { uid } from "./internal/ids";
import { tokens } from "./internal/styles";
import type { CheckedDetail } from "./switch";

/**
 * `<nsb-checkbox>Label</nsb-checkbox>`: on / off / mixed (`indeterminate`)
 * / `error`. The default slot is the visible label (or set `label` for an
 * accessible name alone). Click or Space toggles; a mixed box becomes
 * checked. Fires `change` with `{ checked }`. Form-associated.
 */
export class NsbCheckbox extends LitElement {
  static formAssociated = true;
  static shadowRootOptions = { ...LitElement.shadowRootOptions, delegatesFocus: true };

  static properties = {
    checked: { type: Boolean, reflect: true },
    indeterminate: { type: Boolean, reflect: true },
    error: { type: Boolean, reflect: true },
    disabled: { type: Boolean, reflect: true },
    label: {},
    name: { reflect: true },
    value: {}
  };

  checked = false;
  /** The mixed state (some, not all). */
  indeterminate = false;
  /** Invalid (aria-invalid, red outline). */
  error = false;
  disabled = false;
  /** Accessible name when there is no slotted label. */
  label = "";
  name = "";
  value = "on";

  private readonly internals = internalsFor(this);
  private readonly labelId = uid("cb");

  static styles = [
    tokens,
    css`
      :host {
        display: inline-flex;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .wrap {
        display: inline-flex;
        align-items: center;
        gap: 8px;
        font: 12.5px/1.45 var(--_sans);
        color: var(--_text-subtle);
        cursor: pointer;
      }
      :host([disabled]) .wrap {
        cursor: default;
        color: var(--_text-muted);
        pointer-events: none;
      }
      .box {
        width: 16px;
        height: 16px;
        flex: none;
        display: grid;
        place-items: center;
        border: 1.5px solid var(--_border-strong);
        border-radius: var(--_r-xs);
        background: var(--_bg-input);
        color: var(--_on-accent);
        transition:
          background-color var(--_fast) var(--_ease),
          border-color var(--_fast) var(--_ease),
          box-shadow var(--_fast) var(--_ease);
      }
      .box svg {
        width: 12px;
        height: 12px;
        stroke-width: 2.4;
      }
      .wrap:hover .box,
      :host([data-state="hover"]) .box {
        border-color: var(--_text-muted);
        box-shadow: 0 0 0 5px rgba(var(--_text-rgb), var(--_hover));
      }
      .box[aria-checked="true"],
      .box[aria-checked="mixed"] {
        background: var(--_accent);
        border-color: var(--_accent);
      }
      .wrap:hover .box[aria-checked="true"],
      :host([data-state="hover"]) .box[aria-checked="true"] {
        box-shadow: 0 0 0 5px rgba(var(--_accent-rgb), 0.14);
      }
      :host([error]) .box {
        border-color: var(--_err);
      }
      .box:focus {
        outline: none;
      }
      .box:focus-visible,
      :host([data-state="focus"]) .box {
        outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
        outline-offset: 2px;
      }
      :host([disabled]) .box {
        opacity: var(--_disabled);
      }
    `
  ];

  constructor() {
    super();
    this.addEventListener("click", () => this.toggle());
  }

  protected updated(changed: PropertyValues<this>): void {
    if (changed.has("checked") || changed.has("value")) setFormValue(this.internals, this.checked ? this.value : null);
  }

  /** Toggle (mixed → checked) and report it; no-op while disabled. */
  toggle(): void {
    if (this.disabled) return;
    this.checked = this.indeterminate ? true : !this.checked;
    this.indeterminate = false;
    emit<CheckedDetail>(this, "change", { checked: this.checked });
  }

  private onKey(e: KeyboardEvent): void {
    if (e.key !== " ") return;
    e.preventDefault();
    this.toggle();
  }

  render() {
    const state = this.indeterminate ? "mixed" : String(this.checked);
    return html`<span class="wrap">
      <span
        class="box"
        part="control"
        role="checkbox"
        tabindex=${this.disabled ? "-1" : "0"}
        aria-checked=${state}
        aria-disabled=${this.disabled ? "true" : nothing}
        aria-invalid=${this.error ? "true" : nothing}
        aria-label=${this.label || nothing}
        aria-labelledby=${this.label ? nothing : this.labelId}
        @keydown=${this.onKey}
        >${this.indeterminate ? icons.minus() : this.checked ? icons.check() : nothing}</span
      ><span id=${this.labelId} part="label"><slot></slot></span>
    </span>`;
  }
}

customElements.define("nsb-checkbox", NsbCheckbox);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-checkbox": NsbCheckbox;
  }
}
