import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules } from "../validation";
import { APPLIES_ON_RECREATE, RECREATE_BODY, RECREATE_TITLE, SECRET_MASK, envNameError, envValueError, overridden, sourceLabel } from "../env-vars";
import type { EnvImportPick } from "../ipc/bindings/EnvImportPick";
import type { EnvImportPreview } from "../ipc/bindings/EnvImportPreview";
import type { EnvRow } from "../ipc/bindings/EnvRow";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { barIcon, barIconStyles } from "./icons";
import { settingsStyles } from "./settings.styles";

/** Ask for a `.env` file (null when cancelled); `title` names the action. */
export async function pickEnvFile(title: string): Promise<string | null> {
  const picked = await openDialog({ multiple: false, directory: false, title });
  return typeof picked === "string" ? picked : null;
}

/**
 * Lets the host answer an editor event: the editor waits for the promise
 * (its dialog stays open, busy) and closes on success; a rejection's
 * `errorText` shows inside the dialog. Without a call it closes at once.
 */
export interface Respond {
  respondWith(work: Promise<unknown>): void;
}

/** `nsb-env-add` / `nsb-env-edit`: `value` is `null` on an edit that keeps the stored value. */
export interface EnvChangeDetail extends Respond {
  name: string;
  value: string | null;
  secret: boolean;
}

/** `nsb-env-delete`. */
export interface EnvDeleteDetail extends Respond {
  name: string;
}

/** `nsb-env-import`: the rows of `path` the user chose to save. */
export interface EnvImportDetail extends Respond {
  path: string;
  picks: EnvImportPick[];
}

/** The Add variable / Edit dialog. */
interface VarForm {
  mode: "add" | "edit";
  name: string;
  secret: boolean;
  /** Edit: the variable is secret now (its value is not shown). */
  wasSecret: boolean;
  /** Edit of a plain variable: its current value (pre-filled). */
  plain: string;
  error: string;
}

/** One preview row's choice: save it (a conflict: replace) and as secret or not. */
interface Choice {
  save: boolean;
  secret: boolean;
}

/**
 * How a variable's value shows in a table: a secret a lock and the mask
 * (never its value), a secret whose value left the store says so, a name
 * read from an env file says where it is, a plain value in mono.
 */
export function renderEnvValue(r: EnvRow, store: string) {
  if (r.missing) return html`<span class="secret missing">${barIcon("lock", "i sm")}Value missing — set it again</span>`;
  if (r.secret) return html`<span class="secret" title="Secret: stored in the ${store}">${barIcon("lock", "i sm")}${SECRET_MASK}</span>`;
  if (r.source === "File") return html`<span class="tag">from the file</span>`;
  return html`<span class="mono" title=${r.value ?? ""}>${r.value ?? ""}</span>`;
}

/** A respondable event's detail and the work the host handed back. */
function respondable<T extends object>(fields: T): { detail: T & Respond; work: () => Promise<unknown> | null } {
  let work: Promise<unknown> | null = null;
  return {
    detail: {
      ...fields,
      respondWith(p: Promise<unknown>) {
        work = p;
      }
    },
    work: () => work
  };
}

