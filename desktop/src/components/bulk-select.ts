import { css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import type { CheckedDetail } from "@nanosandbox/ui/switch";
import { selectAllState, toggleId } from "../bulk";

/**
 * Bulk selection on the Sandboxes, Images, Volumes, Secrets, Environment and Skills tables (sketch
 * `#sb-bulk`): a kit checkbox in a narrow first column (`th.pk` / `td.pk`),
 * per row and in the header (select all / mixed for some), the selection bar "N selected · Delete
 * · Clear" in the page head while anything is selected, Space on a focused
 * row toggles it and ⌘A / Ctrl+A in the table selects every shown row. The
 * page keeps the selected ids; `set` replaces them.
 */
export type SetSelection = (next: string[]) => void;

/** Rows are focusable (Space toggles); the checkbox has its own narrow first column. */
export const bulkStyles = css`
  th.pk,
  td.pk {
    padding-right: 0;
    overflow: visible;
  }
  nsb-checkbox.pick {
    margin-top: -2px;
  }
  tbody tr.pickable:focus {
    outline: none;
  }
  tbody tr.pickable:focus-visible td {
    background: rgba(var(--accent-rgb), 0.04);
  }
  tbody tr.pickable:focus-visible td:first-child {
    box-shadow: inset 2px 0 0 var(--accent);
  }
  tr.picked td {
    background: rgba(var(--accent-rgb), 0.06);
  }
  .selbar {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding-right: 8px;
    margin-right: 2px;
    border-right: 1px solid var(--border);
    font-size: var(--fs-sm);
    color: var(--text-subtle);
  }
  .confirm-status {
    font-size: var(--fs-sm);
    color: var(--text-muted);
  }
  .selbar .n {
    margin-right: 4px;
    white-space: nowrap;
  }
`;

/** The header checkbox: checked when every shown row is, mixed when some are. */
export function renderHeadBox(ids: readonly string[], selected: readonly string[], set: SetSelection, noun: string) {
  const state = selectAllState(ids, selected);
  return html`<nsb-checkbox
    class="pick"
    label="Select all ${noun}"
    ?disabled=${ids.length === 0}
    .checked=${live(state === "all")}
    .indeterminate=${live(state === "some")}
    @change=${(e: CustomEvent<CheckedDetail>) => set(e.detail.checked ? [...ids] : [])}
  ></nsb-checkbox>`;
}

/** A row's checkbox (its click does not reach the row: the Sandboxes row opens the drawer); `off`: why it can't be ticked now. */
export function renderRowBox(id: string, label: string, selected: readonly string[], set: SetSelection, off: string | null = null) {
  return html`<nsb-checkbox
    class="pick"
    title=${off ?? nothing}
    ?disabled=${off !== null}
    label="Select ${label}"
    .checked=${live(selected.includes(id))}
    @click=${(e: Event) => e.stopPropagation()}
    @change=${(e: CustomEvent<CheckedDetail>) => {
      e.stopPropagation();
      set(e.detail.checked ? [...selected.filter((s) => s !== id), id] : selected.filter((s) => s !== id));
    }}
  ></nsb-checkbox>`;
}

/** Space on the focused row itself (not on a control in it) toggles that row. */
export function rowKeydown(e: KeyboardEvent, id: string, selected: readonly string[], set: SetSelection): void {
  if (e.key !== " " || e.target !== e.currentTarget) return;
  e.preventDefault();
  set(toggleId(selected, id));
}

/** ⌘A / Ctrl+A anywhere in the table selects every shown row. */
export function tableKeydown(e: KeyboardEvent, ids: readonly string[], set: SetSelection): void {
  if (e.key.toLowerCase() !== "a" || !(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
  e.preventDefault();
  set([...ids]);
}

/** "N selected · Delete · Clear" (nothing when no row is selected). */
export function renderSelectBar(n: number, onDelete: () => void, onClear: () => void) {
  if (n === 0) return nothing;
  return html`<span class="selbar" role="group" aria-label="Selection">
    <span class="n" aria-live="polite">${n} selected</span>
    <nsb-button size="sm" variant="danger" @click=${onDelete}>Delete</nsb-button>
    <nsb-button size="sm" variant="ghost" @click=${onClear}>Clear</nsb-button>
  </span>`;
}
