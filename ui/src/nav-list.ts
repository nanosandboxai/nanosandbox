import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import "./badge";
import { emit } from "./internal/form";
import { tokens } from "./internal/styles";
import type { ValueDetail } from "./text-field";

export type NavVariant = "sidebar" | "rail";

/**
 * `<nsb-nav-item value="keys" count="4"><svg slot="icon">…</svg>Provider
 * keys</nsb-nav-item>`: one place in a nav list. An 18 px monochrome icon
 * (`icon` slot, muted; accent only when `current`), the label, and a count
 * (mono in the sidebar, a badge in the rail). `current` sets
 * aria-current="page" with the accent tint and the 2 px bar. With `href`
 * it is a link, else a button. The rail variant (set by its `nsb-nav-list`)
 * is a 36 px square named by `label` (also its tooltip).
 */
export class NsbNavItem extends LitElement {
  static shadowRootOptions = { ...LitElement.shadowRootOptions, delegatesFocus: true };

  static properties = {
    value: {},
    href: {},
    label: {},
    count: { type: Number },
    current: { type: Boolean, reflect: true },
    variant: { reflect: true }
  };

  value = "";
  href = "";
  /** Accessible name (required in the rail, where the text is not shown). */
  label = "";
  count: number | undefined = undefined;
  current = false;
  variant: NavVariant = "sidebar";

  static styles = [
    tokens,
    // :host([variant="rail"]) .item: rail: a 36 px square, icon only.
    css`
      :host {
        display: block;
      }
      :host([hidden]) {
        display: none;
      }
      .item {
        all: unset;
        box-sizing: border-box;
        position: relative;
        display: flex;
        align-items: center;
        gap: 10px;
        width: 100%;
        padding: 7px 10px;
        border-radius: 7px;
        font: 12.5px/1.45 var(--_sans);
        color: var(--_text-subtle);
        cursor: pointer;
        transition:
          background-color var(--_fast) var(--_ease),
          color var(--_fast) var(--_ease);
      }
      .item:hover,
      :host([data-state="hover"]) .item {
        background: rgba(var(--_text-rgb), 0.05);
        color: var(--_text);
      }
      .item:focus-visible,
      :host([data-state="focus"]) .item {
        outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
        outline-offset: -2px;
      }
      ::slotted([slot="icon"]) {
        width: 18px;
        height: 18px;
        flex: none;
        color: var(--_text-muted);
        transition: color var(--_fast) var(--_ease);
      }
      :host([current]) .item {
        background: rgba(var(--_accent-rgb), 0.12);
        color: var(--_text);
      }
      :host([current]) ::slotted([slot="icon"]) {
        color: var(--_accent);
      }
      :host([current]) .item::before {
        content: "";
        position: absolute;
        left: -8px;
        top: 8px;
        bottom: 8px;
        width: 2px;
        border-radius: 2px;
        background: var(--_accent);
      }
      .count {
        margin-left: auto;
        font: 10.5px var(--_mono);
        color: var(--_text-muted);
      }
      :host([variant="rail"]) .item {
        width: 36px;
        height: 36px;
        padding: 0;
        justify-content: center;
        border-radius: var(--_r-md);
        color: var(--_text-muted);
      }
      :host([variant="rail"]) .item:hover,
      :host([variant="rail"][data-state="hover"]) .item {
        background: rgba(var(--_text-rgb), 0.06);
        color: var(--_text-subtle);
      }
      :host([variant="rail"]) .item:focus-visible,
      :host([variant="rail"][data-state="focus"]) .item {
        outline-offset: 0;
      }
      :host([variant="rail"][current]) .item {
        background: rgba(var(--_accent-rgb), 0.12);
        color: var(--_text);
      }
      :host([variant="rail"]) ::slotted([slot="icon"]) {
        color: inherit;
      }
      :host([variant="rail"]) .item::before {
        top: 9px;
        bottom: 9px;
      }
      :host([variant="rail"]) .text {
        display: none;
      }
      nsb-badge {
        position: absolute;
        top: 3px;
        right: 3px;
      }
    `
  ];

  render() {
    const rail = this.variant === "rail";
    const count =
      this.count === undefined ? nothing : rail ? html`<nsb-badge count=${this.count}></nsb-badge>` : html`<span class="count">${this.count}</span>`;
    const body = html`<slot name="icon"></slot><span class="text"><slot></slot></span>${count}`;
    const name = this.label || nothing;
    const title = rail ? name : nothing;
    const current = this.current ? "page" : nothing;
    return this.href
      ? html`<a class="item" part="item" href=${this.href} aria-label=${name} title=${title} aria-current=${current}>${body}</a>`
      : html`<button class="item" part="item" type="button" aria-label=${name} title=${title} aria-current=${current}>${body}</button>`;
  }
}

/**
 * `<nsb-nav-list label="Settings" value="keys">`: the Settings sidebar
 * (`variant="sidebar"`, 220 px) or the main rail (`variant="rail"`, 52 px),
 * holding `nsb-nav-item`s; children with `data-group` are group headings.
 * It passes its variant to its items. With `value` it owns the current
 * place: the item with that value is current, a click on another item moves
 * it there and fires `change` with `{ value }`.
 */
export class NsbNavList extends LitElement {
  static properties = {
    label: {},
    value: { reflect: true },
    variant: { reflect: true }
  };

  label = "";
  value = "";
  variant: NavVariant = "sidebar";

  static styles = [
    tokens,
    css`
      :host {
        display: block;
        width: 220px;
        background: var(--_bg-surface);
      }
      :host([variant="rail"]) {
        width: 52px;
        background: var(--bg-header, #15121b);
      }
      :host([hidden]) {
        display: none;
      }
      nav {
        display: flex;
        flex-direction: column;
        gap: 2px;
        height: 100%;
        padding: 14px 10px;
      }
      :host([variant="rail"]) nav {
        align-items: center;
        gap: 4px;
        padding: 10px 0;
      }
      ::slotted([data-group]) {
        padding: 12px 10px 4px;
        font: 600 10.5px/1.4 var(--_sans);
        text-transform: uppercase;
        letter-spacing: 0.07em;
        color: var(--_text-muted);
      }
    `
  ];

  constructor() {
    super();
    this.addEventListener("click", (e) => {
      const item = e.composedPath().find((n): n is NsbNavItem => n instanceof NsbNavItem);
      if (!this.value || !item?.value || item.value === this.value) return;
      this.value = item.value;
      emit<ValueDetail>(this, "change", { value: item.value });
    });
  }

  private items(): NsbNavItem[] {
    return [...this.querySelectorAll("nsb-nav-item")];
  }

  protected updated(changed: PropertyValues<this>): void {
    super.updated(changed);
    this.sync();
  }

  private sync(): void {
    for (const item of this.items()) {
      item.variant = this.variant;
      if (this.value) item.current = item.value === this.value;
    }
  }

  render() {
    return html`<nav aria-label=${this.label || nothing}><slot @slotchange=${this.sync}></slot></nav>`;
  }
}

customElements.define("nsb-nav-item", NsbNavItem);
customElements.define("nsb-nav-list", NsbNavList);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-nav-item": NsbNavItem;
    "nsb-nav-list": NsbNavList;
  }
}
