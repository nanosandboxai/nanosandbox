import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { SECRET_MASK } from "../env-vars";
import { storeDelete, storeImportApply, storeImportPreview, storeList, storeSave } from "../ipc/env";
import type { EnvImportPick } from "../ipc/bindings/EnvImportPick";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { StoreEntry } from "../ipc/bindings/StoreEntry";
import type { StoreKind } from "../ipc/bindings/StoreKind";
import type { StoreList } from "../ipc/bindings/StoreList";
import { bulkNotice, count, keepShown, runBulk, shortList, type Noun } from "../bulk";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/switch";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import { drawerStyles } from "./drawer.styles";
import { BAR_ICONS, barIcon, barIconStyles } from "./icons";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";
import "./nsb-env-editor";
import { pickEnvFile, type EnvImportDetail, type NsbEnvEditor } from "./nsb-env-editor";
import "./nsb-store-dialog";
import type { NsbStoreDialog, StoreSavedDetail } from "./nsb-store-dialog";

const SECRET: Noun = ["secret", "secrets"];
const VARIABLE: Noun = ["variable", "variables"];

const nounOf = (kind: StoreKind): Noun => (kind === "secret" ? SECRET : VARIABLE);
const sourceOf = (kind: StoreKind): string => (kind === "secret" ? "secrets" : "environment");

/** Column widths (%) of the sketch's store tables (5e, 5f): checkbox, Name, Variable, Value, Default, Used by, actions. */
export const STORE_COLUMNS = [2.5, 22, 22, 26.5, 8, 9, 10] as const;

/** What an empty store page says. */
export function storeEmpty(kind: StoreKind): string {
  return `No ${nounOf(kind)[1]} yet. Add one here and choose it for a sandbox, or make it a default for all.`;
}

/** "3 secrets · 1 default" (page subtitle). */
export function storeSummary(kind: StoreKind, entries: readonly StoreEntry[]): string {
  return `${count(entries.length, nounOf(kind))} · ${entries.filter((e) => e.default).length} default`;
}

/** Every sandbox using any of `entries`, in order, once. */
function usersOf(entries: readonly StoreEntry[]): string[] {
  return [...new Set(entries.flatMap((e) => e.used_by))];
}

/**
 * The delete confirm's text: what goes (a secret's value with it) and, when
 * sandboxes use it, that they lose it at their next recreate.
 */
export function deleteBody(kind: StoreKind, entries: readonly StoreEntry[], store: string): string {
  const one = entries.length === 1;
  const names = shortList(entries.map((e) => e.name));
  const values = kind === "secret" ? ` and ${one ? "its value" : "their values"} in the ${store}` : "";
  const users = usersOf(entries);
  if (users.length === 0) return `Removes ${names}${values}.`;
  const it = one ? "it" : "them";
  const who = users.length === 1 ? `${shortList(users)} uses ${it} and loses ${it} when it is` : `${shortList(users)} use ${it} and lose ${it} when they are`;
  return `Removes ${names}${values}. ${who} recreated.`;
}

/** "Imported 1 secret to Secrets and 2 variables to Environment". */
export function importTitle(picks: readonly EnvImportPick[]): string {
  const s = picks.filter((p) => p.kind === "secret").length;
  const e = picks.length - s;
  const parts = [...(s > 0 ? [`${count(s, SECRET)} to Secrets`] : []), ...(e > 0 ? [`${count(e, VARIABLE)} to Environment`] : [])];
  return `Imported ${parts.join(" and ")}`;
}

/**
 * A store page (Secrets, Environment; sketch 5e / 5f): the store's entries
 * in a table — checkbox, Name, Variable, Value (Environment: the value;
 * Secrets: the mask, or *Value missing*; never a secret's value), Default
 * (a switch that saves at once; a refusal is notified and the switch goes
 * back), Used by (a count, the sandboxes in its tooltip), Edit and Delete —
 * with bulk delete, **Import .env file** (`nsb-env-editor`'s preview) and
 * **Add secret** / **Add variable** (`nsb-store-dialog`). Delete and bulk
 * delete ask first in the kit's danger dialog, naming the sandboxes that
 * use what goes. Every result is a notification.
 *
 * `nsb-secrets` and `nsb-environment` are this page with `kind` set.
 */
export class NsbStorePage extends LitElement {
  static properties = {
    kind: { reflect: true },
    sandboxes: { attribute: false },
    data: { state: true },
    loaded: { state: true },
    error: { state: true },
    picked: { state: true },
    confirm: { state: true },
    switching: { state: true }
  };

  kind: StoreKind = "env";
  /** Every sandbox (from the shell): a change in the set reloads Used by. */
  sandboxes: SandboxRow[] = [];
  data: StoreList | null = null;
  /** A read finished (successfully or not). */
  loaded = false;
  /** The last read failed (a page state). */
  error: string | null = null;
  /** Entry ids ticked for bulk delete. */
  picked: string[] = [];
  /** The Delete or bulk delete waiting for its confirm. */
  confirm: Confirm | null = null;
  /** Entry ids whose Default switch is saving. */
  switching: string[] = [];

