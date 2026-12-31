import { LitElement, css, html, type PropertyValues } from "lit";
import { uid } from "./internal/ids";
import { tokens } from "./internal/styles";

/** A slotted kit control: named by `label`, described by `description`. */
interface Labelled {
  label: string;
}
interface Described {
  description: string;
}
const isLabelled = (el: Element): el is Element & Labelled => "label" in el && typeof (el as Partial<Labelled>).label === "string";
const isDescribed = (el: Element): el is Element & Described =>
  "description" in el && typeof (el as Partial<Described>).description === "string";
/** A checkbox with slotted text is already named by that text. */
const namedByContent = (el: Element) => el.localName === "nsb-checkbox" && Boolean(el.textContent?.trim());

/**
 * `<nsb-row label="…" help="…"><nsb-switch></nsb-switch></nsb-row>`: the
 * form/settings row and the project rule "label left, control right". Label
 * and help sit on the LEFT (help under the label, never under the control);
 * the slotted control(s) sit at the row's RIGHT END in a column of at most
 * 65 %, wrapping right-aligned. Input-type controls (text, number, select,
 * combobox, slider, segmented, shortcut) are all `--nsb-control-width` wide, so every row of a
 * card shares one left and one right edge for them. Below 480 px the
 * control goes full width under the label. Rows are ≥ 44 px with a hairline
 * between them. Slots: default (controls), `label`, `help` (rich text).
 * A slotted kit control without a `label` of its own gets the row's label
 * as its accessible name (and follows it when the row's label changes), and
 * the row's help as its `description` (aria-describedby) unless it has its
 * own; clicking the label
 * focuses the first control.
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
        container: nsb-row / inline-size;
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
        min-height: 60px;
        padding: 10px 0;
        border-top: 1px solid var(--_border-subtle);
      }
      :host(:first-of-type) .row {
        border-top: 0;
      }
      .lab {
        flex: 1 1 180px;
        min-width: 140px;
        display: flex;
        flex-direction: column;
        gap: 2px;
      }
      .label {
        font: 500 var(--_fs-md)/1.45 var(--_sans);
        color: var(--_text);
        cursor: default;
      }
      .help {
        font: 400 var(--_fs-sm)/1.4 var(--_sans);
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
      @container nsb-row (max-width: 479px) {
        .ctl {
          flex-basis: 100%;
          max-width: 100%;
        }
        ::slotted(nsb-text-field),
        ::slotted(nsb-select),
        ::slotted(nsb-combobox),
        ::slotted(nsb-slider),
        ::slotted(nsb-segmented),
        ::slotted(nsb-shortcut-field) {
          flex: 1;
          width: auto;
        }
      }
    `
  ];

  private controls(): Element[] {
    return this.renderRoot.querySelector<HTMLSlotElement>(".ctl slot")?.assignedElements() ?? [];
  }

  /** Controls whose label came from this row (so it may be updated). */
  private readonly named = new WeakSet<Element>();
  /** Controls whose description came from this row (so it may be cleared). */
  private readonly described = new WeakSet<Element>();

  /** Name and describe the slotted kit controls. */
  private onSlot(): void {
    const help = this.help || (this.richHelp ? this.helpText() : "");
    for (const el of this.controls()) {
      if (isLabelled(el) && !namedByContent(el) && (this.named.has(el) || !el.label)) {
        el.label = this.label;
        this.named.add(el);
      }
      if (!isDescribed(el)) continue;
      if (help && (this.described.has(el) || !el.description)) {
        el.description = help;
        this.described.add(el);
      } else if (!help && this.described.has(el)) {
        el.description = "";
        this.described.delete(el);
      }
    }
  }

  private onHelpSlot(e: Event): void {
    this.richHelp = (e.target as HTMLSlotElement).assignedNodes().length > 0;
    this.onSlot();
  }

  private helpText(): string {
    const slot = this.renderRoot.querySelector<HTMLSlotElement>('slot[name="help"]');
    return (slot?.assignedNodes({ flatten: true }) ?? []).map((n) => n.textContent ?? "").join("").replace(/\s+/g, " ").trim();
  }

  protected updated(changed: PropertyValues<this>): void {
    if (changed.has("label") || changed.has("help") || changed.has("richHelp")) this.onSlot();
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
          ><slot name="help" @slotchange=${this.onHelpSlot}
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
