import { css, html, nothing } from "lit";
import "./icon-button";
import { icons } from "./internal/icons";
import { OverlayElement } from "./internal/overlay";
import { tokens } from "./internal/styles";

/** The sheet's leave (--motion-base) plus a frame of slack. */
const SHEET_LEAVE_MS = 220;

/**
 * `<nsb-sheet heading="Environment" sub="…">`: forms and detail that need
 * more room than a dialog while the page stays in view. `placement="end"`
 * (default, a 320 px side panel; `--sheet-width`) or `"bottom"`. Slots:
 * default (scrolling content, usually `nsb-row`s), `meta` (next to the
 * heading, e.g. a chip), `actions` (buttons that act on the list below, e.g.
 * Add: on the heading's line, at its right end, before the close button)
 * and `footer` (the form's buttons). A close button is built in.
 * Modal like `nsb-dialog`: focus trapped and returned, Esc / scrim close
 * unless `persistent`, `close` with the `data-close` value. Slides 24 px
 * and fades in (slow, emphasized), out at base speed.
 */
export class NsbSheet extends OverlayElement {
  static properties = {
    sub: {},
    placement: { reflect: true }
  };

  /** One line under the heading. */
  sub = "";
  placement: "end" | "bottom" = "end";
  protected readonly leaveMs = SHEET_LEAVE_MS;

  static styles = [
    tokens,
    OverlayElement.overlayStyles,
    // .panel: no shift under reduced motion: a fade only.
    css`
      :host {
        --_shift: 24px;
      }
      dialog[open] {
        justify-items: end;
        align-items: stretch;
      }
      :host([placement="bottom"]) dialog[open] {
        justify-items: stretch;
        align-items: end;
      }
      .panel {
        display: flex;
        flex-direction: column;
        width: var(--sheet-width, 480px);
        max-width: calc(100% - 28px);
        height: calc(100% - 28px);
        margin: 14px;
        min-height: 0;
        border-radius: var(--_r-lg);
        overflow: hidden;
        opacity: 0;
        transform: translateX(calc(var(--_shift) * (1 - var(--_reduce))));
        transition:
          opacity var(--_base) var(--_ease-acc),
          transform var(--_base) var(--_ease-acc);
      }
      :host([placement="bottom"]) .panel {
        width: 100%;
        height: auto;
        max-height: 70%;
        border-width: 1px 0 0;
        border-radius: var(--_r-xl) var(--_r-xl) 0 0;
        transform: translateY(calc(var(--_shift) * (1 - var(--_reduce))));
      }
      .open .panel {
        opacity: 1;
        transform: none;
        transition-duration: var(--_slow);
        transition-timing-function: var(--_ease-emph);
      }
      header {
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 12px 12px 12px 20px;
        border-bottom: 1px solid var(--_border);
      }
      .actions {
        display: flex;
        align-items: center;
        gap: 8px;
        margin-left: auto;
      }
      .actions[hidden] {
        display: none;
      }
      header nsb-icon-button {
        margin-left: auto;
      }
      .actions:not([hidden]) + nsb-icon-button {
        margin-left: 0;
      }
      .sub {
        padding: 12px 20px;
        color: var(--_text-muted);
        font-size: var(--_fs-sm);
        border-bottom: 1px solid var(--_border-subtle);
      }
      .content {
        flex: 1;
        min-height: 0;
        overflow: auto;
        padding: 14px 20px;
      }
      footer {
        display: flex;
        justify-content: flex-end;
        gap: 8px;
        padding: 14px 20px;
        border-top: 1px solid var(--_border-subtle);
      }
    `
  ];

  protected panel() {
    return html`<aside class="panel" part="panel" tabindex="-1">
      <header>
        <h3 id="${this.ids}-h">${this.heading}</h3>
        <slot name="meta"></slot>
        <div class="actions" ?hidden=${!this.slotted.has("actions")}><slot name="actions"></slot></div>
        <nsb-icon-button label="Close" @click=${() => this.close()}>${icons.x()}</nsb-icon-button>
      </header>
      ${this.sub ? html`<div class="sub">${this.sub}</div>` : nothing}
      <div class="content"><slot></slot></div>
      <footer ?hidden=${!this.slotted.has("footer")}><slot name="footer"></slot></footer>
    </aside>`;
  }
}

customElements.define("nsb-sheet", NsbSheet);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sheet": NsbSheet;
  }
}
