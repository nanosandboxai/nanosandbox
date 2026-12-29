import { css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { emit } from "./internal/form";
import { FormElement } from "./internal/form-element";
import { tokens } from "./internal/styles";

export interface NumberDetail {
  value: number;
}

/**
 * `<nsb-slider>`: a range (`role="slider"`) that always shows its value
 * (`value` + `unit`, e.g. "4 GB") and snaps to `step`; track and value fit
 * in `--nsb-control-width` (280 px). ←/↓ and →/↑ step,
 * PageDown/PageUp move a tenth of the range, Home/End jump to the ends.
 * Fires `input` while it moves and `change` when it settles, both with
 * `{ value }`. `label` is the accessible name. Form-associated (resets to
 * its first value).
 */
export class NsbSlider extends FormElement {
  static properties = {
    value: { type: Number, reflect: true },
    min: { type: Number },
    max: { type: Number },
    step: { type: Number },
    unit: {},
    label: {}
  };

  value = 0;
  min = 0;
  max = 100;
  step = 1;
  /** Appended to the value label, with its own spacing (" GB", " %"). */
  unit = "";
  /** Accessible name. */
  label = "";

  private defaultValue = 0;

  static styles = [
    tokens,
    FormElement.formStyles,
    css`
      :host {
        display: inline-flex;
        align-items: center;
        gap: 10px;
        width: var(--_control-w);
        min-width: 0;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      input {
        appearance: none;
        -webkit-appearance: none;
        flex: 1;
        min-width: 0;
        height: 18px;
        margin: 0;
        background: transparent;
        cursor: pointer;
      }
      input::-webkit-slider-runnable-track {
        height: 4px;
        border-radius: 2px;
        background: linear-gradient(to right, var(--_accent) var(--val), var(--_border-strong) var(--val));
      }
      input::-webkit-slider-thumb {
        -webkit-appearance: none;
        appearance: none;
        width: 14px;
        height: 14px;
        margin-top: -5px;
        border-radius: 50%;
        background: #fff;
        border: 2px solid var(--_accent);
        transition: box-shadow var(--_fast) var(--_ease);
      }
      input::-moz-range-track {
        height: 4px;
        border-radius: 2px;
        background: linear-gradient(to right, var(--_accent) var(--val), var(--_border-strong) var(--val));
      }
      input::-moz-range-thumb {
        width: 10px;
        height: 10px;
        border-radius: 50%;
        background: #fff;
        border: 2px solid var(--_accent);
      }
      input:hover::-webkit-slider-thumb,
      :host([data-state="hover"]) input::-webkit-slider-thumb {
        box-shadow: 0 0 0 6px rgba(var(--_accent-rgb), 0.14);
      }
      input:active::-webkit-slider-thumb,
      :host([data-state="pressed"]) input::-webkit-slider-thumb {
        box-shadow: 0 0 0 8px rgba(var(--_accent-rgb), 0.18);
      }
      input:focus {
        outline: none;
      }
      input:focus-visible::-webkit-slider-thumb,
      :host([data-state="focus"]) input::-webkit-slider-thumb {
        box-shadow:
          0 0 0 2px var(--_bg-surface),
          0 0 0 4px var(--_focus-ring);
      }
      input:disabled {
        opacity: var(--_disabled);
        cursor: default;
      }
      output {
        min-width: 46px;
        text-align: right;
        font: var(--_fs-xs) var(--_mono);
        color: var(--_text-subtle);
      }
      :host([disabled]) output,
      :host(:disabled) output {
        color: var(--_text-muted);
      }
    `
  ];

  protected formValue(): string {
    return String(this.value);
  }

  protected takeDefaults(): void {
    this.defaultValue = this.value;
  }

  protected restoreDefaults(): void {
    this.value = this.defaultValue;
  }

  /** Snap to the step grid inside [min, max]. */
  private snap(v: number): number {
    const step = this.step > 0 ? this.step : 1;
    const snapped = Math.round((v - this.min) / step) * step + this.min;
    const decimals = (String(step).split(".")[1] ?? "").length;
    return Number(Math.min(this.max, Math.max(this.min, snapped)).toFixed(decimals));
  }

  /** Snap `v`, store it and fire `input` when it moved. */
  private commit(v: number): void {
    const next = this.snap(v);
    if (next === this.value) return;
    this.value = next;
    emit<NumberDetail>(this, "input", { value: next });
  }

  private onKey(e: KeyboardEvent): void {
    if (this.isDisabled) return;
    const step = this.step > 0 ? this.step : 1;
    const page = Math.max(step, Math.round((this.max - this.min) / 10 / step) * step);
    const by: Record<string, number> = {
      ArrowRight: this.value + step,
      ArrowUp: this.value + step,
      ArrowLeft: this.value - step,
      ArrowDown: this.value - step,
      PageUp: this.value + page,
      PageDown: this.value - page,
      Home: this.min,
      End: this.max
    };
    if (!(e.key in by)) return;
    e.preventDefault();
    const before = this.value;
    this.commit(by[e.key]);
    if (this.value !== before) emit<NumberDetail>(this, "change", { value: this.value });
  }

  private onInput(e: Event): void {
    e.stopPropagation();
    this.commit(Number((e.target as HTMLInputElement).value));
  }

  render() {
    const span = this.max - this.min;
    const pct = span > 0 ? ((this.value - this.min) / span) * 100 : 0;
    const text = `${this.value}${this.unit}`;
    return html`<input
        part="control"
        type="range"
        role="slider"
        style="--val:${pct}%"
        min=${this.min}
        max=${this.max}
        step=${this.step}
        .value=${live(String(this.value))}
        aria-label=${this.label || nothing}
        aria-valuemin=${this.min}
        aria-valuemax=${this.max}
        aria-valuenow=${this.value}
        aria-valuetext=${text}
        aria-describedby=${this.describedBy()}
        ?disabled=${this.isDisabled}
        @input=${this.onInput}
        @change=${() => emit<NumberDetail>(this, "change", { value: this.value })}
        @keydown=${this.onKey}
      /><output part="value" aria-hidden="true">${text}</output>${this.descriptionNode()}`;
  }
}

customElements.define("nsb-slider", NsbSlider);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-slider": NsbSlider;
  }
}
