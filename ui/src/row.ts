import { LitElement, css, html, type PropertyValues } from "lit";
import { uid } from "./internal/ids";
import { tokens } from "./internal/styles";

/** A slotted control that takes its accessible name from the row. */
interface Labelled {
  label: string;
}
const isLabelled = (el: Element): el is Element & Labelled => "label" in el && typeof (el as Partial<Labelled>).label === "string";

/**
 * `<nsb-row label="…" help="…"><nsb-switch></nsb-switch></nsb-row>`: the
 * form/settings row and the project rule "label left, control right". Label
 * and help sit on the LEFT (help under the label, never under the control);
 * the slotted control(s) sit at the row's RIGHT END in a column of at most
 * 65 %, wrapping right-aligned. On narrow widths the control drops below
 * the label, still at the right end. Rows are ≥ 44 px with a hairline
 * between them. Slots: default (controls), `label`, `help` (rich text).
 * A slotted kit control without a `label` gets the row's label as its
 * accessible name; clicking the label focuses the first control.
 */
export class NsbRow extends LitElement {
  static properties = {
    label: {},
    help: {},
    richHelp: { state: true }
  };

  label = "";
  help = "";
  /** Something is slotted into `help`. */
  richHelp = false;

  private readonly labelId = uid("row");

  static styles = [
    tokens,
    css`
      :host {
        display: block;
      }
      :host([hidden]) {
        display: none;
      }
      .row {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        justify-content: space-between;
        gap: 8px 16px;
        min-height: 44px;
        padding: 8px 0;
        border-top: 1px solid var(--_border-subtle);
      }
      :host(:first-of-type) .row {
        border-top: 0;
      }
      .lab {
        flex: 1 1 140px;
        min-width: 140px;
        display: flex;
        flex-direction: column;
        gap: 2px;
      }
      .label {
        font: 400 12.5px/1.45 var(--_sans);
        color: var(--_text-subtle);
        cursor: default;
      }
      .help {
        font: 400 11.5px/1.4 var(--_sans);
        color: var(--_text-muted);
      }
      .ctl {
        flex: 0 1 auto;
        max-width: 65%;
        min-width: 0;
        margin-left: auto;
        display: flex;
        flex-wrap: wrap;
        justify-content: flex-end;
        align-items: center;
        gap: 8px;
      }
      ::slotted([slot="help"]) {
        font: inherit;
      }
    `
  ];

  private controls(): Element[] {
    return this.renderRoot.querySelector<HTMLSlotElement>(".ctl slot")?.assignedElements() ?? [];
  }

  /** Name each slotted kit control that has no label of its own. */
  private onSlot(): void {
    for (const el of this.controls()) if (isLabelled(el) && !el.label && this.label) el.label = this.label;
  }

  protected updated(changed: PropertyValues<this>): void {
    if (changed.has("label")) this.onSlot();
  }

  private focusControl(): void {
    const first = this.controls()[0];
    if (first instanceof HTMLElement) first.focus();
  }

  render() {
    return html`<div class="row" part="row">
      <div class="lab" part="label">
        <span class="label" id=${this.labelId} @click=${this.focusControl}><slot name="label">${this.label}</slot></span>
        <span class="help" part="help" ?hidden=${!this.help && !this.richHelp}
          ><slot name="help" @slotchange=${(e: Event) => (this.richHelp = (e.target as HTMLSlotElement).assignedNodes().length > 0)}
            >${this.help}</slot
          ></span
        >
      </div>
      <div class="ctl" part="control"><slot @slotchange=${this.onSlot}></slot></div>
    </div>`;
  }
}

customElements.define("nsb-row", NsbRow);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-row": NsbRow;
  }
}
