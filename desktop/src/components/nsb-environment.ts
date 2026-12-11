import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import type { AppEnv } from "../ipc/bindings/AppEnv";
import type { EnvRow } from "../ipc/bindings/EnvRow";
import { envImportApply, envImportPreview, envVarDelete, envVarSet, envVarsGet } from "../ipc/env";
import { bulkNotice, count, keepShown, runBulk, shortList, type Noun } from "../bulk";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import { drawerStyles } from "./drawer.styles";
import { BAR_ICONS, barIcon, barIconStyles } from "./icons";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";
import "./nsb-env-editor";
import { pickEnvFile, renderEnvValue, type EnvChangeDetail, type EnvImportDetail, type NsbEnvEditor } from "./nsb-env-editor";

const VARIABLE: Noun = ["variable", "variables"];

/** What the empty page says. */
export const ENV_EMPTY = "No variables yet. Every new sandbox starts with the variables you add here.";

/** Column widths (%) of the sketch's Environment table (screen 5e; the first is the bulk-delete checkbox). */
export const ENV_COLUMNS = [2.5, 30, 45.5, 12, 10] as const;

/** "3 variables · 1 secret" (page subtitle). */
export function envSummary(vars: readonly EnvRow[]): string {
  const n = vars.length;
  const m = vars.filter((v) => v.secret).length;
  return `${count(n, VARIABLE)} · ${m} secret`;
}

/**
 * The Environment page (rail, after Secrets; sketch screen 5e): the
 * app-wide variables every new sandbox starts with. A table like the other
 * pages — checkbox, Name, Value (a secret shows a lock and a mask, never
 * its value), Type, Edit and Delete — with bulk delete, Import .env file
 * and Add variable. Add / Edit and the import preview are `nsb-env-editor`'s
 * dialogs (`dialogs-only`: one set of rules for every env editor); Delete
 * and bulk delete ask first in the kit's danger dialog. Secret values go to
 * the encrypted secret store and never come back.
 */
export class NsbEnvironment extends LitElement {
  static properties = {
    data: { state: true },
    loaded: { state: true },
    error: { state: true },
    picked: { state: true },
    confirm: { state: true }
  };

