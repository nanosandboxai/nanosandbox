import { css, html } from "lit";
import { LEAVE_MS } from "./internal/motion";
import { OverlayElement } from "./internal/overlay";
import { tokens } from "./internal/styles";

/**
 * `<nsb-dialog heading="Remove sandbox?" tone="danger">`: a modal confirm.
 * Slots: default (the description under the heading), `icon` (the 32 px
 * glyph tile, red for `tone="danger"`), `body` (extra content such as a
 * checkbox) and `actions` (footer buttons, right-aligned; the destructive
 * confirm is `<nsb-button variant="danger" solid data-close="confirm">`).
 * Focus is trapped and returned; Esc and scrim clicks close unless
 * `persistent`; `close` reports the `data-close` value ("" for Esc/scrim).
 * `tone="danger"` makes it an alertdialog. Enters with fade + scale .96
 * (emphasized), leaves with a quick fade.
 */
export class NsbDialog extends OverlayElement {
  static properties = {
    tone: { reflect: true }
  };

  tone: "default" | "danger" = "default";
  protected readonly leaveMs = LEAVE_MS;

  static styles = [
    tokens,
    OverlayElement.overlayStyles,
    // .panel: a tall body scrolls; the heading and the actions stay in view.
    css`
      dialog[open] {
        place-items: center;
      }
      .panel {
        width: var(--dialog-width, 460px);
        max-width: calc(100% - 32px);
        max-height: calc(100dvh - 32px);
        display: flex;
        flex-direction: column;
        border-radius: var(--_r-xl);
        opacity: 0;
        transform: scale(var(--_pop-scale));
        transition:
          opacity var(--_fast) var(--_ease-acc),
          transform var(--_fast) var(--_ease-acc);
      }
      .open .panel {
        opacity: 1;
        transform: none;
        transition-duration: var(--_base);
        transition-timing-function: var(--_ease-emph);
      }
      header {
        display: flex;
        gap: 12px;
        align-items: flex-start;
        padding: 22px 24px 0;
      }
      .glyph {
        width: 32px;
        height: 32px;
        flex: none;
        display: grid;
        place-items: center;
        border-radius: var(--_r-md);
        background: rgba(var(--_accent-rgb), 0.1);
        color: var(--_accent);
      }
      :host([tone="danger"]) .glyph {
        background: rgba(var(--_err-rgb), 0.1);
        color: var(--_err);
      }
      ::slotted(svg) {
        width: 16px;
        height: 16px;
      }
      p {
        margin: 4px 0 0;
        color: var(--_text-subtle);
        font-size: var(--_fs-md);
      }
      header,
      footer {
        flex: none;
      }
      .body {
        padding: 14px 24px 0;
        min-height: 0;
        overflow: auto;
      }
      .body.indent {
        padding-left: 68px;
      }
      footer {
        display: flex;
        flex-wrap: wrap;
        justify-content: flex-end;
        gap: 8px;
        margin-top: 18px;
        padding: 14px 24px;
        border-top: 1px solid var(--_border-subtle);
      }
    `
  ];

  protected dialogRole(): string {
    return this.tone === "danger" ? "alertdialog" : "dialog";
  }

  protected describedBy(): string {
    return `${this.ids}-d`;
  }

  protected panel() {
    const icon = this.slotted.has("icon");
    return html`<div class="panel" part="panel" tabindex="-1">
      <header>
        <span class="glyph" ?hidden=${!icon}><slot name="icon"></slot></span>
        <div>
          <h3 id="${this.ids}-h">${this.heading}</h3>
          <p id="${this.ids}-d"><slot></slot></p>
        </div>
      </header>
      <div class="body ${icon ? "indent" : ""}" ?hidden=${!this.slotted.has("body")}><slot name="body"></slot></div>
      <footer><slot name="actions"></slot></footer>
    </div>`;
  }
}

customElements.define("nsb-dialog", NsbDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-dialog": NsbDialog;
  }
}
