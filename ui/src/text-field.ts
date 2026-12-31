import { css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { emit } from "./internal/form";
import { FormElement } from "./internal/form-element";
import { KindField, type FieldRules, type InputKind } from "./internal/field";
import { icons } from "./internal/icons";
import { uid } from "./internal/ids";
import { fieldStyles, helpText, interaction, tokens } from "./internal/styles";

export { fieldProblem, keepChars, type FieldRules, type InputKind } from "./internal/field";
export type TextFieldType = "text" | "password" | "number" | "search";
export interface ValueDetail {
  value: string;
}

/**
 * `<nsb-text-field>`: the 28 px field, `--nsb-control-width` wide (280 px).
 * `type` text / password (with a reveal toggle) / number (value and
 * placeholder right-aligned, `suffix` slot for the muted unit 8 px after it, a
 * stepper inside the same width and ↑/↓, clamped to `min`/`max` in `step`s) /
 * search (leading glyph); `multiline` makes a resizable 3-row textarea. Slots `prefix` and `suffix` hold affixes. `help` is drawn under
 * the field; `error` replaces it, sets aria-invalid and is announced through
 * aria-describedby. `label` is the accessible name (`nsb-row` fills it in).
 * `kind` (internal/field.ts: integer, decimal, name, env-name, git-ref,
 * path, url, text) blocks characters it cannot hold while typing and checks
 * the value with `required`, `maxlength`, `min`/`max` (number kinds),
 * `step` (decimal) and the `validate` hook; the message shows under the
 * field once it was left, and the field is invalid meanwhile. A typed
 * value is never changed: only the stepper and ↑/↓ clamp. A number field
 * with no `kind` is `decimal`. Fires `input` and `change` with `{ value }`.
 * Form-associated: resets to its first value.
 */
export class NsbTextField extends KindField {
  static properties = {
    type: { reflect: true },
    label: {},
    placeholder: {},
    help: {},
    readonly: { type: Boolean, reflect: true },
    mono: { type: Boolean, reflect: true },
    min: { type: Number },
    max: { type: Number },
    step: { type: Number },
    autocomplete: {},
    multiline: { type: Boolean, reflect: true },
    revealed: { state: true }
  };

  type: TextFieldType = "text";
  /** Accessible name. */
  label = "";
  placeholder = "";
  help = "";
  readonly = false;
  /** JetBrains Mono for ids, keys and paths. */
  mono = false;
  min: number | undefined = undefined;
  max: number | undefined = undefined;
  step = 1;
  autocomplete = "off";
  /** Several lines (a `<textarea>`, 3 rows, resizable): a prompt, a note. */
  multiline = false;
  /** Password shown in clear text. */
  revealed = false;

  private readonly helpId = uid("help");
  private defaultValue = "";

  static styles = [
    tokens,
    FormElement.formStyles,
    interaction,
    helpText,
    fieldStyles,
    css`
      :host([multiline]) .field {
        height: auto;
        padding: 11px 14px;
      }
      textarea {
        all: unset;
        flex: 1;
        min-width: 0;
        min-height: 4.35em;
        font: var(--_fs-md)/1.5 var(--_sans);
        color: var(--_text);
        white-space: pre-wrap;
        resize: vertical;
      }
      textarea::placeholder {
        color: var(--_text-muted);
      }
      :host([type="number"]) input {
        text-align: right;
      }
      input::-webkit-search-cancel-button {
        display: none;
      }
      ::slotted([slot="prefix"]),
      ::slotted([slot="suffix"]) {
        font: var(--_fs-xs) var(--_mono);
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
        width: 28px;
        height: 28px;
        margin-right: -8px;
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
        margin-right: -14px;
        border-left: 1px solid var(--_border);
      }
      .stepper button {
        all: unset;
        width: 28px;
        display: grid;
        place-items: center;
        color: var(--_text-muted);
        cursor: pointer;
      }
      .stepper button + button {
        border-left: 1px solid var(--_border);
      }
      .stepper button:last-child {
        border-radius: 0 var(--_r-sm) var(--_r-sm) 0;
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

  protected effectiveKind(): InputKind {
    return this.kind === "text" && this.type === "number" ? "decimal" : this.kind;
  }

  protected rules(): FieldRules {
    return { ...super.rules(), min: this.min, max: this.max, step: this.step };
  }

  protected negative(): boolean {
    return this.min === undefined || this.min < 0;
  }

  private onInput(e: Event): void {
    e.stopPropagation();
    this.take(e.target as HTMLInputElement, (e as InputEvent).isComposing);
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
    const err = this.shownError();
    const message = err || this.note || this.help;
    const disabled = this.isDisabled;
    const kind = this.effectiveKind();
    return html`<div class="field" part="field" @click=${() => this.renderRoot.querySelector<HTMLElement>("input,textarea")?.focus()}>
        ${this.type === "search" ? icons.search("lead") : nothing}<slot name="prefix"></slot>
        ${this.multiline
          ? html`<textarea
              part="input"
              rows="3"
              .value=${live(this.value)}
              name=${this.name || nothing}
              placeholder=${this.placeholder || nothing}
              aria-label=${this.label || nothing}
              aria-invalid=${err ? "true" : nothing}
              aria-describedby=${this.describedBy(message ? this.helpId : undefined)}
              aria-required=${this.required ? "true" : nothing}
              ?disabled=${disabled}
              ?readonly=${this.readonly}
              spellcheck="false"
              @beforeinput=${this.onBeforeInput}
              @input=${this.onInput}
              @compositionend=${this.onInput}
              @change=${() => emit<ValueDetail>(this, "change", { value: this.value })}
              @blur=${() => this.left()}
            ></textarea>`
          : html`<input
              part="input"
              type=${inputType}
              .value=${live(this.value)}
              name=${this.name || nothing}
              placeholder=${this.placeholder || nothing}
              autocomplete=${this.autocomplete}
              inputmode=${kind === "integer" ? "numeric" : kind === "decimal" ? "decimal" : nothing}
              role=${isNumber ? "spinbutton" : nothing}
              aria-valuenow=${isNumber && this.value !== "" ? this.value : nothing}
              aria-valuemin=${isNumber && this.min !== undefined ? this.min : nothing}
              aria-valuemax=${isNumber && this.max !== undefined ? this.max : nothing}
              aria-label=${this.label || nothing}
              aria-invalid=${err ? "true" : nothing}
              aria-describedby=${this.describedBy(message ? this.helpId : undefined)}
              aria-required=${this.required ? "true" : nothing}
              ?disabled=${disabled}
              ?readonly=${this.readonly}
              spellcheck="false"
              @beforeinput=${this.onBeforeInput}
              @input=${this.onInput}
              @compositionend=${this.onInput}
              @change=${() => emit<ValueDetail>(this, "change", { value: this.value })}
              @blur=${() => this.left()}
              @keydown=${this.onKey}
            />`}
        <slot name="suffix"></slot>
        ${this.type === "password"
          ? html`<button
              class="reveal fr"
              type="button"
              aria-label=${this.revealed ? "Hide" : "Show"}
              title=${this.revealed ? "Hide" : "Show"}
              aria-pressed=${String(this.revealed)}
              ?disabled=${disabled}
              @click=${() => (this.revealed = !this.revealed)}
            >
              ${this.revealed ? icons.eyeOff() : icons.eye()}
            </button>`
          : nothing}
        ${isNumber
          ? html`<span class="stepper">
              <button type="button" tabindex="-1" aria-label="Less" title="Less" @click=${() => this.stepBy(-1)}>${icons.minus()}</button>
              <button type="button" tabindex="-1" aria-label="More" title="More" @click=${() => this.stepBy(1)}>${icons.plus()}</button>
            </span>`
          : nothing}
        ${this.descriptionNode()}
      </div>
      ${message
        ? html`<span id=${this.helpId} class="help ${err ? "err" : ""}" part="help"
            >${err ? icons.err() : nothing}${message}</span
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
