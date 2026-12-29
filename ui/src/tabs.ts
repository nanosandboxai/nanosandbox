import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { emit } from "./internal/form";
import { uid } from "./internal/ids";
import { placeIndicator } from "./internal/motion";
import { step } from "./internal/roving";
import { tokens } from "./internal/styles";
import "./tooltip";
import type { ValueDetail } from "./text-field";

export interface TabItem {
  value: string;
  label: string;
  /** Mono count after the label (e.g. log lines). */
  count?: number | string;
  /** A small accent dot after the count (e.g. changes not applied). */
  dot?: boolean;
  /** The dot's tooltip and accessible name, read as part of the tab's name. */
  dotLabel?: string;
  disabled?: boolean;
  /** Draws this tab hovered or focused (gallery state cells only). */
  state?: "hover" | "focus";
}

/**
 * `<nsb-tabs .tabs=${…} value="logs">`: underline tabs, set through `.tabs`.
 * The accent underline slides to the selected tab. ← → move and select
 * (wrapping, skipping disabled), Home/End; only the selected tab is in the
 * tab order. role=tablist / tab with aria-selected and aria-controls; each
 * tab's panel is the element slotted as `slot="<value>"` (role=tabpanel,
 * only the selected one shown). Slot `actions`: buttons for the shown
 * panel's list, on the tabs' line at its right end. `compact`: tighter
 * tabs for a narrow drawer. Fires `change` with `{ value }`.
 */
export class NsbTabs extends LitElement {
  static properties = {
    tabs: { attribute: false },
    value: { reflect: true },
    label: {},
    compact: { type: Boolean, reflect: true }
  };

  tabs: TabItem[] = [];
  value = "";
  /** Accessible name of the tab list. */
  label = "";
  /**
   * Tighter tabs (6 px sides, 2 px apart; the empty actions slot takes no
   * room), so a narrow drawer keeps seven tabs with counts on one line
   * (the Sandboxes drawer at 420 px, sketch 2c).
   */
  compact = false;

  private readonly ids = uid("tabs");
  private resize: ResizeObserver | undefined;

  static styles = [
    tokens,
    css`
      :host {
        display: block;
      }
      :host([hidden]) {
        display: none;
      }
      .bar {
        display: flex;
        align-items: center;
        gap: 8px;
        border-bottom: 1px solid var(--_border);
      }
      [role="tablist"] {
        position: relative;
        display: flex;
        gap: 4px;
        flex: 1;
        min-width: 0;
        align-self: stretch;
      }
      .actions {
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 2px 0;
      }
      [role="tab"] {
        all: unset;
        position: relative;
        display: inline-flex;
        align-items: center;
        gap: 6px;
        padding: 10px 12px 11px;
        border-radius: var(--_r-xs) var(--_r-xs) 0 0;
        font: 500 var(--_fs-md)/1.2 var(--_sans);
        color: var(--_text-muted);
        cursor: pointer;
        transition: color var(--_fast) var(--_ease);
      }
      :host([compact]) .bar {
        gap: 0;
      }
      :host([compact]) [role="tablist"] {
        gap: 2px;
      }
      :host([compact]) [role="tab"] {
        padding: 10px 6px 11px;
        gap: 4px;
        font-size: var(--_fs-sm);
      }
      :host([compact]) .actions {
        gap: 0;
      }
      :host([compact]) ::slotted([slot="actions"]) {
        margin-left: 8px;
      }
      [role="tab"]:hover,
      [role="tab"][data-state="hover"] {
        color: var(--_text-subtle);
      }
      [role="tab"][aria-selected="true"] {
        color: var(--_text);
      }
      [role="tab"]:focus-visible,
      [role="tab"][data-state="focus"] {
        outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
        outline-offset: -2px;
      }
      [role="tab"][aria-disabled="true"] {
        opacity: var(--_disabled);
        pointer-events: none;
      }
      .count {
        font: var(--_fs-micro) var(--_mono);
        color: var(--_text-muted);
      }
      .dot {
        width: 6px;
        height: 6px;
        flex: none;
        border-radius: 50%;
        background: var(--_accent);
      }
      .ind {
        position: absolute;
        left: 0;
        bottom: -1px;
        height: 2px;
        border-radius: 2px;
        background: var(--_accent);
      }
      .ind.animate {
        transition:
          transform var(--_move-ind) var(--_ease),
          width var(--_move-ind) var(--_ease);
      }
      [role="tabpanel"] {
        outline: none;
      }
      [role="tabpanel"][hidden] {
        display: none;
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
    this.measure();
  }

  private measure(): void {
    const q = (sel: string) => this.renderRoot.querySelector<HTMLElement>(sel);
    placeIndicator(q(".ind"), q('[role="tab"][aria-selected="true"]'));
  }

  private select(i: number, focus = false): void {
    const t = this.tabs[i];
    if (!t || t.disabled) return;
    if (focus) void this.updateComplete.then(() => this.renderRoot.querySelectorAll<HTMLElement>('[role="tab"]')[i]?.focus());
    if (t.value === this.value) return;
    this.value = t.value;
    emit<ValueDetail>(this, "change", { value: t.value });
  }

  private onKey(e: KeyboardEvent, i: number): void {
    const en = this.tabs.flatMap((t, j) => (t.disabled ? [] : [j]));
    const next =
      e.key === "ArrowRight" ? step(en, i, 1) : e.key === "ArrowLeft" ? step(en, i, -1) : e.key === "Home" ? en[0] : e.key === "End" ? en[en.length - 1] : undefined;
    if (next === undefined) return;
    e.preventDefault();
    this.select(next, true);
  }

  render() {
    const sel = this.tabs.findIndex((t) => t.value === this.value);
    const focusable = sel >= 0 ? sel : this.tabs.findIndex((t) => !t.disabled);
    const panels = [...this.children].some((c) => c.slot && c.slot !== "actions");
    return html`<div class="bar" part="bar"><div role="tablist" part="tablist" aria-label=${this.label || nothing}>
        <span class="ind" part="indicator"></span>
        ${this.tabs.map(
          (t, i) =>
            html`<button
              id="${this.ids}-t${i}"
              type="button"
              role="tab"
              tabindex=${i === focusable ? "0" : "-1"}
              aria-selected=${String(i === sel)}
              aria-controls=${panels ? `${this.ids}-p${i}` : nothing}
              aria-disabled=${t.disabled ? "true" : nothing}
              data-state=${t.state ?? nothing}
              @click=${() => this.select(i)}
              @keydown=${(e: KeyboardEvent) => this.onKey(e, i)}
            >
              ${t.label}${t.count !== undefined ? html`<span class="count">${t.count}</span>` : nothing}${t.dot
                ? html`<nsb-tooltip text=${t.dotLabel ?? ""} wrap><span class="dot" role="img" aria-label=${t.dotLabel || nothing}></span></nsb-tooltip>`
                : nothing}
            </button>`
        )}
      </div><div class="actions"><slot name="actions"></slot></div></div>
      ${panels
        ? this.tabs.map(
            (t, i) =>
              html`<div id="${this.ids}-p${i}" role="tabpanel" part="panel" tabindex="0" aria-labelledby="${this.ids}-t${i}" ?hidden=${i !== sel}>
                <slot name=${t.value}></slot>
              </div>`
          )
        : nothing}`;
  }
}

customElements.define("nsb-tabs", NsbTabs);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-tabs": NsbTabs;
  }
}
