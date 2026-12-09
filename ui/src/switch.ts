import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { emit, internalsFor, setFormValue } from "./internal/form";
import { interaction, tokens } from "./internal/styles";

export interface CheckedDetail {
  checked: boolean;
}

/**
 * `<nsb-switch>`: an instant on/off setting (`role="switch"`), 30 × 17 px.
 * Click, Space or Enter toggles and fires `change` with `{ checked }`.
 * `label` is the accessible name (`nsb-row` fills it in). Form-associated:
 * submits `value` (default "on") while checked.
 */
export class NsbSwitch extends LitElement {
  static formAssociated = true;
  static shadowRootOptions = { ...LitElement.shadowRootOptions, delegatesFocus: true };

  static properties = {
    checked: { type: Boolean, reflect: true },
    disabled: { type: Boolean, reflect: true },
    label: {},
    name: { reflect: true },
    value: {}
  };

  checked = false;
  disabled = false;
  /** Accessible name. */
  label = "";
  name = "";
  value = "on";

  private readonly internals = internalsFor(this);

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
      .switch {
        position: relative;
        width: 30px;
        height: 17px;
        flex: none;
        border-radius: var(--radius-full, 999px);
        background: var(--_border-strong);
        cursor: pointer;
        transition: background-color var(--_fast) var(--_ease);
      }
      .switch::after {
        content: "";
        position: absolute;
        top: 2px;
        left: 2px;
        width: 13px;
        height: 13px;
        border-radius: 50%;
        background: var(--_text-muted);
        transition:
          transform var(--_move-ind) var(--_ease),
          background-color var(--_fast) var(--_ease),
          box-shadow var(--_fast) var(--_ease);
      }
      .switch[aria-checked="true"] {
        background: rgba(var(--_accent-rgb), 0.6);
      }
      .switch[aria-checked="true"]::after {
        transform: translateX(13px);
        background: #fff;
      }
      .switch:hover::after,
      :host([data-state="hover"]) .switch::after {
        box-shadow: 0 0 0 6px rgba(var(--_text-rgb), var(--_hover));
      }
      .switch[aria-checked="true"]:hover::after,
      :host([data-state="hover"]) .switch[aria-checked="true"]::after {
        box-shadow: 0 0 0 6px rgba(var(--_accent-rgb), 0.14);
      }
      .switch:active::after,
      :host([data-state="pressed"]) .switch::after {
        box-shadow: 0 0 0 6px rgba(var(--_text-rgb), var(--_pressed));
      }
      :host([disabled]) .switch {
        opacity: var(--_disabled);
        pointer-events: none;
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

  /** Flip the switch (no-op while disabled) and report it. */
  toggle(): void {
    if (this.disabled) return;
    this.checked = !this.checked;
    emit<CheckedDetail>(this, "change", { checked: this.checked });
  }

  private onKey(e: KeyboardEvent): void {
    if (e.key !== " " && e.key !== "Enter") return;
    e.preventDefault();
    this.toggle();
  }

  render() {
    return html`<div
      class="switch fr"
      part="control"
      role="switch"
      tabindex=${this.disabled ? "-1" : "0"}
      aria-checked=${String(this.checked)}
      aria-disabled=${this.disabled ? "true" : nothing}
      aria-label=${this.label || nothing}
      @keydown=${this.onKey}
    ></div>`;
  }
}

customElements.define("nsb-switch", NsbSwitch);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-switch": NsbSwitch;
  }
}