  private sandboxKey = "";

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${bulkStyles}
    ${barIconStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
      align-self: stretch;
      justify-self: stretch;
      position: relative;
    }
    .pagehead {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 14px 16px 10px;
    }
    h2 {
      margin: 0;
      font-size: 16px;
      font-weight: 600;
    }
    .sub {
      color: var(--text-muted);
      font-size: 12px;
    }
    .pagehead .r {
      margin-left: auto;
      display: flex;
      align-items: center;
      gap: 8px;
    }
    .notice {
      margin: 0 16px 10px;
    }
    .tablewrap {
      flex: 1;
      overflow: auto;
      padding: 0 4px;
      min-height: 0;
    }
    table {
      table-layout: fixed;
    }
    td:nth-child(n + 2):nth-child(-n + 4) {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    td.name,
    td.var {
      font: 12px var(--mono);
    }
    .rowact {
      gap: 2px;
    }
    .secret {
      display: inline-flex;
      align-items: center;
      gap: 4px;
      color: var(--text-muted);
    }
    .missing {
      color: var(--err);
    }
    .blank {
      padding: 56px 16px;
      text-align: center;
      color: var(--text-muted);
      font-size: 12.5px;
    }
    .blank p {
      margin: 0 auto 14px;
      max-width: 420px;
    }
    .blank .acts {
      display: inline-flex;
      gap: 8px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("data") || changed.has("picked")) this.picked = keepShown(this.picked, this.entries().map((e) => e.id));
    const key = this.sandboxes
      .map((s) => s.name)
      .sort()
      .join("\n");
    const sandboxesChanged = key !== this.sandboxKey;
    this.sandboxKey = key;
    // A sandbox created or removed changes Used by.
    if (this.loaded && sandboxesChanged && changed.has("sandboxes")) void this.load();
  }

  async load(): Promise<void> {
    try {
      this.data = await storeList(this.kind);
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.loaded = true;
    }
  }

  private entries(): StoreEntry[] {
    return this.data?.entries ?? [];
  }

  private store(): string {
    return this.data?.store ?? "encrypted secret store";
  }

  private get source(): string {
    return sourceOf(this.kind);
  }

  private dialog(): NsbStoreDialog | null {
    return this.renderRoot.querySelector<NsbStoreDialog>("nsb-store-dialog");
  }

  /** Open Add secret / Add variable. */
  openAdd(): void {
    this.dialog()?.openAdd();
  }

  /** Open Edit for `entry` (a secret's value is never filled in). */
  openEdit(entry: StoreEntry): void {
    this.dialog()?.openEdit(entry);
  }

  /** Pick a `.env` file, then show its preview. */
  async importFile(): Promise<void> {
    try {
      const path = await pickEnvFile("Import .env file");
      if (!path) return;
      const preview = await storeImportPreview(path);
      this.renderRoot.querySelector<NsbEnvEditor>("nsb-env-editor")?.showImport(preview);
    } catch (err) {
      notifyError("Could not read the .env file", err, { source: this.source });
    }
  }

  private onImport(e: CustomEvent<EnvImportDetail>): void {
    const { path, picks } = e.detail;
    e.detail.respondWith(
      storeImportApply(path, picks).then(
        (r) => {
          this.data = this.kind === "secret" ? r.secrets : r.env;
          notify({ tone: "success", title: importTitle(picks), source: this.source });
        },
        (err: unknown) => {
          // A half-done import shows after a reload.
          void this.load();
          throw err;
        }
      )
    );
  }

  /** The Default switch: saved at once; a refusal is notified and the switch goes back. */
  async setDefault(entry: StoreEntry, on: boolean): Promise<void> {
    this.switching = [...this.switching, entry.id];
    try {
      this.data = await storeSave(this.kind, { id: entry.id, name: entry.name, variable: entry.variable, value: null, default: on });
    } catch (err) {
      notifyError(on ? `Could not make ${entry.name} a default` : `Could not turn off ${entry.name}'s default`, err, { source: this.source });
      // The switch shows the stored state again.
      this.requestUpdate();
    } finally {
      this.switching = this.switching.filter((id) => id !== entry.id);
    }
  }

