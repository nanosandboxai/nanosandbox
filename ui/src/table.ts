import { LitElement, css, html, nothing, type TemplateResult } from "lit";
import { live } from "lit/directives/live.js";
import "./checkbox";
import type { CheckedDetail } from "./switch";
import { icons } from "./internal/icons";
import { tokens } from "./internal/styles";

export type TableCell = string | number | TemplateResult;

export interface TableColumn {
  key: string;
  label: string;
  /** "end" right-aligns the column in mono (numbers). */
  align?: "start" | "end";
  /** The header is a sort button: it fires `sort` with `{ key, direction }`. */
  sortable?: boolean;
}

export interface TableRow {
  id: string;
  cells: Record<string, TableCell>;
  /** Name used by its checkbox ("Select <label>"); default: the id. */
  label?: string;
  /** Draws the row hovered (gallery state cells only). */
  state?: "hover";
}

export interface SelectionDetail {
  selected: string[];
}

export type SortDirection = "ascending" | "descending";

export interface SortDetail {
  key: string;
  direction: SortDirection;
}

/**
 * `<nsb-table .columns=${…} .rows=${…} selectable>`: a light data table
 * (role=grid). Sticky header that gains a shadow once scrolled (cap the
 * height with `--table-max-height`), row hover, selected rows in an accent
 * tint with a 2 px bar, row actions (`.rowActions = (row) => html…`) shown
 * on hover / focus / selection. `selectable` adds a checkbox column with a
 * select-all checkbox (mixed when some). Click selects one row; ⌘/Ctrl-click
 * or a row checkbox toggles one; ↑ ↓ move and select, Space toggles, Home /
 * End jump. `selected` holds the row ids; changes fire `selection-change`
 * with `{ selected }`. Sortable headers are buttons: activating one fires
 * `sort` with `{ key, direction }` and sets aria-sort (`sort-key` /
 * `sort-direction` set it from outside); the app reorders `rows`. Row
 * actions are not tab stops (the grid is one): give their buttons
 * `tabindex="-1"` and a label naming the row ("Open terminal for
 * api-refactor"); → / ← on a focused row walk into them and back.
 */
export class NsbTable extends LitElement {
  static properties = {
    columns: { attribute: false },
    rows: { attribute: false },
    selected: { attribute: false },
    rowActions: { attribute: false },
    selectable: { type: Boolean, reflect: true },
    label: {},
    sortKey: { attribute: "sort-key" },
    sortDirection: { attribute: "sort-direction" },
    focusRow: { state: true },
    scrolled: { state: true }
  };

  columns: TableColumn[] = [];
  rows: TableRow[] = [];
  /** Ids of the selected rows. */
  selected: string[] = [];
  rowActions: ((row: TableRow) => TemplateResult) | undefined = undefined;
  selectable = false;
  /** Accessible name of the table. */
  label = "";
  /** The sorted column (shown as aria-sort; the rows are sorted by the app). */
  sortKey = "";
  sortDirection: SortDirection = "ascending";
  /** The row in the tab order. */
  focusRow = 0;
  scrolled = false;

