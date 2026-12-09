import { LitElement, css, html, nothing, type TemplateResult } from "lit";
import { uid } from "./internal/ids";
import { LEAVE_MS, nextFrame, popoverMotion } from "./internal/motion";
import { AnchoredPopover, type PlaceOptions } from "./internal/popover";
import { Typeahead, step } from "./internal/roving";
import { listStyles, tokens } from "./internal/styles";
import type { ValueDetail } from "./text-field";

export interface MenuItem {
  value: string;
  label: string;
  /** Leading glyph (an `svg` template, 16 px, monochrome). */
  icon?: TemplateResult;
  /** Right-aligned shortcut hint, e.g. "⌘L". */
  shortcut?: string;
  /** Destructive (red). */
  danger?: boolean;
  disabled?: boolean;
}
export type MenuEntry = MenuItem | { separator: true } | { heading: string };

const isItem = (e: MenuEntry): e is MenuItem => "value" in e;

/**
 * `<nsb-menu .items=${…}><nsb-icon-button slot="trigger" …></nsb-menu>`: a
 * popover menu (row actions, overflow) anchored to the slotted trigger, in
 * the top layer, opening below (above when there is no room; `align="end"`
 * right-aligns it). Clicking the trigger, or ↓ / ↑ on it, opens it with
 * focus on the menu; ↑ ↓ move (wrapping, skipping disabled), Home/End,
 * type to jump, Enter/Space activate, Esc closes and returns focus, Tab and
 * outside clicks close. role=menu / menuitem with aria-activedescendant.
 * Activating an item fires `select` with `{ value }`. `data-state="open"`
 * draws it open in place, highlighting `active` (gallery).
 */
export class NsbMenu extends LitElement {
  static properties = {
    items: { attribute: false },
    label: {},
    align: { reflect: true },
    forced: { attribute: "data-state" },
    active: { type: Number },
    expanded: { state: true },
    rendered: { state: true },
    visible: { state: true },
    up: { state: true }
  };

  items: MenuEntry[] = [];
  /** Accessible name of the menu. */
  label = "";
  align: "start" | "end" = "start";
  /** `data-state`: "open" draws it open in place (gallery). */
  forced = "";
  /** Index (into `items`) of the highlighted item. */
  active = -1;
  expanded = false;
  rendered = false;
  visible = false;
  up = false;

  private readonly ids = uid("menu");
  private readonly typeahead = new Typeahead();
  private readonly placement: PlaceOptions = { matchWidth: false };
  private readonly anchored = new AnchoredPopover({
    host: this,
    anchor: () => this.trigger,
    surface: () => this.surface,
    onDismiss: () => this.hide(false),
    onPlace: (p) => (this.up = p.up),
    place: this.placement
  });

  static styles = [
    tokens,
    popoverMotion,
    listStyles,
    css`
      :host {
        position: relative;
        display: inline-flex;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .list {
        min-width: 200px;
        width: var(--menu-width, auto);
      }
      .option svg {
        width: 16px;
        height: 16px;
        flex: none;
        color: var(--_text-muted);
      }
      .option.active svg {
        color: var(--_text);
      }
      .option.danger,
      .option.danger svg {
        color: var(--_err);
      }
      .option.danger.active {
        background: rgba(var(--_err-rgb), 0.1);
      }
      hr {
        margin: 4px -4px;
        border: 0;
        border-top: 1px solid var(--_border-subtle);
      }
    `
  ];

  disconnectedCallback(): void {
    super.disconnectedCallback();
    // Comes back closed, with no document listeners left behind.
    this.hide(false);
    this.anchored.release();
    this.typeahead.clear();
  }

  /** The slotted trigger. */
  get trigger(): HTMLElement | null {
    return this.querySelector<HTMLElement>(':scope > [slot="trigger"]');
  }

  constructor() {
    super();
    // On the host, so they see events from the slotted trigger in any engine.
    this.addEventListener("click", (e) => {
      const t = this.trigger;
      if (t && e.composedPath().includes(t)) void (this.expanded ? this.hide() : this.show());
    });
    this.addEventListener("keydown", (e) => {
      const t = this.trigger;
      if (t && e.composedPath().includes(t)) this.onTriggerKey(e);
    });
  }

  protected updated(): void {
    this.syncTrigger();
  }

  private get surface(): HTMLElement | null {
    return this.renderRoot.querySelector<HTMLElement>(".list");
  }

