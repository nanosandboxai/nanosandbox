import { css, html, nothing, type PropertyValues, type TemplateResult } from "lit";
import { emit } from "./internal/form";
import { FormElement } from "./internal/form-element";
import { tokens } from "./internal/styles";
import type { ValueDetail } from "./text-field";

export interface SegmentedOption {
  value: string;
  label: string;
  /** Leading glyph (an `svg` template, 13 px). */
  icon?: TemplateResult;
  disabled?: boolean;
  /** Draws this item hovered or focused (gallery state cells only). */
  state?: "hover" | "focus";
}

/**
 * `<nsb-segmented>`: 2–4 exclusive options as a radiogroup, set through
 * `.options`. A sliding indicator sits under the selected item. ←/→ (and
 * ↑/↓) move and select, wrapping and skipping disabled items; Home/End;
 * only the selected item is in the tab order. Fires `change` with
 * `{ value }`. `label` names the group. Form-associated (resets to its
 * first value). An option's `state` draws that item hovered or focused
 * (the gallery's frozen state cells).
 */
export class NsbSegmented extends FormElement {
  static properties = {
    options: { attribute: false },
    value: { reflect: true },
    label: {}
  };

  options: SegmentedOption[] = [];
  value = "";
  /** Accessible name of the group. */
  label = "";

  private defaultValue = "";
  private resize: ResizeObserver | undefined;

  static styles = [
    tokens,
    FormElement.formStyles,
    css`
      :host {
        display: inline-flex;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .group {
        position: relative;
        display: inline-flex;
        padding: 2px;
        border: 1px solid var(--_border);
        border-radius: var(--_r-sm);
        isolation: isolate;
      }
      :host([disabled]) .group,
      :host(:disabled) .group {
        opacity: var(--_disabled);
        pointer-events: none;
      }
      .ind {
        position: absolute;
        z-index: -1;
        top: 2px;
        bottom: 2px;
        left: 0;
        border-radius: var(--_r-xs);
        background: var(--_bg-elevated);
        box-shadow:
          inset 0 0 0 1px var(--_border),
          var(--_shadow-1);
      }
      .ind.animate {
        transition:
          transform var(--_move-ind) var(--_ease),
          width var(--_move-ind) var(--_ease);
      }
      .item {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        height: 22px;
        padding: 0 10px;
        border-radius: var(--_r-xs);
        font: 500 12px/1 var(--_sans);
        color: var(--_text-muted);
        cursor: pointer;
        user-select: none;
        transition: color var(--_fast) var(--_ease);
      }
      .item svg {
        width: 13px;
        height: 13px;
      }
      .item:hover,
      .item[data-state="hover"] {
        color: var(--_text-subtle);
      }
      .item[aria-checked="true"] {
        color: var(--_text);
      }
      .item[aria-disabled="true"] {
        opacity: var(--_disabled);
        cursor: default;
      }
      .item:focus {
        outline: none;
      }
      .item:focus-visible,
      .item[data-state="focus"] {
        outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
        outline-offset: 1px;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    if (typeof ResizeObserver === "function") {
      this.resize = new ResizeObserver(() => this.measure());
      this.resize.observe(this);
    }
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.resize?.disconnect();
  }

  protected updated(changed: PropertyValues<this>): void {
    super.updated(changed);
    if (changed.has("value") || changed.has("options")) this.measure();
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

  /** Move the indicator under the selected item (styles only, no re-render). */
  private measure(): void {
    const ind = this.renderRoot.querySelector<HTMLElement>(".ind");
    const on = this.renderRoot.querySelector<HTMLElement>('.item[aria-checked="true"]');
    if (!ind) return;
    // Slide only once the indicator has a place to slide from.
    ind.classList.toggle("animate", ind.offsetWidth > 0);
    ind.hidden = !on;
    ind.style.width = `${on?.offsetWidth ?? 0}px`;
    ind.style.transform = `translateX(${on?.offsetLeft ?? 0}px)`;
  }

  private items(): HTMLElement[] {
    return [...this.renderRoot.querySelectorAll<HTMLElement>(".item")];
  }

  private select(i: number, focus = false): void {
    const o = this.options[i];
    if (!o || o.disabled || this.isDisabled) return;
    if (focus) void this.updateComplete.then(() => this.items()[i]?.focus());
    if (o.value === this.value) return;
    this.value = o.value;
    emit<ValueDetail>(this, "change", { value: o.value });
  }

  private onKey(e: KeyboardEvent, i: number): void {
    const en = this.options.flatMap((o, j) => (o.disabled ? [] : [j]));
    if (!en.length) return;
    const at = Math.max(0, en.indexOf(i));
    let next: number;
    switch (e.key) {
      case "ArrowRight":
      case "ArrowDown":
        next = en[(at + 1) % en.length];
        break;
      case "ArrowLeft":
      case "ArrowUp":
        next = en[(at - 1 + en.length) % en.length];
        break;
      case "Home":
        next = en[0];
        break;
      case "End":
        next = en[en.length - 1];
        break;
      case " ":
      case "Enter":
        next = i;
        break;
      default:
        return;
    }
    e.preventDefault();
    this.select(next, true);
  }

  render() {
    const sel = this.options.findIndex((o) => o.value === this.value);
    const focusable = sel >= 0 ? sel : this.options.findIndex((o) => !o.disabled);
    return html`<div class="group" part="control" role="radiogroup" aria-label=${this.label || nothing}
      aria-disabled=${this.isDisabled ? "true" : nothing} aria-describedby=${this.describedBy()}>
      <span class="ind" part="indicator"></span>
      ${this.options.map(
        (o, i) =>
          html`<span
            class="item"
            role="radio"
            tabindex=${i === focusable && !this.isDisabled ? "0" : "-1"}
            aria-checked=${String(i === sel)}
            aria-disabled=${o.disabled ? "true" : nothing}
            data-state=${o.state ?? nothing}
            @click=${() => this.select(i)}
            @keydown=${(e: KeyboardEvent) => this.onKey(e, i)}
            >${o.icon ?? nothing}${o.label}</span
          >`
      )}
    </div>${this.descriptionNode()}`;
  }
}

customElements.define("nsb-segmented", NsbSegmented);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-segmented": NsbSegmented;
  }
}
