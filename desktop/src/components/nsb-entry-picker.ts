import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { SECRET_MASK } from "../env-vars";
import { effectiveIds, pickRow, tick } from "../entry-picks";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { PickRow } from "../ipc/bindings/PickRow";
import type { StoreKind } from "../ipc/bindings/StoreKind";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "./nsb-store-dialog";
import type { NsbStoreDialog, StoreSavedDetail } from "./nsb-store-dialog";
import { barIcon, barIconStyles } from "./icons";

/** A group of the picker: one store. */
const GROUPS: { kind: StoreKind; title: string; add: string; empty: string }[] = [
  { kind: "secret", title: "Secrets", add: "New secret", empty: "No secrets yet." },
  { kind: "env", title: "Environment", add: "New variable", empty: "No variables yet." }
];

/**
 * The sandbox picker (sketch 3c, 3d): every Secrets and Environment entry
 * as a row (checkbox, Name, Variable, the value — Environment shown,
 * Secrets masked or *Value missing* — and a `default` tag), in two groups,
 * each table under a heading row (Name · Variable · Value). The checkbox
 * column, the group title and the table share one left edge; the *New …*
 * button ends on the table's right edge.
 * The ticks are what a sandbox with {@link picks} uses (defaults ticked
 * unless excluded); ticking an entry unticks every other entry for its
 * variable and says "Replaces <name> for this sandbox" under it (the Rust
 * `entry_store::tick`, mirrored in `entry-picks.ts`; Rust stays
 * authoritative). *New secret* / *New variable* open the store dialog
 * (`nsb-store-dialog`, which saves the entry itself) and tick the new
 * entry. The *Env file* row under the groups (label and help left,
 * *Load .env file* / *Remove* at its right end, the row rule; hand-rolled
 * because the picker is narrower than `nsb-row`'s 480 px wrap point)
 * manages the sandbox's env file. Slotted content (the New sandbox sheet's
 * "From this computer's environment" group) goes between the groups and the
 * Env file row.
 *
 * Properties: `rows: PickRow[]` (Secrets, then Environment; their `ticked`
 * is ignored), `picks: EntryPicks`, `envFile`, `envFileError`, `store`
 * (the secret store's name), `disabled`.
 *
 * Events: `change` (detail: the new {@link EntryPicks}; the host sets
 * `picks`), `nsb-store-saved` from the dialog (bubbling, composed: the host
 * may read the stores again), `nsb-env-load-file`, `nsb-env-file-clear`.
 */
export class NsbEntryPicker extends LitElement {
  static properties = {
    rows: { attribute: false },
    picks: { attribute: false },
    envFile: { attribute: false },
    envFileError: { attribute: false },
    store: {},
    disabled: { type: Boolean },
    dialogKind: { state: true },
    hint: { state: true }
  };

