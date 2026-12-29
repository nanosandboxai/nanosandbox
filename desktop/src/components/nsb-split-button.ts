import { LitElement, css, html, nothing } from "lit";
import { boxSizing, buttonStyles } from "../styles/shared";
import { shortcut } from "../keymap";
import { KeyHints, keyHint, withHint } from "../key-hints";
import { barIcon, barIconStyles } from "./icons";
import { navIndex, toolbarStyles } from "./toolbar.styles";

/** The chevron menu's items: what each fires. */
export const SPLIT_ITEMS = [
  { event: "nsb-new-agent", label: "New sandbox", kbd: () => keyHint("new-sandbox", shortcut("N")) },
  { event: "nsb-import", label: "Import sandbox.yml", kbd: () => "" }
] as const;

/**
 * New sandbox, in the title line of the Workspace and the Sandboxes page:
 * the button fires `nsb-new-agent`; its chevron opens a menu of New sandbox
 * (⌘N) and Import sandbox.yml (`nsb-import`). The menu takes ↑/↓ (Tab stays
 * inside), Enter and Esc, and closes on an outside click.
 */
export class NsbSplitButton extends LitElement {
  /** Re-render when the shortcuts change (the hints are read at render time). */
  protected readonly hints = new KeyHints(this);

  static properties = {
    open: { state: true }
  };

  /** The chevron menu is open. */
  open = false;

  static styles = [
    toolbarStyles,
    barIconStyles,
    buttonStyles,
    css`
      ${boxSizing}
      :host {
        display: inline-flex;
        position: relative;
        flex: none;
      }
      .btn.main {
        gap: 7px;
        padding: 0 12px 0 15px;
        border-right: 0;
        border-radius: var(--radius-full) 0 0 var(--radius-full);
      }
      .btn.more {
        padding: 0 13px 0 10px;
        border-left: 1px solid rgba(var(--on-accent-rgb), 0.22);
        border-radius: 0 var(--radius-full) var(--radius-full) 0;
      }
      .menu {
        right: 0;
        width: 250px;
      }
    `
  ];

  private fire(name: string): void {
    this.dispatchEvent(new CustomEvent(name, { detail: {}, bubbles: true, composed: true }));
  }

  private items(): HTMLButtonElement[] {
    return [...this.renderRoot.querySelectorAll<HTMLButtonElement>('.menu [role="menuitem"]')];
  }

  private async toggle(): Promise<void> {
    this.open = !this.open;
    if (!this.open) return;
    await this.updateComplete;
    this.items()[0]?.focus();
  }

  /** Close, then give focus back to the button that opened it. */
  private async close(): Promise<void> {
    this.open = false;
    await this.updateComplete;
    this.renderRoot.querySelector<HTMLButtonElement>(".more")?.focus();
  }

  private choose(event: string): void {
    this.open = false;
    this.fire(event);
  }

  private onKey(e: KeyboardEvent): void {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      void this.close();
      return;
    }
    const items = this.items();
    const current = items.findIndex((b) => b === this.shadowRoot?.activeElement);
    const next = navIndex(e.key, e.shiftKey, current, items.length);
    if (next === null) return;
    e.preventDefault();
    items[next]?.focus();
  }

  private renderMenu() {
    if (!this.open) return nothing;
    return html`<div class="backdrop" @click=${() => (this.open = false)}></div>
      <div class="menu" role="menu" aria-label="New sandbox" @keydown=${(e: KeyboardEvent) => this.onKey(e)}>
        ${SPLIT_ITEMS.map((i) => {
          const kbd = i.kbd();
          return html`<button role="menuitem" class="it" @click=${() => this.choose(i.event)}>
            ${i.label}${kbd ? html`<span class="d">${kbd}</span>` : nothing}
          </button>`;
        })}
      </div>`;
  }

  render() {
    return html`<button
        class="btn primary main"
        title=${withHint("New sandbox", keyHint("new-sandbox", shortcut("N")))}
        aria-label="New sandbox"
        @click=${() => this.fire("nsb-new-agent")}
      >
        ${barIcon("plus")}New sandbox</button
      ><button
        class="btn primary more"
        title="More ways to create a sandbox"
        aria-label="More ways to create a sandbox"
        aria-haspopup="menu"
        aria-expanded=${this.open ? "true" : "false"}
        @click=${() => void this.toggle()}
      >
        ${barIcon("chev")}
      </button>
      ${this.renderMenu()}`;
  }
}

customElements.define("nsb-split-button", NsbSplitButton);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-split-button": NsbSplitButton;
  }
}
