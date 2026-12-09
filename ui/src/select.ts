import { css, html, nothing } from "lit";
import type { ControlSize } from "./button";
import { VALID, emit, type Validation } from "./internal/form";
import { FormElement } from "./internal/form-element";
import { icons } from "./internal/icons";
import { uid } from "./internal/ids";
import { LEAVE_MS, nextFrame, popoverMotion } from "./internal/motion";
import { AnchoredPopover } from "./internal/popover";
import { helpText, tokens } from "./internal/styles";
import type { ValueDetail } from "./text-field";

export interface SelectOption {
  value: string;
  label: string;
  /** Right-aligned mono detail (a model id, "no key", …). */
  meta?: string;
  disabled?: boolean;
}

/**
 * `<nsb-select>`: a custom popover listbox (not a native `<select>`), set
 * through `.options`. The trigger is a select-only combobox: focus stays on
 * it and `aria-activedescendant` points at the highlighted option. ↑/↓ move
 * (wrapping, skipping disabled options), Home/End, type to jump, Enter/Space
 * pick, Esc/Tab close; outside clicks close. The list is shown in the top
 * layer (internal/popover.ts), so overflow ancestors never clip it; it opens
 * below, or above when there is no room below, and follows scroll/resize. Variants: `size="sm"`, an `icon` slot, `mono`
 * value, `error`. Fires `change` with `{ value }`. Form-associated: resets
 * to its first value, `required` without a value is invalid (valueMissing).
 */
export class NsbSelect extends FormElement {
  static properties = {
    options: { attribute: false },
    value: { reflect: true },
    label: {},
    placeholder: {},
    heading: {},
    help: {},
    error: { reflect: true },
    size: { reflect: true },
    mono: { type: Boolean, reflect: true },
    hints: { type: Boolean },
    forced: { attribute: "data-state" },
    expanded: { state: true },
    rendered: { state: true },
    visible: { state: true },
    up: { state: true },
    active: { state: true }
  };

  options: SelectOption[] = [];
  value = "";
  /** Accessible name (`nsb-row` fills it in). */
  label = "";
  /** Shown while no option is selected. */
  placeholder = "";
  /** Group label at the top of the list. */
  heading = "";
  help = "";
  error = "";
  size: ControlSize = "md";
  mono = false;
  /** Show the ↑↓ / ↵ / esc key hints under the list. */
  hints = false;
  /**
   * `data-state`: "hover" / "focus" draw the trigger in that state; "open"
   * draws the list open in place, highlighting `active` (gallery only).
   */
  forced = "";
  /** The list is open (aria-expanded). */
  expanded = false;
  /** The list is in the DOM (stays during the leave transition). */
  rendered = false;
  /** The enter transition has run. */
  visible = false;
  /** The list opens upwards. */
  up = false;
  /** Index of the highlighted option. */
  active = -1;

  private defaultValue = "";
  private readonly ids = uid("select");
  private typed = "";
  private typedTimer: ReturnType<typeof setTimeout> | undefined;
  private readonly anchored = new AnchoredPopover({
    host: this,
    anchor: () => this.trigger,
    surface: () => this.renderRoot.querySelector<HTMLElement>(".list"),
    onDismiss: () => this.hide(false),
    onPlace: (p) => (this.up = p.up)
  });