  rows: PickRow[] = [];
  picks: EntryPicks = { picked: [], excluded: [] };
  envFile: string | null = null;
  envFileError: string | null = null;
  store = "encrypted secret store";
  disabled = false;
  /** The store the dialog adds to. */
  dialogKind: StoreKind = "secret";
  /** The last tick that replaced other entries: shown under its row until the next change. */
  hint: { id: string; text: string } | null = null;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: block;
        min-width: 0;
        font-size: 12.5px;
      }
      .picker {
        display: flex;
        flex-direction: column;
        min-width: 0;
      }
      .group + .group {
        margin-top: 8px;
      }
      .gh {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .gh h4 {
        margin: 0;
        font-size: 12px;
        font-weight: 600;
        color: var(--text-subtle);
      }
      .gh .n {
        font-weight: 400;
        color: var(--text-muted);
        margin-left: 6px;
      }
      /*
       * The kit's small button pads its label 8 px each side (ui/src/button.ts,
       * :host([size="sm"]) button { padding: 0 8px }) and exposes no variable
       * for it: hang that padding past the edge so the label ends on the
       * table's right edge, where the values end.
       */
      .gh nsb-button {
        --sm-button-pad: 8px;
        margin-left: auto;
        margin-right: calc(-1 * var(--sm-button-pad));
      }
      table {
        width: 100%;
        border-collapse: collapse;
        table-layout: fixed;
      }
      col.pk {
        width: 24px;
      }
      col.name {
        width: 40%;
      }
      col.variable {
        width: 30%;
      }
      /* The heading row: muted 11 px, like the app's other tables. */
      thead th {
        padding: 4px 8px;
        border-bottom: 1px solid var(--border-subtle);
        text-align: left;
        font-size: 11px;
        font-weight: 500;
        color: var(--text-muted);
        white-space: nowrap;
      }
      /* A row's Name is its row header (th scope="row"), drawn as a cell. */
      td,
      tbody th {
        padding: 6px 8px;
        text-align: left;
        font-weight: inherit;
        border-bottom: 1px solid var(--border-subtle);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        vertical-align: middle;
      }
      /* The checkbox column starts on the group title's left edge; the value ends on the table's right edge. */
      th:first-child,
      td:first-child {
        padding-left: 0;
      }
      th:last-child,
      td:last-child {
        padding-right: 0;
      }
      .nm {
        color: var(--text);
      }
      /* An entry this sandbox picks (not a default): tinted, as the sketch. */
      tr.picked td,
      tr.picked th {
        background: rgba(var(--accent-rgb), 0.06);
      }
      tr.has-hint td,
      tr.has-hint th {
        border-bottom: 0;
      }
      td.hint {
        padding: 0 8px 6px 32px;
        color: var(--accent-2);
        font-size: 11.5px;
        white-space: normal;
      }
      .mono {
        font: 11.5px var(--mono);
        color: var(--text);
      }
      nsb-chip {
        margin-left: 4px;
        vertical-align: middle;
      }
      .lock {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        color: var(--text-muted);
      }
      .missing {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        color: var(--err);
      }
      .lock svg,
      .missing svg {
        width: 12px;
        height: 12px;
      }
      .empty {
        padding: 6px 0 8px;
        color: var(--text-muted);
        font-size: 12px;
      }
      /* The Env file row, its own line under the groups. */
      .file {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 16px;
        margin-top: 6px;
        padding: 8px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .file .lab {
        flex: 1 1 auto;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
      }
      .file .label {
        color: var(--text-subtle);
        font-size: 12.5px;
      }
      .file .help {
        color: var(--text-muted);
        font-size: 11.5px;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .file .help.path {
        font: 11.5px var(--mono);
      }
      .file nsb-button {
        flex: none;
      }
      .file-error {
        margin-top: 6px;
        padding: 6px 10px;
        border-radius: 6px;
        font-size: 12px;
        background: rgba(var(--err-rgb), 0.1);
        color: var(--err);
        overflow-wrap: anywhere;
      }
    `
  ];

  private emit(picks: EntryPicks): void {
    this.dispatchEvent(new CustomEvent<EntryPicks>("change", { detail: picks }));
  }

  /** Tick or untick `id`; a tick that unticks other entries says so under its row. */
  private toggle(id: string, on: boolean, rows: readonly PickRow[] = this.rows): void {
    const before = effectiveIds(rows, this.picks);
    const next = tick(rows, this.picks, id, on);
    const after = effectiveIds(rows, next);
    const replaced = rows.filter((r) => r.id !== id && before.has(r.id) && !after.has(r.id)).map((r) => r.name);
    this.hint = on && replaced.length > 0 ? { id, text: `Replaces ${replaced.join(", ")} for this sandbox` } : null;
    this.picks = next;
    this.emit(next);
  }

  private onBox(e: Event, id: string): void {
    this.toggle(id, (e.currentTarget as NsbCheckbox).checked);
  }

  private async openAdd(kind: StoreKind): Promise<void> {
    this.dialogKind = kind;
    await this.updateComplete;
    this.renderRoot.querySelector<NsbStoreDialog>("nsb-store-dialog")?.openAdd();
  }

  /** The dialog saved a new entry: list it and tick it for this sandbox. */
  private onSaved(e: CustomEvent<StoreSavedDetail>): void {
    const kind = this.dialogKind;
    const row = pickRow(kind, e.detail.entry);
    const known = this.rows.some((r) => r.id === row.id);
    const rows = known ? this.rows.map((r) => (r.id === row.id ? row : r)) : [...this.rows.filter((r) => r.kind === "secret"), ...(kind === "secret" ? [row] : []), ...this.rows.filter((r) => r.kind === "env"), ...(kind === "env" ? [row] : [])];
    this.rows = rows;
    this.toggle(row.id, true, rows);
  }

  private fire(type: string): void {
    this.dispatchEvent(new CustomEvent(type, { bubbles: true, composed: true }));
  }

  private renderValue(r: PickRow) {
    if (r.kind === "env") return html`<span class="mono" title=${r.value ?? ""}>${r.value}</span>`;
    if (r.missing) return html`<span class="missing" title="Its value is not in the ${this.store}: set it again on the Secrets page">${barIcon("lock")}Value missing</span>`;
    return html`<span class="lock">${barIcon("lock")}${SECRET_MASK}</span>`;
  }

  private renderRow(r: PickRow, used: Set<string>) {
    const on = used.has(r.id);
    const hint = this.hint?.id === r.id ? this.hint.text : null;
    return html`<tr data-id=${r.id} class="${on && !r.default ? "picked" : ""} ${hint ? "has-hint" : ""}">
        <td>
          <nsb-checkbox label="Use ${r.name} (${r.variable})" .checked=${live(on)} ?disabled=${this.disabled} @change=${(e: Event) => this.onBox(e, r.id)}></nsb-checkbox>
        </td>
        <th scope="row" title=${r.name}><span class="nm">${r.name}</span>${r.default ? html`<nsb-chip title="A default for all sandboxes">default</nsb-chip>` : nothing}</th>
        <td title=${r.variable}><span class="mono">${r.variable}</span></td>
        <td class="value">${this.renderValue(r)}</td>
      </tr>
      ${hint ? html`<tr class="hint-row"><td class="hint" colspan="4" role="status">${hint}</td></tr>` : nothing}`;
  }

  private renderGroup(g: (typeof GROUPS)[number], used: Set<string>) {
    const rows = this.rows.filter((r) => r.kind === g.kind);
    const n = rows.filter((r) => used.has(r.id)).length;
    return html`<section class="group ${g.kind}" aria-label=${g.title}>
      <div class="gh">
        <h4>${g.title} ${rows.length > 0 ? html`<span class="n">${n} of ${rows.length}</span>` : nothing}</h4>
        <nsb-button size="sm" variant="ghost" ?disabled=${this.disabled} @click=${() => void this.openAdd(g.kind)}>${barIcon("plus")}${g.add}</nsb-button>
      </div>
      ${rows.length === 0
        ? html`<div class="empty">${g.empty}</div>`
        : html`<table aria-label=${g.title}>
            <colgroup><col class="pk" /><col class="name" /><col class="variable" /><col /></colgroup>
            <thead>
              <tr><th scope="col" aria-label="Use"></th><th scope="col">Name</th><th scope="col">Variable</th><th scope="col">Value</th></tr>
            </thead>
            <tbody>
              ${rows.map((r) => this.renderRow(r, used))}
            </tbody>
          </table>`}
    </section>`;
  }

  private renderFile() {
    const file = this.envFile;
    return html`<div class="file">
        <div class="lab">
          <span class="label">Env file</span>
          ${file
            ? html`<span class="help path" title=${file}>${file}</span>`
            : html`<span class="help">Its variables are read when the sandbox starts.</span>`}
        </div>
        ${file
          ? html`<nsb-button size="sm" variant="outline" label="Remove the env file" ?disabled=${this.disabled} @click=${() => this.fire("nsb-env-file-clear")}>Remove</nsb-button>`
          : html`<nsb-button size="sm" variant="outline" ?disabled=${this.disabled} @click=${() => this.fire("nsb-env-load-file")}>Load .env file</nsb-button>`}
      </div>
      ${this.envFileError ? html`<div class="file-error" role="alert">${this.envFileError}</div>` : nothing}`;
  }

  render() {
    const used = effectiveIds(this.rows, this.picks);
    // The kit controls inside (checkboxes, the dialog's fields) fire their own
    // composed `change`: it stops here, so the host's `change` is only the picks.
    return html`<div class="picker" @change=${(e: Event) => e.stopPropagation()}>
      ${GROUPS.map((g) => this.renderGroup(g, used))}
      <slot></slot>
      ${this.renderFile()}
      <nsb-store-dialog .kind=${this.dialogKind} .store=${this.store} @nsb-store-saved=${(e: CustomEvent<StoreSavedDetail>) => this.onSaved(e)}></nsb-store-dialog>
    </div>`;
  }
}

customElements.define("nsb-entry-picker", NsbEntryPicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-entry-picker": NsbEntryPicker;
  }
}
