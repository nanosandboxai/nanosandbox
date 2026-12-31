import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { SECRET_MASK } from "../env-vars";
import type { EnvImportPick } from "../ipc/bindings/EnvImportPick";
import type { EnvImportPreview } from "../ipc/bindings/EnvImportPreview";
import type { EnvImportRow } from "../ipc/bindings/EnvImportRow";
import type { StoreKind } from "../ipc/bindings/StoreKind";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/segmented";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { barIcon, barIconStyles } from "./icons";
import { settingsStyles } from "./settings.styles";

/** Ask for a `.env` file (null when cancelled); `title` names the action. */
export async function pickEnvFile(title: string): Promise<string | null> {
  const picked = await openDialog({ multiple: false, directory: false, title });
  return typeof picked === "string" ? picked : null;
}

/**
 * Lets the host answer the import event: the dialog waits for the promise
 * (it stays open, busy) and closes on success; a rejection's `errorText`
 * shows inside the dialog. Without a call it closes at once.
 */
export interface Respond {
  respondWith(work: Promise<unknown>): void;
}

/** `nsb-env-import`: the rows of `path` the user chose to save, each into its store. */
export interface EnvImportDetail extends Respond {
  path: string;
  picks: EnvImportPick[];
}

/** One preview row's choice: save it (a name its store has: replace) and into Secrets or not. */
interface Choice {
  save: boolean;
  secret: boolean;
}

/** The store a choice puts its row in. */
const kindOf = (c: Choice): StoreKind => (c.secret ? "secret" : "env");

/** A new row is saved unless its store has that name (then it is kept unless Replace is chosen). */
function choiceFor(r: EnvImportRow, secret: boolean): Choice {
  return { secret, save: !r.exists.includes(secret ? "secret" : "env") };
}

/**
 * The `.env` import preview (Secrets and Environment pages): the file's
 * variables with Secret (a name that looks secret is ticked: it goes to
 * Secrets and its value is never shown; untick it to keep it plain in
 * Environment) and Save (Add, or Keep | Replace for a name the chosen
 * store has), and the skipped lines with their reasons. It never calls
 * IPC: the host shows a preview with {@link NsbEnvEditor.showImport} and
 * answers `nsb-env-import` ({@link EnvImportDetail}, bubbling, composed).
 */
export class NsbEnvEditor extends LitElement {
  static properties = {
    preview: { state: true },
    importing: { state: true },
    choices: { state: true },
    importError: { state: true },
    busy: { state: true }
  };

  preview: EnvImportPreview | null = null;
  importing = false;
  choices: Record<string, Choice> = {};
  importError = "";
  busy = false;

  static styles = [
    boxSizing,
    settingsStyles,
    barIconStyles,
    css`
      table {
        table-layout: fixed;
        margin-top: 8px;
      }
      td {
        height: 34px;
        vertical-align: middle;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      th.name {
        width: 36%;
      }
      th.sec {
        width: 70px;
      }
      th.save {
        width: 150px;
      }
      .secret {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        color: var(--text-muted);
      }
      .empty {
        font-size: var(--fs-sm);
        color: var(--text-muted);
        padding: 4px 0 8px;
      }
      .notice.in-form {
        margin-top: 8px;
      }
      .skipped {
        margin: 8px 0 0;
        padding-left: 16px;
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      nsb-dialog.import {
        --dialog-width: 560px;
      }
    `
  ];

  /**
   * Show `preview` (from `store_import_preview`) for review: Secret starts
   * as the app suggests; a row is saved unless its store has that name.
   */
  showImport(preview: EnvImportPreview): void {
    this.preview = preview;
    this.choices = Object.fromEntries(preview.rows.map((r) => [r.name, choiceFor(r, r.kind === "secret")]));
    this.importError = "";
    this.importing = true;
  }

  private choose(name: string, p: Partial<Choice>): void {
    const was = this.choices[name] ?? { save: false, secret: false };
    this.choices = { ...this.choices, [name]: { ...was, ...p } };
  }