  static styles = [
    tokens,
    css`
      :host {
        display: block;
      }
      :host([hidden]) {
        display: none;
      }
      .wrap {
        max-height: var(--table-max-height, none);
        overflow: auto;
        border: 1px solid var(--_border);
        border-radius: var(--_r-lg);
        background: var(--_bg-surface);
      }
      table {
        width: 100%;
        border-collapse: separate;
        border-spacing: 0;
        font: var(--_fs-md)/1.45 var(--_sans);
        color: var(--_text);
      }
      th {
        position: sticky;
        top: 0;
        z-index: 1;
        padding: 12px 12px;
        background: var(--_bg-surface);
        border-bottom: 1px solid var(--_border);
        color: var(--_text-muted);
        font-size: var(--_fs-sm);
        font-weight: 500;
        text-align: left;
        white-space: nowrap;
        transition: box-shadow var(--_fast) var(--_ease);
      }
      .scrolled th {
        box-shadow: 0 6px 12px -8px rgba(0, 0, 0, 0.5);
      }
      .sort {
        all: unset;
        cursor: pointer;
        border-radius: var(--_r-xs);
      }
      .sort:hover {
        color: var(--_text-subtle);
      }
      .sort:focus-visible {
        outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
        outline-offset: 2px;
      }
      th svg {
        width: 12px;
        height: 12px;
        margin-left: 2px;
        vertical-align: -2px;
      }
      td {
        padding: 10px 12px;
        border-bottom: 1px solid var(--_border-subtle);
        white-space: nowrap;
        transition: background-color var(--_fast) var(--_ease);
      }
      tr:last-child td {
        border-bottom: 0;
      }
      tbody tr {
        outline: none;
      }
      tbody tr:hover td,
      tr[data-state="hover"] td {
        background: rgba(var(--_text-rgb), 0.04);
      }
      tr[aria-selected="true"] td {
        background: var(--_wash);
      }
      tr[aria-selected="true"] td:first-child {
        box-shadow: inset 3px 0 0 var(--_accent);
      }
      tbody tr:focus-visible {
        outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
        outline-offset: -2px;
      }
      .num {
        text-align: right;
        font: var(--_fs-xs) var(--_mono);
        color: var(--_text-subtle);
      }
      .cb {
        width: 28px;
        padding-right: 0;
      }
      .rowact {
        display: flex;
        gap: 2px;
        justify-content: flex-end;
        opacity: 0;
        transition: opacity var(--_fast) var(--_ease);
      }
      tr:hover .rowact,
      tr[data-state="hover"] .rowact,
      tr[aria-selected="true"] .rowact,
      tr:focus-within .rowact {
        opacity: 1;
      }
      .sr {
        position: absolute;
        width: 1px;
        height: 1px;
        overflow: hidden;
        clip-path: inset(50%);
      }
    `
  ];

  /** Replace the selection and report it. */
  setSelection(ids: string[]): void {
    const next = this.rows.map((r) => r.id).filter((id) => ids.includes(id));
    if (next.length === this.selected.length && next.every((id, i) => id === this.selected[i])) return;
    this.selected = next;
    this.dispatchEvent(new CustomEvent<SelectionDetail>("selection-change", { detail: { selected: next }, bubbles: true, composed: true }));
  }

  private toggle(id: string): void {
    this.setSelection(this.selected.includes(id) ? this.selected.filter((s) => s !== id) : [...this.selected, id]);
  }

  private async focusAt(i: number): Promise<void> {
    this.focusRow = i;
    await this.updateComplete;
    this.renderRoot.querySelectorAll<HTMLElement>("tbody tr")[i]?.focus();
  }

  private onRowClick(e: MouseEvent, r: TableRow, i: number): void {
    const path = e.composedPath();
    if (path.some((n) => n instanceof HTMLElement && n.classList.contains("rowact"))) return;
    this.focusRow = i;
    const box = path.some((n) => n instanceof Element && n.localName === "nsb-checkbox");
    if (box || e.metaKey || e.ctrlKey) this.toggle(r.id);
    else this.setSelection([r.id]);
  }

  /** A sort header: the same column flips direction, another starts ascending. */
  private onSort(key: string): void {
    this.sortDirection = this.sortKey === key && this.sortDirection === "ascending" ? "descending" : "ascending";
    this.sortKey = key;
    this.dispatchEvent(
      new CustomEvent<SortDetail>("sort", { detail: { key, direction: this.sortDirection }, bubbles: true, composed: true })
    );
  }

  /** → / ← walk from the focused row into its row actions and back. */
  private onActionKey(e: KeyboardEvent): boolean {
    const row = e.currentTarget;
    if ((e.key !== "ArrowRight" && e.key !== "ArrowLeft") || !(row instanceof HTMLElement)) return false;
    const acts = [...row.querySelectorAll<HTMLElement>(".rowact > *")];
    if (!acts.length) return false;
    e.preventDefault();
    const path = e.composedPath();
    const at = acts.findIndex((a) => path.includes(a));
    const next = at + (e.key === "ArrowRight" ? 1 : -1);
    if (next < 0) row.focus();
    else acts[Math.min(next, acts.length - 1)].focus();
    return true;
  }