/**
 * The environment variable editor: a sandbox's (or the app's) own
 * variables in a table — name, value (a secret shows a lock and a mask,
 * never its value), Edit and Delete — with **Add variable**, an optional
 * file action, the read-only variables it inherits (collapsed, with their
 * source; one it overrides is marked) and, when `pending`, the
 * "Saved. Applies when you recreate the sandbox." line with an optional
 * **Apply and recreate**. Add / Edit open a dialog (Name, Value, Secret);
 * Delete asks first (`confirmDeletes`). The editor never calls IPC: it
 * fires events and the host saves.
 *
 * Properties:
 * - `own: EnvRow[]` — the editable rows.
 * - `inherited: EnvRow[]` — read-only rows (App-wide, Env file).
 * - `envFile: string | null` — an env file shown with Remove.
 * - `pending: boolean` — saved changes not applied yet.
 * - `recreate: boolean` — offer Apply and recreate (confirm first) while pending.
 * - `recreateBlocked: string` — why Apply and recreate can't run (it is then
 *   disabled, with this as its tooltip); empty when it can.
 * - `fileLabel: string` — the file action's label ("Import .env file", "Load .env file"); empty hides it.
 * - `store: string` — where secret values go ("encrypted secret store").
 * - `confirmDeletes: boolean` — ask before Delete (default true).
 * - `dialogsOnly: boolean` — draw only the Add / Edit and import dialogs (the
 *   Environment page draws its own table and calls {@link NsbEnvEditor.openAdd},
 *   {@link NsbEnvEditor.openEdit} and {@link NsbEnvEditor.showImport}).
 *
 * Events (bubbling, composed; each detail has `respondWith(promise)`, see {@link Respond}):
 * - `nsb-env-add`, `nsb-env-edit` — {@link EnvChangeDetail}.
 * - `nsb-env-delete` — {@link EnvDeleteDetail}.
 * - `nsb-env-load-file` — the file action was clicked (the host picks a file,
 *   then may call {@link NsbEnvEditor.showImport} with a preview).
 * - `nsb-env-import` — {@link EnvImportDetail}, from the preview's Save.
 * - `nsb-env-file-clear` — Remove next to the env file.
 * - `nsb-env-recreate` — Apply and recreate was confirmed.
 */
export class NsbEnvEditor extends LitElement {
  static properties = {
    own: { attribute: false },
    inherited: { attribute: false },
    envFile: { attribute: false },
    pending: { type: Boolean },
    recreate: { type: Boolean },
    recreateBlocked: { attribute: "recreate-blocked" },
    fileLabel: { attribute: "file-label" },
    store: {},
    confirmDeletes: { type: Boolean, attribute: "confirm-deletes" },
    dialogsOnly: { type: Boolean, attribute: "dialogs-only" },
    form: { state: true },
    editing: { state: true },
    deleting: { state: true },
    asking: { state: true },
    askingRecreate: { state: true },
    preview: { state: true },
    importing: { state: true },
    choices: { state: true },
    importError: { state: true },
    showInherited: { state: true },
    busy: { state: true }
  };

  own: EnvRow[] = [];
  inherited: EnvRow[] = [];
  envFile: string | null = null;
  pending = false;
  recreate = false;
  recreateBlocked = "";
  fileLabel = "";
  store = "encrypted secret store";
  confirmDeletes = true;
  dialogsOnly = false;

  form: VarForm | null = null;
  editing = false;
  /** The variable Delete asks about. */
  deleting = "";
  asking = false;
  askingRecreate = false;
  preview: EnvImportPreview | null = null;
  importing = false;
  choices: Record<string, Choice> = {};
  importError = "";
  showInherited = false;
  busy = false;