  /** Secret switched: the row's store changes, and with it whether the name exists there. */
  private chooseSecret(r: EnvImportRow, secret: boolean): void {
    this.choices = { ...this.choices, [r.name]: choiceFor(r, secret) };
  }

  /** The rows the preview will save, each with its store. */
  picks(): EnvImportPick[] {
    return (this.preview?.rows ?? []).filter((r) => this.choices[r.name]?.save).map((r) => ({ name: r.name, kind: kindOf(this.choices[r.name] ?? choiceFor(r, r.kind === "secret")) }));
  }

  private async saveImport(): Promise<void> {
    const pv = this.preview;
    if (!pv || this.busy) return;
    const picks = this.picks();
    if (picks.length === 0) {
      this.importError = "Choose at least one variable to save";
      return;
    }
    const held: { work: Promise<unknown> | null } = { work: null };
    const detail: EnvImportDetail = {
      path: pv.path,
      picks,
      respondWith(p) {
        held.work = p;
      }
    };
    this.dispatchEvent(new CustomEvent("nsb-env-import", { detail, bubbles: true, composed: true }));
    const work = held.work;
    if (!work) {
      this.importing = false;
      return;
    }
    this.busy = true;
    try {
      await work;
      this.importing = false;
    } catch (err) {
      this.importError = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private renderRow(r: EnvImportRow) {
    const c = this.choices[r.name] ?? choiceFor(r, r.kind === "secret");
    const masked = r.value === null || c.secret;
    return html`<tr>
      <td class="mono" title=${r.name}>${r.name}</td>
      <td>${masked ? html`<span class="secret">${barIcon("lock")}${SECRET_MASK}</span>` : html`<span class="mono" title=${r.value ?? ""}>${r.value}</span>`}</td>
      <td><nsb-checkbox label="Add ${r.name} to Secrets" .checked=${live(c.secret)} @change=${(e: Event) => this.chooseSecret(r, (e.currentTarget as NsbCheckbox).checked)}></nsb-checkbox></td>
      <td>
        ${r.exists.includes(kindOf(c))
          ? html`<nsb-segmented
              label="${r.name} already exists"
              .options=${[
                { value: "keep", label: "Keep" },
                { value: "replace", label: "Replace" }
              ]}
              .value=${c.save ? "replace" : "keep"}
              @change=${(e: CustomEvent<ValueDetail>) => this.choose(r.name, { save: e.detail.value === "replace" })}
            ></nsb-segmented>`
          : html`<nsb-checkbox label="Save ${r.name}" .checked=${live(c.save)} @change=${(e: Event) => this.choose(r.name, { save: (e.currentTarget as NsbCheckbox).checked })}>Add</nsb-checkbox>`}
      </td>
    </tr>`;
  }

  render() {
    const pv = this.preview;
    const count = this.importing ? this.picks().length : 0;
    return html`<nsb-dialog class="import" heading="Import .env file" .open=${this.importing} @close=${() => (this.importing = false)}>
      ${pv ? html`<span class="mono">${pv.path}</span>` : nothing}
      <div slot="body">
        ${pv && pv.rows.length === 0 ? html`<div class="empty">No variables found in this file.</div>` : nothing}
        ${pv && pv.rows.length > 0
          ? html`<table aria-label="Variables to import">
              <thead>
                <tr><th class="name">Name</th><th>Value</th><th class="sec">Secret</th><th class="save">Save</th></tr>
              </thead>
              <tbody>
                ${pv.rows.map((r) => this.renderRow(r))}
              </tbody>
            </table>`
          : nothing}
        ${pv && pv.skipped.length > 0
          ? html`<ul class="skipped" aria-label="Skipped lines">
              ${pv.skipped.map((s) => html`<li>Line ${s.line}: ${s.reason}</li>`)}
            </ul>`
          : nothing}
        ${this.importError ? html`<div class="notice in-form" role="alert">${this.importError}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || count === 0} @click=${() => void this.saveImport()}
        >${count === 1 ? "Save 1 variable" : `Save ${count} variables`}</nsb-button
      >
    </nsb-dialog>`;
  }
}

customElements.define("nsb-env-editor", NsbEnvEditor);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-env-editor": NsbEnvEditor;
  }
}