  /** Delete one entry, after the danger confirm. */
  requestDelete(entry: StoreEntry): void {
    this.confirm = {
      title: `Delete ${entry.name}?`,
      body: deleteBody(this.kind, [entry], this.store()),
      label: "Delete",
      run: async () => {
        this.data = await storeDelete(this.kind, [entry.id]);
        notify({ tone: "success", title: `${entry.name} deleted`, source: this.source });
      }
    };
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /** Confirm, then delete every ticked entry one by one; one notification says how it went. */
  requestBulkDelete(): void {
    const entries = this.entries().filter((e) => this.picked.includes(e.id));
    if (entries.length === 0) return;
    const noun = nounOf(this.kind);
    this.confirm = {
      title: `Delete ${count(entries.length, noun)}?`,
      body: deleteBody(this.kind, entries, this.store()),
      label: "Delete",
      run: async () => {
        this.picked = [];
        const report = await runBulk(
          entries.map((e) => ({ label: e.name, item: e, skip: null })),
          async (e) => {
            this.data = await storeDelete(this.kind, [e.id]);
          }
        );
        notify(bulkNotice(report, noun, this.source));
        await this.load();
      }
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (!c) return;
    try {
      await c.run();
    } catch (err) {
      notifyError(failedTitle(c), err, { source: this.source });
      await this.load();
    }
  }

  private renderValue(e: StoreEntry) {
    if (this.kind === "env") return html`<span class="mono" title=${e.value ?? ""}>${e.value ?? ""}</span>`;
    if (e.missing) {
      return html`<span class="secret missing" title="Its value is not in the ${this.store()}; use Edit to set it again">${barIcon("lock", "i sm")}Value missing</span>`;
    }
    return html`<span class="secret" title="Stored in the ${this.store()}">${barIcon("lock", "i sm")}${SECRET_MASK}</span>`;
  }

  private renderActions() {
    return html`<nsb-button @click=${() => void this.importFile()}>Import .env file</nsb-button>
      <nsb-button @click=${() => this.openAdd()}
        ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add ${nounOf(this.kind)[0]}</nsb-button
      >`;
  }

  private renderRow(e: StoreEntry) {
    const n = e.used_by.length;
    return html`<tr class="pickable ${this.picked.includes(e.id) ? "picked" : ""}" tabindex="0" @keydown=${(ev: KeyboardEvent) => rowKeydown(ev, e.id, this.picked, this.setPicked)}>
      <td class="pk">${renderRowBox(e.id, e.name, this.picked, this.setPicked)}</td>
      <td class="name" title=${e.name}>${e.name}</td>
      <td class="var" title=${e.variable}>${e.variable}</td>
      <td>${this.renderValue(e)}</td>
      <td>
        <nsb-switch
          label="Default for ${e.name}"
          .checked=${live(e.default)}
          ?disabled=${this.switching.includes(e.id)}
          @change=${(ev: Event) => void this.setDefault(e, (ev.currentTarget as NsbSwitch).checked)}
        ></nsb-switch>
      </td>
      ${n === 0 ? html`<td class="used muted">—</td>` : html`<td class="used" title=${e.used_by.join(", ")}>${n}</td>`}
      <td>
        <span class="rowact">
          <nsb-icon-button label="Edit ${e.name}" @click=${() => this.openEdit(e)}>${barIcon("edit")}</nsb-icon-button>
          <nsb-icon-button label="Delete ${e.name}" @click=${() => this.requestDelete(e)}>${barIcon("x")}</nsb-icon-button>
        </span>
      </td>
    </tr>`;
  }

  private renderBody() {
    if (!this.loaded || this.error !== null) return nothing;
    const entries = this.entries();
    if (entries.length === 0) {
      return html`<div class="blank">
        <p>${storeEmpty(this.kind)}</p>
        <span class="acts">${this.renderActions()}</span>
      </div>`;
    }
    const ids = entries.map((e) => e.id);
    const plural = nounOf(this.kind)[1];
    return html`<table aria-label=${plural[0].toUpperCase() + plural.slice(1)} @keydown=${(ev: KeyboardEvent) => tableKeydown(ev, ids, this.setPicked)}>
      <colgroup>${STORE_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead>
        <tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, plural)}</th><th>Name</th><th>Variable</th><th>Value</th><th>Default</th><th>Used by</th><th></th></tr>
      </thead>
      <tbody>
        ${entries.map((e) => this.renderRow(e))}
      </tbody>
    </table>`;
  }

  render() {
    const read = this.loaded && this.error === null;
    const entries = this.entries();
    const title = this.kind === "secret" ? "Secrets" : "Environment";
    return html`
      <div class="pagehead">
        <h2>${title}</h2>
        ${read ? html`<span class="sub">${storeSummary(this.kind, entries)}</span>` : nothing}
        <div class="r">
          ${read ? renderSelectBar(this.picked.length, () => this.requestBulkDelete(), () => (this.picked = [])) : nothing}
          ${read && entries.length > 0 ? this.renderActions() : nothing}
        </div>
      </div>
      ${this.error !== null ? html`<div class="notice" role="alert">Could not load the ${nounOf(this.kind)[1]}: ${this.error}</div>` : nothing}
      <div class="tablewrap">${this.renderBody()}</div>
      <nsb-store-dialog .kind=${this.kind} .store=${this.store()} @nsb-store-saved=${(e: CustomEvent<StoreSavedDetail>) => (this.data = e.detail.list)}></nsb-store-dialog>
      <nsb-env-editor @nsb-env-import=${(e: CustomEvent<EnvImportDetail>) => this.onImport(e)}></nsb-env-editor>
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}
    `;
  }
}

customElements.define("nsb-store-page", NsbStorePage);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-store-page": NsbStorePage;
  }
}
