import { css, html, nothing, type ReactiveController, type ReactiveControllerHost } from "lit";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/select";
import { barIcon } from "./icons";

/** How many rows of a table can be shown at once. */
export const PAGE_SIZES = [5, 10, 20, 50] as const;
const DEFAULT_SIZE = 10;

/** The part of a list a page shows: from `start` up to, not including, `end`. A page after the last one is the last one. */
export function pageOf(total: number, size: number, wanted: number): { page: number; start: number; end: number; last: boolean } {
  const pages = Math.max(1, Math.ceil(total / size));
  const page = Math.min(Math.max(0, wanted), pages - 1);
  return { page, start: page * size, end: Math.min(total, (page + 1) * size), last: page === pages - 1 };
}

/** Which rows are on screen, in words. */
export function rangeText(start: number, end: number, total: number): string {
  if (total === 0) return "No rows";
  return `${end - start > 1 ? `${start + 1} to ` : ""}${end} of ${total}`;
}

function savedSize(name: string): number {
  const n = Number(localStorage.getItem(`rows.${name}`));
  return (PAGE_SIZES as readonly number[]).includes(n) ? n : DEFAULT_SIZE;
}

/**
 * The pages of a table: `rows()` cuts the list to the page on screen, and
 * `render()` draws the line under the table (how many rows at once, which
 * ones, Previous / Next). The number of rows is kept per table (`name`).
 */
export class Pager implements ReactiveController {
  private size: number;
  private wanted = 0;
  private total = 0;

  constructor(
    private readonly host: ReactiveControllerHost,
    private readonly name: string
  ) {
    this.size = savedSize(name);
    host.addController(this);
  }

  hostConnected(): void {
    this.size = savedSize(this.name);
  }

  /** Back to the first page (the filter changed). */
  reset(): void {
    this.wanted = 0;
  }

  /** The rows on screen. */
  rows<T>(all: readonly T[]): T[] {
    this.total = all.length;
    const { start, end } = pageOf(all.length, this.size, this.wanted);
    return all.slice(start, end);
  }

  /** Turn to the page of row `index`. */
  show(index: number): void {
    if (index < 0) return;
    this.turn(Math.floor(index / this.size));
  }

  private turn(page: number): void {
    if (page === this.wanted) return;
    this.wanted = page;
    this.host.requestUpdate();
  }

  private resize(size: number): void {
    // The first row on screen stays there.
    const { start } = pageOf(this.total, this.size, this.wanted);
    this.size = size;
    this.wanted = Math.floor(start / size);
    localStorage.setItem(`rows.${this.name}`, String(size));
    this.host.requestUpdate();
  }

  render() {
    if (this.total === 0) return nothing;
    const { page, start, end, last } = pageOf(this.total, this.size, this.wanted);
    return html`<div class="pager">
      <span class="rows"
        ><span aria-hidden="true">Rows</span
        ><nsb-select
          size="sm"
          label="Rows at once"
          .value=${String(this.size)}
          .options=${PAGE_SIZES.map((n) => ({ value: String(n), label: String(n) }))}
          @change=${(e: CustomEvent<{ value: string }>) => {
            e.stopPropagation();
            this.resize(Number(e.detail.value));
          }}
        ></nsb-select
      ></span>
      <span class="turn">
        <span class="range" aria-live="polite">${rangeText(start, end, this.total)}</span>
        <nsb-icon-button label="Previous page" ?disabled=${page === 0} @click=${() => this.turn(page - 1)}>${barIcon("chevLeft")}</nsb-icon-button>
        <nsb-icon-button label="Next page" ?disabled=${last} @click=${() => this.turn(page + 1)}>${barIcon("chevRight")}</nsb-icon-button>
      </span>
    </div>`;
  }
}

export const pagerStyles = css`
  .pager {
    flex: none;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 6px;
    padding: 9px 12px 9px 22px;
    border-top: 1px solid var(--border);
    color: var(--text-muted);
    font-size: var(--fs-sm);
  }
  .pager .rows,
  .pager .turn {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .pager nsb-select {
    --nsb-control-width: 72px;
    width: 72px;
  }
  .pager .turn {
    gap: 4px;
    margin-left: auto;
  }
  .pager .range {
    margin-right: 6px;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
`;
