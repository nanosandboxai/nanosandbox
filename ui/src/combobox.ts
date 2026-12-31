import { css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { emit } from "./internal/form";
import { FormElement } from "./internal/form-element";
import { KindField } from "./internal/field";
import { icons } from "./internal/icons";
import { uid } from "./internal/ids";
import { LEAVE_MS, nextFrame, popoverMotion } from "./internal/motion";
import { AnchoredPopover } from "./internal/popover";
import { fieldStyles, helpText, listStyles, tokens } from "./internal/styles";
import type { ValueDetail } from "./text-field";
import "./chip";
import type { ChipTone } from "./chip";

export interface ComboboxOption {
  value: string;
  /** Shown instead of the value. */
  label?: string;
  /** Right-aligned muted detail. */
  detail?: string;
  /** A chip at the right end, after the detail. */
  chip?: string;
  chipTone?: ChipTone;
}

/** Does `o` match the typed text? */
export type ComboboxFilter = (o: ComboboxOption, text: string) => boolean;

/** Case-insensitive substring of the value or the label. */
export const substring: ComboboxFilter = (o, text) => {
  const t = text.toLowerCase();
  return o.value.toLowerCase().includes(t) || (o.label ?? "").toLowerCase().includes(t);
};

/**
 * `<nsb-combobox>`: free text with a filtered suggestion list, the
 * `nsb-text-field` look and width (`--nsb-control-width`, or 100 % when the
 * host is stretched). The list is in the top layer (internal/popover.ts), at
 * least the field's width, below or flipped above; options are one line,
 * cut with an ellipsis, the full value as their `title`. Typing filters
 * (`filter`, default case-insensitive substring); a click, the chevron or
 * ↓ shows every option. ↑/↓ move (wrapping), Enter picks the highlighted
 * option (else keeps the text), Esc closes (a second Esc leaves the text
 * alone), Tab keeps the typed text. "No matches" shows only when there are
 * options. ARIA combobox: the input has `role="combobox"`, `aria-expanded`,
 * `aria-controls` and `aria-activedescendant` into the same shadow root.
 * With `inline` the options are always there, below the field and in the page's flow, and a
 * picked one is also told by `pick` (`{ value }`): for a box that is only there to choose one.
 * Slots `prefix` and `suffix` (before the chevron) hold affixes. Fires
 * `input` (each edit) and `change` (picked, Enter, blur) with `{ value }`. Form-associated: resets to its first value; `required`.
 * `kind`, `maxlength` and `validate` work as on `nsb-text-field`: the typed
 * text is filtered and checked (a picked option too).
 */
export class NsbCombobox extends KindField {
  static properties = {
    options: { attribute: false },
    label: {},
    placeholder: {},
    help: {},
    mono: { type: Boolean, reflect: true },
    inline: { type: Boolean, reflect: true },
    filter: { attribute: false },
    forced: { attribute: "data-state" },
    expanded: { state: true },
    rendered: { state: true },
    visible: { state: true },
    up: { state: true },
    active: { state: true },
    typed: { state: true }
  };

  options: ComboboxOption[] = [];
  /** Accessible name (`nsb-row` fills it in). */
  label = "";
  placeholder = "";
  help = "";
  mono = false;
  inline = false;
  filter: ComboboxFilter = substring;
  /** `data-state`: "hover" / "focus" draw the field so; "open" draws the list in place (gallery). */
  forced = "";
  expanded = false;
  rendered = false;
  visible = false;
  up = false;
  /** Index into the shown options (-1: none). */
  active = -1;
  /** The list filters by the text (it was typed, not just opened). */
  typed = false;

  private defaultValue = "";
  /** The value last reported with `change`. */
  private committed = "";
  private readonly ids = uid("combo");
  private readonly anchored = new AnchoredPopover({
    host: this,
    anchor: () => this.renderRoot.querySelector(".field"),
    surface: () => this.renderRoot.querySelector<HTMLElement>(".list"),
    onDismiss: () => this.hide(),
    onPlace: (p) => (this.up = p.up)
  });

  static styles = [
    tokens,
    FormElement.formStyles,
    helpText,
    fieldStyles,
    popoverMotion,
    listStyles,
    css`
      .chev {
        width: 14px;
        height: 14px;
        flex: none;
        margin-right: -2px;
        color: var(--_text-muted);
        cursor: pointer;
        transition: transform var(--_move-ind) var(--_ease);
      }
      .chev.open {
        transform: rotate(180deg);
      }
      .anchor {
        position: relative;
      }
      .list {
        min-width: 100%;
        max-width: min(480px, calc(100vw - 16px));
        max-height: 280px;
      }
      .lbl {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      :host([mono]) .lbl {
        font: var(--_fs-xs) var(--_mono);
      }
      :host([inline]) .list {
        position: static;
        width: auto;
        max-width: none;
        max-height: 230px;
        margin: 8px 0 0;
        padding: 0;
        overflow-y: auto;
        border: 0;
        background: none;
        box-shadow: none;
      }
      :host([inline]) .option {
        min-height: 36px;
      }
      mark {
        background: none;
        color: var(--_accent-ink);
        font-weight: 600;
      }
      .empty {
        color: var(--_text-muted);
        cursor: default;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.committed = this.value;
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.anchored.release();
  }

  protected formValue(): string {
    return this.value;
  }

  protected takeDefaults(): void {
    this.defaultValue = this.value;
  }

  protected restoreDefaults(): void {
    this.value = this.committed = this.defaultValue;
  }

  formDisabledCallback(disabled: boolean): void {
    super.formDisabledCallback(disabled);
    if (disabled) this.hide();
  }

  private get input(): HTMLInputElement | null {
    return this.renderRoot.querySelector("input");
  }

  /** The options the list shows: filtered once something was typed. */
  shown(): ComboboxOption[] {
    const t = this.value.trim();
    return this.typed && t ? this.options.filter((o) => this.filter(o, t)) : this.options;
  }

  /** The options are drawn, and the arrow keys walk them. */
  private get isOpen(): boolean {
    return this.expanded || (this.inline && this.options.length > 0);
  }

  private optId(i: number): string {
    return `${this.ids}-o${i}`;
  }

  /** Open the list (nothing to suggest: stays closed). */
  async show(): Promise<void> {
    if (this.isDisabled || this.inline || this.expanded || this.options.length === 0 || this.forced === "open") return;
    this.expanded = true;
    this.rendered = true;
    await this.updateComplete;
    if (!this.expanded) return;
    this.anchored.show();
    nextFrame(() => {
      if (this.expanded) this.visible = true;
    });
  }

  hide(): void {
    if (this.inline) this.active = -1;
    if (!this.expanded) return;
    this.expanded = false;
    this.visible = false;
    this.active = -1;
    this.anchored.release();
    setTimeout(() => {
      if (!this.expanded) this.rendered = false;
    }, LEAVE_MS);
  }

  /** Report the value with `change` when it moved since the last report. */
  private commit(): void {
    if (this.value === this.committed) return;
    this.committed = this.value;
    emit<ValueDetail>(this, "change", { value: this.value });
  }

  private pick(o: ComboboxOption): void {
    this.hide();
    this.typed = false;
    if (o.value !== this.value) {
      this.value = o.value;
      emit<ValueDetail>(this, "input", { value: o.value });
    }
    this.commit();
    if (this.inline) emit<ValueDetail>(this, "pick", { value: o.value });
  }

  private onInput(e: Event): void {
    e.stopPropagation();
    if (!this.take(e.target as HTMLInputElement, (e as InputEvent).isComposing)) return;
    this.typed = true;
    this.active = -1;
    if (this.expanded) void this.updateComplete.then(() => this.expanded && this.anchored.place());
    else void this.show();
  }

  private move(dir: 1 | -1): void {
    const n = this.shown().length;
    if (n === 0) return;
    this.active = this.active < 0 ? (dir > 0 ? 0 : n - 1) : (this.active + dir + n) % n;
    void this.updateComplete.then(() => this.renderRoot.querySelector(`#${this.optId(this.active)}`)?.scrollIntoView?.({ block: "nearest" }));
  }

  private onKey(e: KeyboardEvent): void {
    // IME composition: its keys (Enter confirms a candidate) are not ours.
    if (this.isDisabled || e.ctrlKey || e.metaKey || e.isComposing || e.keyCode === 229) return;
    const k = e.key;
    if (k === "ArrowDown" || k === "ArrowUp") {
      e.preventDefault();
      if (this.isOpen) this.move(k === "ArrowDown" ? 1 : -1);
      else {
        this.typed = false;
        void this.show().then(() => this.move(k === "ArrowDown" ? 1 : -1));
      }
    } else if (k === "Enter") {
      const o = this.isOpen ? this.shown()[this.active] : undefined;
      if (o) {
        // Picking is the whole action: a form's Enter-to-send does not run.
        e.preventDefault();
        e.stopPropagation();
        this.pick(o);
      } else {
        this.hide();
        this.commit();
      }
    } else if (k === "Escape" && this.expanded) {
      e.preventDefault();
      e.stopPropagation();
      this.hide();
    } else if (k === "Tab") this.hide();
  }

  private toggle(): void {
    if (this.expanded) this.hide();
    else {
      this.typed = false;
      void this.show();
    }
    this.input?.focus();
  }

  /** The label with the typed text marked. */
  private mark(text: string) {
    const t = this.typed ? this.value.trim() : "";
    const i = t ? text.toLowerCase().indexOf(t.toLowerCase()) : -1;
    return i < 0 ? text : html`${text.slice(0, i)}<mark>${text.slice(i, i + t.length)}</mark>${text.slice(i + t.length)}`;
  }

  render() {
    const err = this.shownError();
    const message = err || this.note || this.help;
    const listId = `${this.ids}-list`;
    const frozen = this.forced === "open";
    const drawn = this.rendered || frozen || (this.inline && this.options.length > 0);
    const open = this.isOpen || frozen;
    const shown = this.shown();
    return html`<div class="anchor">
      <div class="field" part="field" @click=${() => this.input?.focus()}>
        <slot name="prefix"></slot>
        <input
          part="input"
          role="combobox"
          .value=${live(this.value)}
          name=${this.name || nothing}
          placeholder=${this.placeholder || nothing}
          autocomplete="off"
          spellcheck="false"
          aria-autocomplete="list"
          aria-expanded=${String(open)}
          aria-controls=${drawn ? listId : nothing}
          aria-activedescendant=${open && this.active >= 0 ? this.optId(this.active) : nothing}
          aria-label=${this.label || nothing}
          aria-invalid=${err ? "true" : nothing}
          aria-required=${this.required ? "true" : nothing}
          aria-describedby=${this.describedBy(message ? `${this.ids}-help` : undefined)}
          ?disabled=${this.isDisabled}
          @beforeinput=${this.onBeforeInput}
          @input=${this.onInput}
          @compositionend=${this.onInput}
          @click=${() => this.isOpen || this.toggle()}
          @keydown=${this.onKey}
          @blur=${() => {
            this.hide();
            this.left();
            this.commit();
          }}
        />
        <slot name="suffix"></slot>
        ${this.inline
          ? nothing
          : html`<span
              @click=${(e: Event) => {
                e.stopPropagation();
                this.toggle();
              }}
              @mousedown=${(e: Event) => e.preventDefault()}
              >${icons.chevDown(open ? "chev open" : "chev")}</span
            >`}${this.descriptionNode()}
      </div>
      ${drawn
        ? html`<div
            id=${listId}
            class="list pop ${this.visible || frozen || this.inline ? "open" : ""} ${this.up ? "up" : ""}"
            popover=${frozen || this.inline ? nothing : "manual"}
            part="list"
            role="listbox"
            aria-label=${this.label || nothing}
            @mousedown=${(e: Event) => e.preventDefault()}
          >
            ${shown.length === 0
              ? html`<div class="option empty" role="presentation">No matches</div>`
              : shown.map(
                  (o, i) =>
                    html`<div
                      id=${this.optId(i)}
                      class="option ${i === this.active ? "active" : ""}"
                      role="option"
                      aria-selected=${String(i === this.active)}
                      title=${o.label ? `${o.label} (${o.value})` : o.value}
                      @mousemove=${() => i !== this.active && (this.active = i)}
                      @click=${() => this.pick(o)}
                    >
                      <span class="lbl">${this.mark(o.label ?? o.value)}</span>${o.detail ? html`<span class="meta">${o.detail}</span>` : nothing}
                      ${o.chip ? html`<nsb-chip tone=${o.chipTone ?? "neutral"}>${o.chip}</nsb-chip>` : nothing}
                    </div>`
                )}
          </div>`
        : nothing}
      </div>
      ${message
        ? html`<span id="${this.ids}-help" class="help ${err ? "err" : ""}" part="help"
            >${err ? icons.err() : nothing}${message}</span
          >`
        : nothing}`;
  }
}

customElements.define("nsb-combobox", NsbCombobox);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-combobox": NsbCombobox;
  }
}
