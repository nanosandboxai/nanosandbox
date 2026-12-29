import { LitElement, css, html, nothing } from "lit";
import { interaction, tokens } from "./internal/styles";

export type ChipTone = "ok" | "warn" | "error" | "info" | "neutral";
export type ChipSource = "stored" | "environment" | "login-shell" | "missing";

/** Settings credential sources: tone, label and the filled / hollow mark. */
const SOURCES: Record<ChipSource, [ChipTone, string, string]> = {
  stored: ["ok", "Stored", "●"],
  environment: ["info", "Environment", "●"],
  "login-shell": ["info", "Login shell", "●"],
  missing: ["error", "Missing", "○"]
};

/**
 * `<nsb-chip tone="ok">running</nsb-chip>`: a mono 10.5 px label. Tones ok /
 * warn / error / info / neutral (default); `variant="soft"` adds a tint.
 * `source="stored|environment|login-shell|missing"` is the Settings
 * credential-source chip (tone, mark and label preset; slotted text
 * overrides the label). Colour never carries the meaning alone: the text does.
 * `interactive` makes it a button (a count that opens a sheet): one tab
 * stop, Enter / Space click it, the kit's focus ring and state layer;
 * `haspopup="dialog"` is passed on as `aria-haspopup`. Listen for `click`
 * on the chip.
 */
export class NsbChip extends LitElement {
  static properties = {
    tone: { reflect: true },
    variant: { reflect: true },
    source: { reflect: true },
    interactive: { type: Boolean, reflect: true },
    haspopup: {}
  };

  tone: ChipTone = "neutral";
  variant: "outline" | "soft" = "outline";
  source: ChipSource | "" = "";
  interactive = false;
  haspopup = "";

  static styles = [
    tokens,
    interaction,
    css`
      :host {
        --_c: var(--_text-subtle);
        --_rgb: var(--_text-rgb);
        display: inline-flex;
        align-items: center;
        gap: 5px;
        padding: 1px 8px;
        border: 1px solid var(--_border);
        border-radius: var(--_r-md);
        color: var(--_c);
        font: var(--_fs-xs)/18px var(--_mono);
        white-space: nowrap;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      :host([tone="ok"]) {
        --_c: var(--_ok);
        --_rgb: var(--_ok-rgb);
      }
      :host([tone="warn"]) {
        --_c: var(--_warn);
        --_rgb: var(--_warn-rgb);
      }
      :host([tone="error"]) {
        --_c: var(--_err);
        --_rgb: var(--_err-rgb);
      }
      :host([tone="info"]) {
        --_c: var(--_info);
        --_rgb: var(--_info-rgb);
      }
      :host([tone]:not([tone="neutral"])) {
        border-color: rgba(var(--_rgb), 0.3);
      }
      :host([tone="info"]) {
        border-color: rgba(var(--_rgb), 0.35);
      }
      :host([variant="soft"]) {
        background: rgba(var(--_rgb), 0.08);
      }
      :host([interactive]) {
        padding: 0;
      }
      button {
        display: inline-flex;
        align-items: center;
        gap: 5px;
        margin: 0;
        padding: 1px 8px;
        border: 0;
        border-radius: inherit;
        background: none;
        color: inherit;
        font: inherit;
        cursor: pointer;
      }
      :host([variant="soft"]:not([tone])),
      :host([variant="soft"][tone="neutral"]) {
        background: rgba(var(--_text-rgb), 0.04);
      }
    `
  ];

  protected willUpdate(): void {
    if (this.source) this.tone = SOURCES[this.source][0];
  }

  render() {
    const src = this.source ? SOURCES[this.source] : undefined;
    const body = html`${src ? html`<span aria-hidden="true">${src[2]}</span>` : nothing}<slot>${src?.[1] ?? nothing}</slot>`;
    return this.interactive
      ? html`<button type="button" class="sl fr" part="button" aria-haspopup=${this.haspopup || nothing}>${body}</button>`
      : body;
  }
}

customElements.define("nsb-chip", NsbChip);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-chip": NsbChip;
  }
}