  private enabled(): number[] {
    return this.items.flatMap((e, i) => (isItem(e) && !e.disabled ? [i] : []));
  }

  /** Open with `at` highlighted and focus in the menu. */
  async show(at: "first" | "last" = "first"): Promise<void> {
    if (this.expanded || this.forced === "open") return;
    const en = this.enabled();
    this.active = (at === "first" ? en[0] : en[en.length - 1]) ?? -1;
    this.expanded = true;
    this.rendered = true;
    this.placement.align = this.align;
    this.syncTrigger();
    await this.updateComplete;
    if (!this.expanded) return;
    this.anchored.show();
    this.surface?.focus({ preventScroll: true });
    nextFrame(() => {
      if (this.expanded) this.visible = true;
    });
  }

  /** Close; focus goes back to the trigger unless `refocus` is false. */
  hide(refocus = true): void {
    if (!this.expanded) return;
    this.expanded = false;
    this.visible = false;
    this.anchored.release();
    this.typeahead.clear();
    this.syncTrigger();
    setTimeout(() => {
      if (!this.expanded) this.rendered = false;
    }, LEAVE_MS);
    if (refocus) this.trigger?.focus();
  }

  private syncTrigger(): void {
    const t = this.trigger;
    if (!t) return;
    t.setAttribute("aria-haspopup", "menu");
    t.setAttribute("aria-expanded", String(this.expanded));
    if (this.expanded) t.setAttribute("aria-controls", `${this.ids}-list`);
    else t.removeAttribute("aria-controls");
  }

  private activate(i: number): void {
    const e = this.items[i];
    if (!e || !isItem(e) || e.disabled) return;
    this.hide();
    this.dispatchEvent(new CustomEvent<ValueDetail>("select", { detail: { value: e.value }, bubbles: true, composed: true }));
  }

  private onTriggerKey(e: KeyboardEvent): void {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    void this.show(e.key === "ArrowDown" ? "first" : "last");
  }

  private onKey(e: KeyboardEvent): void {
    const k = e.key;
    const en = this.enabled();
    if (k === "ArrowDown" || k === "ArrowUp") this.active = step(en, this.active, k === "ArrowDown" ? 1 : -1);
    else if (k === "Home" || k === "End") this.active = (k === "Home" ? en[0] : en[en.length - 1]) ?? -1;
    else if (k === "Enter" || (k === " " && !this.typeahead.pending)) this.activate(this.active);
    else if (k === "Escape") this.hide();
    else if (k === "Tab") return this.hide(false);
    else if (k.length === 1 && !e.altKey && !e.ctrlKey && !e.metaKey) {
      const labels = this.items.map((x) => (isItem(x) ? x.label : ""));
      const i = this.typeahead.find(k, labels, en, this.active);
      if (i >= 0) this.active = i;
    } else return;
    e.preventDefault();
  }

  private entry(e: MenuEntry, i: number): TemplateResult {
    if (!isItem(e)) return "separator" in e ? html`<hr role="separator" />` : html`<div class="group" role="presentation">${e.heading}</div>`;
    return html`<div
      id="${this.ids}-${i}"
      class="option ${i === this.active ? "active" : ""} ${e.danger ? "danger" : ""}"
      role="menuitem"
      aria-disabled=${e.disabled ? "true" : nothing}
      @mousemove=${() => !e.disabled && i !== this.active && (this.active = i)}
      @click=${() => this.activate(i)}
    >
      ${e.icon ?? nothing}<span>${e.label}</span>${e.shortcut ? html`<span class="meta">${e.shortcut}</span>` : nothing}
    </div>`;
  }

  render() {
    const frozen = this.forced === "open";
    return html`<slot name="trigger" @slotchange=${this.syncTrigger}></slot>${this.rendered || frozen
        ? html`<div
            id="${this.ids}-list"
            class="list pop ${this.visible || frozen ? "open" : ""} ${this.up ? "up" : ""} ${this.align === "end" ? "end" : ""}"
            part="menu"
            popover=${frozen ? nothing : "manual"}
            role="menu"
            tabindex="-1"
            aria-label=${this.label || nothing}
            aria-activedescendant=${this.active >= 0 ? `${this.ids}-${this.active}` : nothing}
            @keydown=${this.onKey}
            @mousedown=${(e: Event) => e.preventDefault()}
          >
            ${this.items.map((e, i) => this.entry(e, i))}
          </div>`
        : nothing}`;
  }
}

customElements.define("nsb-menu", NsbMenu);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-menu": NsbMenu;
  }
}