  data: AppEnv | null = null;
  /** A read finished (successfully or not). */
  loaded = false;
  /** The last read failed (a page state). */
  error: string | null = null;
  /** Names ticked for bulk delete. */
  picked: string[] = [];
  /** The Delete or bulk delete waiting for its confirm. */
  confirm: Confirm | null = null;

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
    td.name {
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
    .tag {
      font-size: 11px;
      color: var(--text-muted);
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
    if (changed.has("data") || changed.has("picked")) this.picked = keepShown(this.picked, this.rows().map((r) => r.name));
  }

  async load(): Promise<void> {
    try {
      this.data = await envVarsGet();
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.loaded = true;
    }
  }

  private rows(): EnvRow[] {
    return this.data?.vars ?? [];
  }

  private store(): string {
    return this.data?.store ?? "encrypted secret store";
  }

  private editor(): NsbEnvEditor | null {
    return this.renderRoot.querySelector<NsbEnvEditor>("nsb-env-editor");
  }

  /** Open Add variable (the editor's dialog). */
  openAdd(): void {
    this.editor()?.openAdd();
  }

  /** Open Edit for `row` (the editor's dialog; a secret's value is never filled in). */
  openEdit(row: EnvRow): void {
    this.editor()?.openEdit(row);
  }

  /** Pick a `.env` file, then show the editor's preview of it. */
  async importFile(): Promise<void> {
    try {
      const path = await pickEnvFile("Import .env file");
      if (!path) return;
      const preview = await envImportPreview(path);
      this.editor()?.showImport(preview);
    } catch (err) {
      notifyError("Could not read the .env file", err, { source: "environment" });
    }
  }

  /** Run `work` for an editor event; notify success; a failure stays in the editor's dialog. */
  private respond(e: CustomEvent<{ respondWith(p: Promise<unknown>): void }>, work: () => Promise<AppEnv>, done: string): void {
    e.detail.respondWith(
      work().then(
        (d) => {
          this.data = d;
          notify({ tone: "success", title: done, source: "environment" });
        },
        (err: unknown) => {
          // A half-done change (a value saved, the row not) shows after a reload.
          void this.load();
          throw err;
        }
      )
    );
  }

  private onAdd(e: CustomEvent<EnvChangeDetail>): void {
    const { name, value, secret } = e.detail;
    this.respond(e, () => envVarSet(name, value, secret), secret ? `${name} added; its value is in the ${this.store()}` : `${name} added`);
  }

  private onEdit(e: CustomEvent<EnvChangeDetail>): void {
    const { name, value, secret } = e.detail;
    this.respond(e, () => envVarSet(name, value, secret), `${name} saved`);
  }

  private onImport(e: CustomEvent<EnvImportDetail>): void {
    const { path, picks } = e.detail;
    const n = picks.length;
    this.respond(e, () => envImportApply(path, picks), n === 1 ? "Imported 1 variable" : `Imported ${n} variables`);
  }

  /** Delete one variable, after the danger confirm. */
  requestDelete(r: EnvRow): void {
    this.confirm = {
      title: `Delete ${r.name}?`,
      body: `Removes ${r.name}${r.secret ? ` and its value in the ${this.store()}` : ""}. New sandboxes no longer get it; running sandboxes keep theirs.`,
      label: "Delete",
      run: async () => {
        this.data = await envVarDelete(r.name);
        notify({ tone: "success", title: `${r.name} deleted`, source: "environment" });
      }
    };
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /** Confirm, then delete every ticked variable; one notification says how it went. */
  requestBulkDelete(): void {
    const rows = this.rows().filter((r) => this.picked.includes(r.name));
    if (rows.length === 0) return;
    const secrets = rows.some((r) => r.secret) ? ` and the secret values in the ${this.store()}` : "";
    this.confirm = {
      title: `Delete ${count(rows.length, VARIABLE)}?`,
      body: `Removes ${shortList(rows.map((r) => r.name))}${secrets}. New sandboxes no longer get them; running sandboxes keep theirs.`,
      label: "Delete",
      run: async () => {
        this.picked = [];
        const report = await runBulk(
          rows.map((r) => ({ label: r.name, item: r, skip: null })),
          async (r) => {
            this.data = await envVarDelete(r.name);
          }
        );
        notify(bulkNotice(report, VARIABLE, "environment"));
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
      notifyError(failedTitle(c), err, { source: "environment" });
      await this.load();
    }
  }

  private renderActions() {
    return html`<nsb-button @click=${() => void this.importFile()}>Import .env file</nsb-button>
      <nsb-button @click=${() => this.openAdd()}><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add variable</nsb-button>`;
  }

  private renderBody() {
    if (!this.loaded || this.error !== null) return nothing;
    const rows = this.rows();
    if (rows.length === 0) {
      return html`<div class="blank">
        <p>${ENV_EMPTY}</p>
        <span class="acts">${this.renderActions()}</span>
      </div>`;
    }
    const ids = rows.map((r) => r.name);
    return html`<table aria-label="Variables" @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
      <colgroup>${ENV_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead><tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "variables")}</th><th>Name</th><th>Value</th><th>Type</th><th></th></tr></thead>
      <tbody>
        ${rows.map(
          (r) => html`<tr class="pickable ${this.picked.includes(r.name) ? "picked" : ""}" tabindex="0" @keydown=${(e: KeyboardEvent) => rowKeydown(e, r.name, this.picked, this.setPicked)}>
            <td class="pk">${renderRowBox(r.name, r.name, this.picked, this.setPicked)}</td>
            <td class="name" title=${r.name}>${r.name}</td>
            <td>${renderEnvValue(r, this.store())}</td>
            <td class=${r.secret ? "" : "muted"}>${r.secret ? "Secret" : "Plain"}</td>
            <td>
              <span class="rowact">
                <nsb-icon-button label="Edit ${r.name}" @click=${() => this.openEdit(r)}>${barIcon("edit")}</nsb-icon-button>
                <nsb-icon-button label="Delete ${r.name}" @click=${() => this.requestDelete(r)}>${barIcon("x")}</nsb-icon-button>
              </span>
            </td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  render() {
    const read = this.loaded && this.error === null;
    const rows = this.rows();
    return html`
      <div class="pagehead">
        <h2>Environment</h2>
        ${read ? html`<span class="sub">${envSummary(rows)}</span>` : nothing}
        <div class="r">
          ${read ? renderSelectBar(this.picked.length, () => this.requestBulkDelete(), () => (this.picked = [])) : nothing}
          ${read && rows.length > 0 ? this.renderActions() : nothing}
        </div>
      </div>
      ${this.error !== null ? html`<div class="notice" role="alert">Could not load the variables: ${this.error}</div>` : nothing}
      <div class="tablewrap">${this.renderBody()}</div>
      <nsb-env-editor
        dialogs-only
        .own=${rows}
        .store=${this.store()}
        @nsb-env-add=${(e: CustomEvent<EnvChangeDetail>) => this.onAdd(e)}
        @nsb-env-edit=${(e: CustomEvent<EnvChangeDetail>) => this.onEdit(e)}
        @nsb-env-import=${(e: CustomEvent<EnvImportDetail>) => this.onImport(e)}
      ></nsb-env-editor>
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}
    `;
  }
}

customElements.define("nsb-environment", NsbEnvironment);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-environment": NsbEnvironment;
  }
}
