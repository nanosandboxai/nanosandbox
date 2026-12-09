import { css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { VALID, emit, type Validation } from "./internal/form";
import { FormElement } from "./internal/form-element";
import { icons } from "./internal/icons";
import { uid } from "./internal/ids";
import { helpText, interaction, tokens } from "./internal/styles";

export type TextFieldType = "text" | "password" | "number" | "search";
export interface ValueDetail {
  value: string;
}

/**
 * `<nsb-text-field>`: the 28 px field, `--nsb-control-width` wide (280 px).
 * `type` text / password (with a reveal toggle) / number (value right-aligned,
 * placeholder left-aligned, `suffix` slot for the muted unit 8 px after it, a
 * stepper inside the same width and ↑/↓, clamped to `min`/`max` in `step`s) /
 * search (leading glyph). Slots `prefix` and `suffix` hold affixes. `help` is drawn under
 * the field; `error` replaces it, sets aria-invalid and is announced through
 * aria-describedby. `label` is the accessible name (`nsb-row` fills it in).
 * Number values are clamped to `min`/`max` on blur and change. Fires
 * `input` and `change` with `{ value }`. Form-associated: resets to its
 * first value, `required` makes an empty field invalid (valueMissing).
 */
export class NsbTextField extends FormElement {
  static properties = {
    type: { reflect: true },
    value: {},
    label: {},
    placeholder: {},
    help: {},
    error: { reflect: true },
    readonly: { type: Boolean, reflect: true },
    mono: { type: Boolean, reflect: true },
    min: { type: Number },
    max: { type: Number },
    step: { type: Number },
    autocomplete: {},
    revealed: { state: true }
  };

  type: TextFieldType = "text";
  value = "";
  /** Accessible name. */
  label = "";
  placeholder = "";
  help = "";
  /** Error message; non-empty marks the field invalid. */
  error = "";
  readonly = false;
  /** JetBrains Mono for ids, keys and paths. */
  mono = false;
  min: number | undefined = undefined;
  max: number | undefined = undefined;
  step = 1;
  autocomplete = "off";
  /** Password shown in clear text. */
  revealed = false;

  private readonly helpId = uid("help");
  private defaultValue = "";

  static styles = [
    tokens,
    FormElement.formStyles,
    interaction,
    helpText,
    css`
      :host {
        display: inline-flex;
        flex-direction: column;
        gap: 5px;
        width: var(--_control-w);
        min-width: 0;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .field {
        display: flex;
        align-items: center;
        gap: 6px;
        height: 28px;
        padding: 0 10px;
        min-width: 0;
        border: 1px solid var(--_border);
        border-radius: var(--_r-sm);
        background: var(--_bg-input);
        color: var(--_text);
        cursor: text;
        transition:
          border-color var(--_fast) var(--_ease),
          box-shadow var(--_fast) var(--_ease);
      }
      .field:hover,
      :host([data-state="hover"]) .field {
        border-color: var(--_border-strong);
      }
      .field:focus-within,
      :host([data-state="focus"]) .field {
        border-color: var(--_border-focus);
        box-shadow: 0 0 0 3px rgba(var(--_accent-rgb), 0.14);
      }
      :host([error]:not([error=""])) .field {
        border-color: rgba(var(--_err-rgb), 0.6);
      }
      :host([error]:not([error=""])) .field:focus-within {
        box-shadow: 0 0 0 3px rgba(var(--_err-rgb), 0.16);
      }
      :host([disabled]) .field,
      :host(:disabled) .field {
        opacity: var(--_disabled);
        pointer-events: none;
      }
      input {
        all: unset;
        flex: 1;
        min-width: 0;
        font: 12px/1 var(--_sans);
        color: var(--_text);
      }
      input::placeholder {
        color: var(--_text-muted);
      }
      :host([mono]) input {
        font: 11.5px/1 var(--_mono);
      }
      :host([type="number"]) input {
        text-align: right;
      }
      :host([type="number"]) input:placeholder-shown {
        text-align: left;
      }
      input::-webkit-search-cancel-button {
        display: none;
      }
      ::slotted([slot="prefix"]),
      ::slotted([slot="suffix"]) {
        font: 11.5px var(--_mono);
        color: var(--_text-muted);
        white-space: nowrap;
      }
      ::slotted([slot="suffix"]) {
        margin-left: 2px;
      }
      .lead {
        width: 14px;
        height: 14px;
        flex: none;
        color: var(--_text-muted);
      }
      .reveal {
        all: unset;
        width: 22px;
        height: 22px;
        margin-right: -6px;
        display: grid;
        place-items: center;
        border-radius: var(--_r-sm);
        color: var(--_text-muted);
        cursor: pointer;
      }
      .reveal:hover {
        color: var(--_text);
      }
      .reveal svg,
      .stepper svg {
        width: 14px;
        height: 14px;
      }
      .stepper {
        display: flex;
        align-self: stretch;
        margin-right: -10px;
        border-left: 1px solid var(--_border);
      }
      .stepper button {
        all: unset;
        width: 22px;
        display: grid;
        place-items: center;
        color: var(--_text-muted);
        cursor: pointer;
      }
      .stepper button + button {
        border-left: 1px solid var(--_border);
      }
      .stepper button:last-child {
        border-radius: 0 5px 5px 0;
      }
      .stepper button:hover {
        color: var(--_text);
        background: rgba(var(--_text-rgb), 0.06);
      }
    `
  ];

  protected formValue(): string {
    return this.value;
  }

  protected takeDefaults(): void {
    this.defaultValue = this.value;
  }

  protected restoreDefaults(): void {
    this.value = this.defaultValue;
  }

  protected validation(): Validation {
    const anchor = this.renderRoot.querySelector("input") ?? undefined;
    if (this.error) return { flags: { customError: true }, message: this.error, anchor };
    if (this.required && this.value === "") return { flags: { valueMissing: true }, message: "Fill in this field.", anchor };
    return VALID;
  }

  private onInput(e: Event): void {
    e.stopPropagation();
    this.value = (e.target as HTMLInputElement).value;
    emit<ValueDetail>(this, "input", { value: this.value });
  }

  private onChange(): void {
    this.clamp();
    emit<ValueDetail>(this, "change", { value: this.value });
  }

  private onBlur(): void {
    if (this.clamp()) emit<ValueDetail>(this, "change", { value: this.value });
  }

  /** Number fields: pull a typed value back into [min, max]; true if it moved. */
  private clamp(): boolean {
    if (this.type !== "number" || this.value === "") return false;
    const n = Number(this.value);
    if (!Number.isFinite(n)) return false;
    let next = n;
    if (this.min !== undefined) next = Math.max(this.min, next);
    if (this.max !== undefined) next = Math.min(this.max, next);
    if (next === n) return false;
    this.value = String(next);
    return true;
  }

  /** Number fields: move by `dir` steps, clamped, and report it. */
  stepBy(dir: number): void {
    if (this.type !== "number" || this.isDisabled || this.readonly) return;
    const step = this.step > 0 ? this.step : 1;
    const current = Number(this.value);
    let next = (Number.isFinite(current) && this.value !== "" ? current : (this.min ?? 0)) + dir * step;
    if (this.min !== undefined) next = Math.max(this.min, next);
    if (this.max !== undefined) next = Math.min(this.max, next);
    const decimals = (String(step).split(".")[1] ?? "").length;
    const value = String(Number(next.toFixed(decimals)));
    if (value === this.value) return;
    this.value = value;
    emit<ValueDetail>(this, "input", { value });
    emit<ValueDetail>(this, "change", { value });
  }

  private onKey(e: KeyboardEvent): void {
    if (this.type !== "number") return;
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      this.stepBy(e.key === "ArrowUp" ? 1 : -1);
    }
  }

  render() {
    const isNumber = this.type === "number";
    const inputType = this.type === "password" && this.revealed ? "text" : isNumber ? "text" : this.type;
    const message = this.error || this.help;
    const disabled = this.isDisabled;
    return html`<div class="field" part="field" @click=${() => this.renderRoot.querySelector("input")?.focus()}>
        ${this.type === "search" ? icons.search("lead") : nothing}<slot name="prefix"></slot>
        <input
          part="input"
          type=${inputType}
          .value=${live(this.value)}
          name=${this.name || nothing}
          placeholder=${this.placeholder || nothing}
          autocomplete=${this.autocomplete}
          inputmode=${isNumber ? "decimal" : nothing}
          role=${isNumber ? "spinbutton" : nothing}
          aria-valuenow=${isNumber && this.value !== "" ? this.value : nothing}
          aria-valuemin=${isNumber && this.min !== undefined ? this.min : nothing}
          aria-valuemax=${isNumber && this.max !== undefined ? this.max : nothing}
          aria-label=${this.label || nothing}
          aria-invalid=${this.error ? "true" : nothing}
          aria-describedby=${this.describedBy(message ? this.helpId : undefined)}
          aria-required=${this.required ? "true" : nothing}
          ?disabled=${disabled}
          ?readonly=${this.readonly}
          spellcheck="false"
          @input=${this.onInput}
          @change=${this.onChange}
          @blur=${this.onBlur}
          @keydown=${this.onKey}
        />
        <slot name="suffix"></slot>
        ${this.type === "password"
          ? html`<button
              class="reveal fr"
              type="button"
              aria-label=${this.revealed ? "Hide" : "Show"}
              aria-pressed=${String(this.revealed)}
              ?disabled=${disabled}
              @click=${() => (this.revealed = !this.revealed)}
            >
              ${this.revealed ? icons.eyeOff() : icons.eye()}
            </button>`
          : nothing}
        ${isNumber
          ? html`<span class="stepper">
              <button type="button" tabindex="-1" aria-label="Less" @click=${() => this.stepBy(-1)}>${icons.minus()}</button>
              <button type="button" tabindex="-1" aria-label="More" @click=${() => this.stepBy(1)}>${icons.plus()}</button>
            </span>`
          : nothing}
        ${this.descriptionNode()}
      </div>
      ${message
        ? html`<span id=${this.helpId} class="help ${this.error ? "err" : ""}" part="help"
            >${this.error ? icons.err() : nothing}${message}</span
          >`
        : nothing}`;
  }
}

customElements.define("nsb-text-field", NsbTextField);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-text-field": NsbTextField;
  }
}