  static styles = [
    tokens,
    FormElement.formStyles,
    helpText,
    popoverMotion,
    css`
      :host {
        display: inline-flex;
        flex-direction: column;
        gap: 5px;
        width: 200px;
        min-width: 0;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .anchor {
        position: relative;
      }
      .trigger {
        display: flex;
        align-items: center;
        gap: 6px;
        height: 28px;
        padding: 0 10px;
        border: 1px solid var(--_border);
        border-radius: var(--_r-sm);
        background: var(--_bg-input);
        color: var(--_text);
        font: 12px/1 var(--_sans);
        cursor: pointer;
        outline: none;
        user-select: none;
        transition:
          border-color var(--_fast) var(--_ease),
          box-shadow var(--_fast) var(--_ease);
      }
      .trigger:hover,
      :host([data-state="hover"]) .trigger {
        border-color: var(--_border-strong);
      }
      .trigger[aria-expanded="true"] {
        border-color: var(--_border-focus);
      }
      .trigger:focus-visible,
      :host([data-state="focus"]) .trigger {
        border-color: var(--_border-focus);
        box-shadow: 0 0 0 3px rgba(var(--_accent-rgb), 0.14);
      }
      :host([error]:not([error=""])) .trigger {
        border-color: rgba(var(--_err-rgb), 0.6);
      }
      :host([disabled]) .trigger,
      :host(:disabled) .trigger {
        opacity: var(--_disabled);
        pointer-events: none;
      }
      :host([size="sm"]) .trigger {
        height: 22px;
        padding: 0 8px;
        font-size: 11.5px;
      }
      ::slotted(svg),
      .chev {
        width: 14px;
        height: 14px;
        flex: none;
        color: var(--_text-muted);
      }
      .chev {
        margin-left: auto;
        /* --move-indicator is 0 ms under reduced motion: the chevron flips instantly. */
        transition: transform var(--_move-ind) var(--_ease);
      }
      .trigger[aria-expanded="true"] .chev {
        transform: rotate(180deg);
      }
      .val {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .val.placeholder {
        color: var(--_text-muted);
      }
      :host([mono]) .val {
        font: 11.5px/1 var(--_mono);
      }
      .list {
        position: absolute;
        z-index: 30;
        left: 0;
        top: calc(100% + 4px);
        min-width: 100%;
        max-height: 280px;
        overflow-y: auto;
        padding: 4px;
        background: var(--_bg-surface);
        border: 1px solid var(--_border);
        border-radius: var(--_r-md);
        box-shadow: var(--_shadow-2);
        color: var(--_text);
        font: 12.5px/1.2 var(--_sans);
      }
      .list.up {
        top: auto;
        bottom: calc(100% + 4px);
      }
      .group {
        padding: 6px 8px 3px;
        font: 600 10.5px/1.4 var(--_sans);
        text-transform: uppercase;
        letter-spacing: 0.07em;
        color: var(--_text-muted);
      }
      .option {
        display: flex;
        align-items: center;
        gap: 8px;
        height: 28px;
        padding: 0 8px;
        border-radius: 5px;
        color: var(--_text-subtle);
        cursor: pointer;
        white-space: nowrap;
      }
      .option .check {
        width: 14px;
        height: 14px;
        flex: none;
        color: var(--_accent);
        visibility: hidden;
      }
      .option[aria-selected="true"] {
        color: var(--_text);
      }
      .option[aria-selected="true"] .check {
        visibility: visible;
      }
      .option.active {
        background: rgba(var(--_accent-rgb), 0.1);
        color: var(--_text);
      }
      .option[aria-disabled="true"] {
        opacity: var(--_disabled);
        cursor: default;
      }
      .meta {
        margin-left: auto;
        padding-left: 16px;
        font: 11px var(--_mono);
        color: var(--_text-muted);
      }
      .foot {
        display: flex;
        gap: 10px;
        align-items: center;
        padding: 6px 8px 3px;
        margin: 4px -4px 0;
        border-top: 1px solid var(--_border-subtle);
        font-size: 11px;
        color: var(--_text-muted);
      }
      .kbd {
        padding: 0 5px;
        border: 1px solid var(--_border);
        border-radius: var(--_r-xs);
        font: 11px/16px var(--_mono);
      }
    `
  ];

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.anchored.release();
    clearTimeout(this.typedTimer);
  }

  protected formValue(): string | null {
    return this.value || null;
  }

  protected takeDefaults(): void {
    this.defaultValue = this.value;
  }

  protected restoreDefaults(): void {
    this.value = this.defaultValue;
  }

  protected validation(): Validation {
    const anchor = this.trigger ?? undefined;
    if (this.error) return { flags: { customError: true }, message: this.error, anchor };
    if (this.required && !this.value) return { flags: { valueMissing: true }, message: "Choose an option.", anchor };
    return VALID;
  }

  formDisabledCallback(disabled: boolean): void {
    super.formDisabledCallback(disabled);
    if (disabled) this.hide(false);
  }

  private get trigger(): HTMLElement | null {
    return this.renderRoot.querySelector(".trigger");
  }

  private enabled(): number[] {
    return this.options.flatMap((o, i) => (o.disabled ? [] : [i]));
  }

  private optId(i: number): string {
    return `${this.ids}-o${i}`;
  }

  /** Open the list, highlighting `at` (default: the selected option). */
  async show(at?: "first" | "last"): Promise<void> {
    if (this.isDisabled || this.expanded) return;
    const en = this.enabled();
    const sel = this.options.findIndex((o) => o.value === this.value);
    this.active = at === "first" ? (en[0] ?? -1) : at === "last" ? (en[en.length - 1] ?? -1) : en.includes(sel) ? sel : (en[0] ?? -1);
    this.expanded = true;
    this.rendered = true;
    await this.updateComplete;
    // Closed again while rendering: do not start following or listening.
    if (!this.expanded) return;
    this.anchored.show();
    nextFrame(() => {
      if (this.expanded) this.visible = true;
    });
  }

  /** Close the list; focus goes back to (stays on) the trigger. */
  hide(refocus = true): void {
    if (!this.expanded) return;
    this.expanded = false;
    this.visible = false;
    this.anchored.release();
    setTimeout(() => {
      if (!this.expanded) this.rendered = false;
    }, LEAVE_MS);
    if (refocus) this.trigger?.focus();
  }

  private pick(i: number): void {
    const o = this.options[i];
    if (!o || o.disabled) return;
    this.hide();
    if (o.value === this.value) return;
    this.value = o.value;
    emit<ValueDetail>(this, "change", { value: o.value });
  }

  private moveTo(i: number): void {
    this.active = i;
    void this.updateComplete.then(() => this.renderRoot.querySelector(`#${this.optId(i)}`)?.scrollIntoView?.({ block: "nearest" }));
  }

  private move(dir: 1 | -1): void {
    const en = this.enabled();
    if (!en.length) return;
    const at = en.indexOf(this.active);
    const next = at < 0 ? (dir > 0 ? 0 : en.length - 1) : (at + dir + en.length) % en.length;
    this.moveTo(en[next]);
  }

  /** Jump to the next option whose label starts with what was typed. */
  private typeahead(ch: string): void {
    clearTimeout(this.typedTimer);
    this.typed += ch.toLowerCase();
    this.typedTimer = setTimeout(() => (this.typed = ""), 500);
    const en = this.enabled();
    const from = Math.max(0, en.indexOf(this.active) + (this.typed.length === 1 ? 1 : 0));
    for (let k = 0; k < en.length; k++) {
      const i = en[(from + k) % en.length];
      if (this.options[i].label.toLowerCase().startsWith(this.typed)) {
        this.moveTo(i);
        return;
      }
    }
  }

  private onKey(e: KeyboardEvent): void {
    if (this.isDisabled || e.altKey || e.ctrlKey || e.metaKey) return;
    const k = e.key;
    const printable = k.length === 1 && !(k === " " && !this.typed);
    if (!this.expanded) {
      if (k === "ArrowDown" || k === "ArrowUp" || k === "Enter" || k === " ") void this.show();
      else if (k === "Home" || k === "End") void this.show(k === "Home" ? "first" : "last");
      else if (printable) void this.show().then(() => this.typeahead(k));
      else return;
      e.preventDefault();
      return;
    }
    if (k === "ArrowDown" || k === "ArrowUp") this.move(k === "ArrowDown" ? 1 : -1);
    else if (k === "Home" || k === "End") {
      const en = this.enabled();
      if (en.length) this.moveTo(k === "Home" ? en[0] : en[en.length - 1]);
    } else if (printable) this.typeahead(k);
    else if (k === "Enter" || k === " ") this.pick(this.active);
    else if (k === "Escape") this.hide();
    else if (k === "Tab") {
      this.hide(false);
      return;
    } else return;
    e.preventDefault();
  }

  render() {
    const selected = this.options.find((o) => o.value === this.value);
    const message = this.error || this.help;
    const listId = `${this.ids}-list`;
    const frozen = this.forced === "open";
    const open = this.expanded || frozen;
    return html`<div class="anchor">
        <div
          class="trigger"
          part="control"
          role="combobox"
          tabindex=${this.isDisabled ? "-1" : "0"}
          aria-haspopup="listbox"
          aria-expanded=${String(open)}
          aria-controls=${(this.expanded && this.rendered) || frozen ? listId : nothing}
          aria-activedescendant=${open && this.active >= 0 ? this.optId(this.active) : nothing}
          aria-label=${this.label || nothing}
          aria-disabled=${this.isDisabled ? "true" : nothing}
          aria-required=${this.required ? "true" : nothing}
          aria-invalid=${this.error ? "true" : nothing}
          aria-describedby=${this.describedBy(message ? `${this.ids}-help` : undefined)}
          @click=${() => (this.expanded ? this.hide() : void this.show())}
          @keydown=${this.onKey}
        >
          <slot name="icon"></slot>
          <span class="val ${selected ? "" : "placeholder"}">${selected?.label ?? this.placeholder}</span>
          ${icons.chevDown("chev")}${this.descriptionNode()}
        </div>
        ${this.rendered || frozen
          ? html`<div
              id=${listId}
              class="list pop ${this.visible || frozen ? "open" : ""} ${this.up ? "up" : ""}"
              popover=${frozen ? nothing : "manual"}
              part="list"
              role="listbox"
              aria-label=${this.label || nothing}
              @mousedown=${(e: Event) => e.preventDefault()}
            >
              ${this.heading ? html`<div class="group" role="presentation">${this.heading}</div>` : nothing}
              ${this.options.map(
                (o, i) =>
                  html`<div
                    id=${this.optId(i)}
                    class="option ${i === this.active ? "active" : ""}"
                    role="option"
                    aria-selected=${String(o.value === this.value)}
                    aria-disabled=${o.disabled ? "true" : nothing}
                    @mousemove=${() => !o.disabled && i !== this.active && (this.active = i)}
                    @click=${() => this.pick(i)}
                  >
                    ${icons.check("check")}<span>${o.label}</span>${o.meta ? html`<span class="meta">${o.meta}</span>` : nothing}
                  </div>`
              )}
              ${this.hints
                ? html`<div class="foot" aria-hidden="true">
                    <span class="kbd">↑↓</span>move<span class="kbd">↵</span>select<span class="kbd">esc</span>close
                  </div>`
                : nothing}
            </div>`
          : nothing}
      </div>
      ${message
        ? html`<span id="${this.ids}-help" class="help ${this.error ? "err" : ""}" part="help"
            >${this.error ? icons.err() : nothing}${message}</span
          >`
        : nothing}`;
  }
}

customElements.define("nsb-select", NsbSelect);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-select": NsbSelect;
  }
}