  static styles = [
    boxSizing,
    settingsStyles,
    barIconStyles,
    css`
      .bar {
        display: flex;
        align-items: center;
        gap: 6px;
        margin-bottom: 8px;
      }
      .bar .count {
        flex: 1;
        font-size: 12px;
      }
      table {
        table-layout: fixed;
      }
      th.name {
        width: 36%;
      }
      th.acts {
        width: 132px;
      }
      td {
        height: 36px;
        vertical-align: middle;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      td.acts {
        overflow: visible;
      }
      .acts-in {
        display: flex;
        gap: 4px;
        justify-content: flex-end;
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
      .pending {
        display: flex;
        align-items: center;
        gap: 6px;
        margin: 0 0 8px;
        padding: 6px 10px;
        border-radius: 6px;
        font-size: 12px;
        color: var(--text-subtle);
        background: rgba(var(--accent-rgb), 0.06);
      }
      /* Why Apply and recreate is off: shown, since a disabled button's tooltip may never appear. */
      .blocked {
        margin: -4px 0 8px;
        padding: 0 10px;
        font-size: 11.5px;
      }
      .pending span {
        flex: 1;
      }
      .pending svg {
        color: var(--accent);
      }
      .file {
        display: flex;
        align-items: center;
        gap: 8px;
        margin-top: 8px;
        font-size: 12px;
      }
      .file .mono {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .inh {
        margin-top: 8px;
      }
      .inh table {
        margin-top: 4px;
      }
      .over {
        text-decoration: line-through;
      }
      .tag {
        font-size: 11px;
        color: var(--text-muted);
      }
      .empty {
        font-size: 12px;
        color: var(--text-muted);
        padding: 4px 0 8px;
      }
      .notice.in-form {
        margin-top: 8px;
      }
      .skipped {
        margin: 8px 0 0;
        padding-left: 16px;
        font-size: 12px;
        color: var(--text-muted);
      }
      nsb-dialog.var-form,
      nsb-dialog.import {
        --dialog-width: 560px;
      }
      .import table {
        margin-top: 8px;
      }
      .import td {
        height: 34px;
      }
      .import th.save {
        width: 150px;
      }
      .import th.sec {
        width: 70px;
      }
    `
  ];

  private names(): string[] {
    return this.own.map((r) => r.name);
  }

  /** Dispatch a respondable event; resolve to the work's error (`null` when it went well). */
  private async dispatchWork<T extends object>(type: string, fields: T): Promise<unknown> {
    const { detail, work } = respondable(fields);
    this.dispatchEvent(new CustomEvent(type, { detail, bubbles: true, composed: true }));
    const p = work();
    if (!p) return null;
    this.busy = true;
    try {
      await p;
      return null;
    } catch (err) {
      return err ?? new Error("failed");
    } finally {
      this.busy = false;
    }
  }

  /** Like {@link dispatchWork}, for a dialog: the error as its inline text ("" when it went well). */
  private async send<T extends object>(type: string, fields: T): Promise<string> {
    const err = await this.dispatchWork(type, fields);
    return err === null ? "" : errorText(err);
  }

  /** Like {@link dispatchWork}, with no dialog open: a failure is a notification. */
  private async sendAndNotify<T extends object>(type: string, fields: T, doing: string): Promise<void> {
    const err = await this.dispatchWork(type, fields);
    if (err !== null) notifyError(doing, err, { source: "env-editor" });
  }

  // ── Add / Edit ──────────────────────────────────────────────────────

  /** Open Add variable. */
  openAdd(): void {
    this.form = { mode: "add", name: "", secret: false, wasSecret: false, plain: "", error: "" };
    this.editing = true;
  }

  /** Open Edit for `row`. */
  openEdit(row: EnvRow): void {
    this.form = { mode: "edit", name: row.name, secret: row.secret, wasSecret: row.secret, plain: row.value ?? "", error: "" };
    this.editing = true;
  }

  private patchForm(p: Partial<VarForm>): void {
    if (this.form) this.form = { ...this.form, ...p };
  }

  private valueField(): NsbTextField | null {
    return this.renderRoot.querySelector<NsbTextField>("nsb-dialog.var-form nsb-text-field.value");
  }

  /** The form closed: drop the typed value. */
  private formClosed(): void {
    this.editing = false;
    const field = this.valueField();
    if (field) field.value = "";
  }

