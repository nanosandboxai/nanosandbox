import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { icons } from "./internal/icons";
import { uid } from "./internal/ids";
import { interaction, tokens } from "./internal/styles";

export type BannerTone = "error" | "warning" | "info";

/**
 * `<nsb-banner tone="error" details="…">summary</nsb-banner>`: a full-width
 * strip under the title bar. A short summary in the default slot (one line,
 * ellipsis); the full text behind a Details disclosure (`details`, shown in
 * mono, `expanded` opens it); buttons such as Retry in the `actions` slot at
 * the end. role=alert for errors, role=status otherwise.
 */
export class NsbBanner extends LitElement {
  static properties = {
    tone: { reflect: true },
    details: {},
    expanded: { type: Boolean, reflect: true }
  };

  tone: BannerTone = "error";
  details = "";
  /** The Details text is shown. */
  expanded = false;

  private readonly ids = uid("banner");

  static styles = [
    tokens,
    interaction,
    // ::slotted(nsb-button): ghost buttons take the banner's colour.
    css`
      :host {
        --_c: var(--_err);
        --_rgb: var(--_err-rgb);
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 6px 12px;
        padding: 10px 16px;
        background: rgba(var(--_rgb), 0.1);
        border-bottom: 1px solid var(--_border-subtle);
        color: var(--_c);
        font: var(--_fs-sm)/1.45 var(--_sans);
      }
      :host([hidden]) {
        display: none;
      }
      :host([tone="warning"]) {
        --_c: var(--_warn);
        --_rgb: var(--_warn-rgb);
      }
      :host([tone="info"]) {
        --_c: var(--_info);
        --_rgb: var(--_info-rgb);
      }
      .glyph {
        width: 15px;
        height: 15px;
        flex: none;
      }
      .msg {
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      ::slotted(b) {
        font-weight: 600;
      }
      .sum {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        margin: 0;
        padding: 0;
        border: 0;
        border-radius: var(--_r-xs);
        background: none;
        color: var(--_text-subtle);
        font: var(--_fs-sm)/1.45 var(--_sans);
        cursor: pointer;
      }
      .sum svg {
        width: 13px;
        height: 13px;
        transition: transform var(--_move-ind) var(--_ease);
      }
      :host([expanded]) .sum svg {
        transform: rotate(90deg);
      }
      pre {
        order: 1;
        flex-basis: 100%;
        margin: 0;
        padding: 8px 10px;
        border-radius: var(--_r-sm);
        background: var(--_bg-input);
        border: 1px solid var(--_border-subtle);
        color: var(--_text-subtle);
        font: var(--_fs-xs)/1.5 var(--_mono);
        white-space: pre-wrap;
        overflow-wrap: anywhere;
      }
      pre[hidden] {
        display: none;
      }
      .end {
        margin-left: auto;
        display: flex;
        gap: 6px;
      }
      ::slotted(nsb-button) {
        --text-subtle: var(--_c);
      }
    `
  ];

  protected updated(changed: PropertyValues<this>): void {
    super.updated(changed);
    if (changed.has("tone")) this.setAttribute("role", this.tone === "error" ? "alert" : "status");
  }

  render() {
    return html`${icons.alert("glyph")}
      <span class="msg" part="message"><slot></slot></span>
      ${this.details
        ? html`<button
              class="sum fr"
              type="button"
              aria-expanded=${String(this.expanded)}
              aria-controls="${this.ids}-d"
              @click=${() => (this.expanded = !this.expanded)}
            >
              ${icons.chevRight()}Details
            </button>
            <pre id="${this.ids}-d" part="details" ?hidden=${!this.expanded}>${this.details}</pre>`
        : nothing}
      <span class="end"><slot name="actions"></slot></span>`;
  }
}

customElements.define("nsb-banner", NsbBanner);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-banner": NsbBanner;
  }
}
