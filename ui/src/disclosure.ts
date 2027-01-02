import { LitElement, css, html, nothing } from "lit";
import { icons } from "./internal/icons";
import { tokens } from "./internal/styles";

/** Where `persist` keeps the open state (`localStorage`). */
export const DISCLOSURE_STORAGE_PREFIX = "nsb-disclosure:";

/** On `window`, as one with a `persist` key is folded or opened (`detail`: that key): the others with it follow. */
const KEPT = "nsb-disclosure-kept";

/**
 * `<nsb-disclosure heading="Skills" count="2" dot persist="panel.skills">`:
 * a section of a panel or drawer that folds. Its header is one line: a
 * button (chevron, `heading`, `count` in mono, and a dot
 * when `dot` is set — e.g. changes not applied, named by `dot-label`)
 * that folds and opens the section, then the `actions` slot at the right
 * end (the section's list button: Add …, Refresh), which stays on the line
 * when the section is folded. The default slot is the section's content.
 *
 * `open` (default true) reflects; a click toggles it and fires `nsb-toggle`
 * (`detail: { open }`; not the DOM's own `toggle`, which is a popover's or
 * `<details>`' `ToggleEvent`; it does not bubble). With `persist`, the open state is kept in
 * `localStorage` under `nsb-disclosure:<persist>`, read when the element
 * connects, so every section with that key opens as it was left; the ones that
 * are there already follow at once.
 *
 * `quiet` is the look of a panel full of sections: the `icon` slot takes
 * the chevron's place, and every section has a wash of its own, open or not.
 */
export class NsbDisclosure extends LitElement {
  static properties = {
    heading: {},
    count: {},
    open: { type: Boolean, reflect: true },
    dot: { type: Boolean, reflect: true },
    dotLabel: { attribute: "dot-label" },
    persist: {},
    quiet: { type: Boolean, reflect: true }
  };

  heading = "";
  /** Shown after the heading when not empty. */
  count: string | number = "";
  open = true;
  dot = false;
  dotLabel = "Changes not applied";
  /** Key for the remembered open state ("" = not remembered). */
  persist = "";
  /** The look of a panel full of sections: an icon (slot `icon`) for the chevron, and a wash. */
  quiet = false;

  static styles = [
    tokens,
    // .chev: --move-indicator is 0 ms under reduced motion: the chevron turns instantly.
    css`
      :host {
        display: flex;
        flex-direction: column;
        gap: 2px;
        min-width: 0;
        color: var(--_text);
      }
      :host([hidden]) {
        display: none;
      }
      .head {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 44px;
      }
      .toggle {
        flex: 1;
        min-width: 0;
        display: flex;
        align-items: center;
        gap: 6px;
        height: 44px;
        margin: 0;
        padding: 0;
        border: 0;
        background: none;
        color: inherit;
        font: inherit;
        text-align: left;
        cursor: pointer;
        border-radius: var(--_r-sm);
      }
      .toggle:focus {
        outline: none;
      }
      .toggle:focus-visible {
        outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
        outline-offset: var(--focus-ring-offset, 2px);
      }
      .chev {
        width: 14px;
        height: 14px;
        flex: none;
        color: var(--_text-muted);
        transition: transform var(--_move-ind) var(--_ease);
      }
      :host(:not([open])) .chev {
        transform: rotate(-90deg);
      }
      .cap {
        font: 600 var(--_fs-md)/1.4 var(--_sans);
        color: var(--_text);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .toggle:hover .cap {
        color: var(--_text);
      }
      .n {
        font: var(--_fs-xs) var(--_mono);
        color: var(--_text-muted);
      }
      .dot {
        width: 6px;
        height: 6px;
        flex: none;
        border-radius: 50%;
        background: var(--_accent);
      }
      .actions {
        display: flex;
        align-items: center;
        gap: 4px;
        flex: none;
      }
      :host([quiet]) {
        border-radius: var(--_r-md);
        background: rgba(var(--_text-rgb), 0.04);
      }
      :host([quiet]) .head {
        padding-right: 10px;
      }
      :host([quiet]) .toggle {
        gap: 11px;
        padding: 0 10px;
        border-radius: var(--_r-md);
      }
      :host([quiet]) .toggle:hover {
        background: rgba(var(--_text-rgb), 0.05);
      }
      :host([quiet]) .cap {
        font-weight: 500;
      }
      :host([quiet]) .n {
        font: var(--_fs-sm) var(--_sans);
      }
      :host([quiet]) .body {
        padding: 2px 10px 12px;
      }
      ::slotted([slot="icon"]) {
        flex: none;
        color: var(--_text-muted);
      }
      .body[hidden] {
        display: none;
      }
      .body {
        display: flex;
        flex-direction: column;
        gap: 8px;
        min-width: 0;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    const saved = this.stored();
    if (saved !== null) this.open = saved;
    window.addEventListener(KEPT, this.onKept);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(KEPT, this.onKept);
  }

  private readonly onKept = (e: Event): void => {
    if (!this.persist || (e as CustomEvent<string>).detail !== this.persist) return;
    const saved = this.stored();
    if (saved !== null) this.open = saved;
  };

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    // A key set or changed later reads its own remembered state.
    if (changed.has("persist") && changed.get("persist") !== undefined) {
      const saved = this.stored();
      if (saved !== null) this.open = saved;
    }
  }

  private stored(): boolean | null {
    if (!this.persist) return null;
    try {
      const v = localStorage.getItem(DISCLOSURE_STORAGE_PREFIX + this.persist);
      return v === "open" ? true : v === "closed" ? false : null;
    } catch {
      return null;
    }
  }

  /** Fold or open it (as a click on the header does). */
  toggle(): void {
    this.open = !this.open;
    if (this.persist) {
      try {
        localStorage.setItem(DISCLOSURE_STORAGE_PREFIX + this.persist, this.open ? "open" : "closed");
        window.dispatchEvent(new CustomEvent<string>(KEPT, { detail: this.persist }));
      } catch {
        // No storage (private mode): the state lasts while the element does.
      }
    }
    this.dispatchEvent(new CustomEvent<{ open: boolean }>("nsb-toggle", { detail: { open: this.open } }));
  }

  render() {
    const count = this.count === "" || this.count === null || this.count === undefined ? "" : String(this.count);
    return html`<div class="head" part="header">
        <button class="toggle" type="button" aria-expanded=${this.open ? "true" : "false"} aria-controls="body" @click=${() => this.toggle()}>
          ${this.quiet ? html`<slot name="icon"></slot>` : icons.chevDown("chev")}
          <span class="cap" part="heading">${this.heading}</span>
          ${count ? html`<span class="n">${count}</span>` : nothing}
          ${this.dot ? html`<span class="dot" role="img" aria-label=${this.dotLabel}></span>` : nothing}
        </button>
        <div class="actions"><slot name="actions"></slot></div>
      </div>
      <div class="body" id="body" part="body" ?hidden=${!this.open}><slot></slot></div>`;
  }
}

customElements.define("nsb-disclosure", NsbDisclosure);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-disclosure": NsbDisclosure;
  }
}