  /** Read the value once, clear the field, send; an error stays in the dialog. */
  private async submitForm(): Promise<void> {
    const f = this.form;
    if (!f || this.busy) return;
    const field = this.valueField();
    const typed = field?.value ?? "";
    const name = f.name.trim();
    if (f.mode === "add") {
      const why = envNameError(name, this.names());
      if (why !== "") {
        this.patchForm({ error: name === "" ? why : "" });
        return;
      }
    }
    // A secret left blank on Edit keeps its stored value.
    const keep = f.mode === "edit" && f.wasSecret && typed === "";
    if (!keep && f.secret && typed === "") {
      this.patchForm({ error: `Type a value for ${name || "the variable"}` });
      return;
    }
    const bad = envValueError(typed);
    if (bad !== "") {
      this.patchForm({ error: bad });
      return;
    }
    if (field && f.secret) field.value = "";
    const error = await this.send(f.mode === "add" ? "nsb-env-add" : "nsb-env-edit", { name, value: keep ? null : typed, secret: f.secret });
    if (error === "") this.editing = false;
    else this.patchForm({ error });
  }

  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter" || (e.currentTarget as NsbTextField).multiline) return;
    e.preventDefault();
    void this.submitForm();
  }

  // ── Delete ──────────────────────────────────────────────────────────

  private askDelete(name: string): void {
    if (!this.confirmDeletes) {
      void this.sendAndNotify("nsb-env-delete", { name }, `Could not delete ${name}`);
      return;
    }
    this.deleting = name;
    this.asking = true;
  }

  private async deleteClosed(value: string): Promise<void> {
    this.asking = false;
    if (value === "confirm") await this.sendAndNotify("nsb-env-delete", { name: this.deleting }, `Could not delete ${this.deleting}`);
  }

  // ── Recreate ────────────────────────────────────────────────────────

  private async recreateClosed(value: string): Promise<void> {
    this.askingRecreate = false;
    if (value === "confirm") await this.sendAndNotify("nsb-env-recreate", {}, "Could not recreate the sandbox");
  }

  // ── Import ──────────────────────────────────────────────────────────

  /**
   * Show `preview` (from `env_import_preview`) for review: every new row is
   * saved by default, a row whose name exists is kept unless set to
   * Replace; Secret starts as the app suggests.
   */
  showImport(preview: EnvImportPreview): void {
    this.preview = preview;
    this.choices = Object.fromEntries(preview.rows.map((r) => [r.name, { save: !r.exists, secret: r.secret }]));
    this.importError = "";
    this.importing = true;
  }

  private choose(name: string, p: Partial<Choice>): void {
    const was = this.choices[name] ?? { save: false, secret: false };
    this.choices = { ...this.choices, [name]: { ...was, ...p } };
  }

  /** The rows the preview will save. */
  picks(): EnvImportPick[] {
    return (this.preview?.rows ?? []).filter((r) => this.choices[r.name]?.save).map((r) => ({ name: r.name, secret: this.choices[r.name]?.secret ?? r.secret }));
  }

  private async saveImport(): Promise<void> {
    const pv = this.preview;
    if (!pv || this.busy) return;
    const picks = this.picks();
    if (picks.length === 0) {
      this.importError = "Choose at least one variable to save";
      return;
    }
    const error = await this.send("nsb-env-import", { path: pv.path, picks });
    if (error === "") this.importing = false;
    else this.importError = error;
  }

  // ── Render ──────────────────────────────────────────────────────────

  private renderValue(r: EnvRow) {
    return renderEnvValue(r, this.store);
  }

  private renderOwn() {
    if (this.own.length === 0) return html`<div class="empty">No variables yet.</div>`;
    return html`<table aria-label="Variables">
      <thead>
        <tr><th class="name">Name</th><th>Value</th><th class="acts"></th></tr>
      </thead>
      <tbody>
        ${this.own.map(
          (r) => html`<tr>
            <td class="mono" title=${r.name}>${r.name}</td>
            <td>${this.renderValue(r)}</td>
            <td class="acts">
              <div class="acts-in">
                <nsb-button size="sm" variant="outline" label="Edit ${r.name}" @click=${() => this.openEdit(r)}>Edit</nsb-button>
                <nsb-button size="sm" variant="danger" label="Delete ${r.name}" @click=${() => this.askDelete(r.name)}>Delete</nsb-button>
              </div>
            </td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  private renderInherited() {
    if (this.inherited.length === 0) return nothing;
    const over = overridden(this.inherited, this.own);
    const n = this.inherited.length;
    return html`<div class="inh">
      <nsb-button size="sm" variant="ghost" aria-expanded=${this.showInherited ? "true" : "false"} @click=${() => (this.showInherited = !this.showInherited)}
        >${barIcon(this.showInherited ? "chevUp" : "chev", "i")}Inherited (${n})</nsb-button
      >
      ${this.showInherited
        ? html`<table aria-label="Inherited variables">
            <thead>
              <tr><th class="name">Name</th><th>Value</th><th class="acts">From</th></tr>
            </thead>
            <tbody>
              ${this.inherited.map(
                (r) => html`<tr>
                  <td class="mono ${over.has(r.name) ? "over" : ""}" title=${over.has(r.name) ? `${r.name} (overridden here)` : r.name}>${r.name}</td>
                  <td>${this.renderValue(r)}</td>
                  <td class="tag">${over.has(r.name) ? "Overridden" : sourceLabel(r)}</td>
                </tr>`
              )}
            </tbody>
          </table>`
        : nothing}
    </div>`;
  }

  private renderForm() {
    const f = this.form;
    const add = f?.mode === "add";
    const nameError = add && f && f.name.trim() !== "" ? envNameError(f.name.trim(), this.names()) : "";
    const secretEdit = f?.mode === "edit" && f.wasSecret;
    // Save stays off while a typed name or plain value is invalid (the field says why).
    const invalid = nameError !== "" || (f !== null && !f.secret && envValueError(f.plain) !== "");
    const valueHelp = f?.secret
      ? `Secret: saved only in the ${this.store}, never shown again${secretEdit ? "; leave blank to keep it" : ""}.`
      : "Saved as plain text with the app's settings.";
    return html`<nsb-dialog class="var-form" heading=${!f ? "" : add ? "Add variable" : `Edit ${f.name}`} .open=${this.editing} @close=${() => this.formClosed()}>
      <div slot="body">
        ${add && f
          ? html`<nsb-row label="Name" help="Letters, digits and _, not starting with a digit">
              <nsb-text-field
                class="name"
                mono
                autofocus
                placeholder="MY_VARIABLE"
                ${fieldRules(RULES.envName(this.names()))}
                .value=${live(f.name)}
                .error=${nameError}
                @input=${(e: CustomEvent<ValueDetail>) => this.patchForm({ name: e.detail.value, error: "" })}
                @keydown=${(e: KeyboardEvent) => this.enter(e)}
              ></nsb-text-field>
            </nsb-row>`
          : nothing}
        <nsb-row label="Value" help=${valueHelp}>
          <nsb-text-field
            class="value"
            mono
            type=${f?.secret ? "password" : "text"}
            label=${f ? `Value for ${add ? "the new variable" : f.name}` : "Value"}
            placeholder=${secretEdit && f?.secret ? "Unchanged" : "Value"}
            autocomplete="off"
            ?autofocus=${!add}
            ${fieldRules(RULES.envValue)}
            .value=${live(f && !f.secret ? f.plain : "")}
            @input=${(e: CustomEvent<ValueDetail>) => f && !f.secret && this.patchForm({ plain: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Secret" help="Keep the value in the ${this.store} and never show it">
          <nsb-switch
            .checked=${live(f?.secret ?? false)}
            @change=${(e: Event) => {
              const on = (e.currentTarget as NsbSwitch).checked;
              // Keep what was typed when the field changes type.
              const typed = this.valueField()?.value ?? "";
              this.patchForm({ secret: on, plain: on ? "" : typed, error: "" });
            }}
          ></nsb-switch>
        </nsb-row>
        ${f?.error ? html`<div class="notice in-form" role="alert">${f.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || invalid} @click=${() => void this.submitForm()}>${add ? "Add variable" : "Save"}</nsb-button>
    </nsb-dialog>`;
  }

  private renderImport() {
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
                ${pv.rows.map((r) => {
                  const c = this.choices[r.name] ?? { save: false, secret: r.secret };
                  return html`<tr>
                    <td class="mono" title=${r.name}>${r.name}</td>
                    <td>${r.value === null || c.secret ? html`<span class="secret">${barIcon("lock")}${SECRET_MASK}</span>` : html`<span class="mono" title=${r.value}>${r.value}</span>`}</td>
                    <td><nsb-checkbox label="${r.name} is secret" .checked=${live(c.secret)} @change=${(e: Event) => this.choose(r.name, { secret: (e.currentTarget as NsbCheckbox).checked })}></nsb-checkbox></td>
                    <td>
                      ${r.exists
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
                })}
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
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || count === 0} @click=${() => void this.saveImport()}>${count === 1 ? "Save 1 variable" : `Save ${count} variables`}</nsb-button>
    </nsb-dialog>`;
  }

  render() {
    if (this.dialogsOnly) return html`${this.renderForm()} ${this.renderImport()}`;
    const n = this.own.length;
    return html`<div class="bar">
        <span class="count muted">${n === 0 ? "" : n === 1 ? "1 variable" : `${n} variables`}</span>
        <slot name="actions"></slot>
        ${this.fileLabel ? html`<nsb-button size="sm" variant="outline" @click=${() => this.dispatchEvent(new CustomEvent("nsb-env-load-file", { bubbles: true, composed: true }))}>${this.fileLabel}</nsb-button>` : nothing}
        <nsb-button size="sm" variant="outline" @click=${() => this.openAdd()}>Add variable</nsb-button>
      </div>
      ${this.pending
        ? html`<div class="pending" role="status">
            ${barIcon("dot", "i")}<span>${APPLIES_ON_RECREATE}</span>
            ${this.recreate
              ? html`<nsb-button
                  size="sm"
                  variant="tonal"
                  ?loading=${this.busy}
                  ?disabled=${this.recreateBlocked !== ""}
                  title=${this.recreateBlocked || nothing}
                  @click=${() => (this.askingRecreate = true)}
                  >Apply and recreate</nsb-button
                >`
              : nothing}
          </div>
          ${this.recreate && this.recreateBlocked !== "" ? html`<div class="blocked muted">${this.recreateBlocked}</div>` : nothing}`
        : nothing}
      ${this.renderOwn()}
      ${this.envFile
        ? html`<div class="file">
            <span class="muted">Env file</span><span class="mono" title=${this.envFile}>${this.envFile}</span>
            <nsb-button size="sm" variant="outline" label="Remove the env file" @click=${() => this.dispatchEvent(new CustomEvent("nsb-env-file-clear", { bubbles: true, composed: true }))}>Remove</nsb-button>
          </div>`
        : nothing}
      ${this.renderInherited()} ${this.renderForm()} ${this.renderImport()}
      <nsb-dialog class="confirm" heading="Delete ${this.deleting}?" tone="danger" .open=${this.asking} @close=${(e: CustomEvent<{ value: string }>) => void this.deleteClosed(e.detail.value)}>
        Removes ${this.deleting} and, for a secret, its value in the ${this.store}.
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant="danger" solid data-close="confirm">Delete</nsb-button>
      </nsb-dialog>
      <nsb-dialog class="recreate" heading=${RECREATE_TITLE} .open=${this.askingRecreate} @close=${(e: CustomEvent<{ value: string }>) => void this.recreateClosed(e.detail.value)}>
        ${RECREATE_BODY}
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="confirm">Apply and recreate</nsb-button>
      </nsb-dialog>`;
  }
}

customElements.define("nsb-env-editor", NsbEnvEditor);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-env-editor": NsbEnvEditor;
  }
}