  private onRowKey(e: KeyboardEvent, r: TableRow, i: number): void {
    if (this.onActionKey(e) || e.target !== e.currentTarget) return;
    const last = this.rows.length - 1;
    const to = e.key === "ArrowDown" ? i + 1 : e.key === "ArrowUp" ? i - 1 : e.key === "Home" ? 0 : e.key === "End" ? last : undefined;
    if (to !== undefined) {
      e.preventDefault();
      const next = this.rows[Math.max(0, Math.min(last, to))];
      if (!next) return;
      void this.focusAt(this.rows.indexOf(next));
      this.setSelection([next.id]);
    } else if (e.key === " ") {
      e.preventDefault();
      this.toggle(r.id);
    }
  }

  /** The select-all checkbox (click or Space): checked = every row. */
  private onAll(e: CustomEvent<CheckedDetail>): void {
    e.stopPropagation();
    this.setSelection(e.detail.checked ? this.rows.map((r) => r.id) : []);
  }

  render() {
    const n = this.selected.length;
    const all = n > 0 && n === this.rows.length;
    const tabRow = Math.min(this.focusRow, this.rows.length - 1);
    // The row checkboxes' own `change` events stay inside the table.
    const stop = (e: Event) => e.stopPropagation();
    return html`<div class="wrap ${this.scrolled ? "scrolled" : ""}" part="scroller" @scroll=${(e: Event) => {
      if (e.currentTarget instanceof HTMLElement) this.scrolled = e.currentTarget.scrollTop > 0;
    }}>
      <table role="grid" aria-label=${this.label || nothing} aria-multiselectable=${this.selectable ? "true" : nothing}>
        <thead>
          <tr>
            ${this.selectable
              ? html`<th class="cb">
                  <nsb-checkbox label="Select all" .checked=${live(all)} .indeterminate=${live(n > 0 && !all)} @change=${this.onAll}></nsb-checkbox>
                </th>`
              : nothing}
            ${this.columns.map((c) =>
              c.sortable
                ? html`<th class=${c.align === "end" ? "num" : ""} aria-sort=${this.sortKey === c.key ? this.sortDirection : "none"}>
                    <button class="sort" type="button" @click=${() => this.onSort(c.key)}>${c.label}${icons.sort()}</button>
                  </th>`
                : html`<th class=${c.align === "end" ? "num" : ""}>${c.label}</th>`
            )}
            ${this.rowActions ? html`<th><span class="sr">Actions</span></th>` : nothing}
          </tr>
        </thead>
        <tbody>
          ${this.rows.map((r, i) => {
            const on = this.selected.includes(r.id);
            return html`<tr
              tabindex=${i === tabRow ? "0" : "-1"}
              aria-selected=${String(on)}
              data-state=${r.state ?? nothing}
              @click=${(e: MouseEvent) => this.onRowClick(e, r, i)}
              @keydown=${(e: KeyboardEvent) => this.onRowKey(e, r, i)}
            >
              ${this.selectable
                ? html`<td class="cb"><nsb-checkbox tabindex="-1" label="Select ${r.label ?? r.id}" .checked=${live(on)} @change=${stop}></nsb-checkbox></td>`
                : nothing}
              ${this.columns.map((c) => html`<td class=${c.align === "end" ? "num" : ""}>${r.cells[c.key] ?? ""}</td>`)}
              ${this.rowActions ? html`<td><div class="rowact">${this.rowActions(r)}</div></td>` : nothing}
            </tr>`;
          })}
        </tbody>
      </table>
    </div>`;
  }
}

customElements.define("nsb-table", NsbTable);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-table": NsbTable;
  }
}
