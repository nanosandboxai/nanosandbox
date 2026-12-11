import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules } from "../validation";
import { RESERVED_NAMES, isReserved } from "../env-vars";

import type { CatalogKey } from "../ipc/bindings/CatalogKey";
import type { KeySource } from "../ipc/bindings/KeySource";
import type { ProviderKeyRow } from "../ipc/bindings/ProviderKeyRow";
import type { ProviderKeys } from "../ipc/bindings/ProviderKeys";
import type { SecretStoreStatus } from "../ipc/bindings/SecretStoreStatus";
import type { Settings } from "../ipc/bindings/Settings";
import {
  keyAdd,
  keyDelete,
  providerKeyRemove,
  providerKeySave,
  providerKeySet,
  providerKeys,
  secretStoreImportKeychain,
  secretStoreReset,
  secretStoreStatus
} from "../ipc/settings";
import { highlight, isHit } from "../settings-search";
import { defaultSettings, patchSettings } from "../settings";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/combobox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import "@nanosandbox/ui/tooltip";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { ChipSource } from "@nanosandbox/ui/chip";
import type { ComboboxOption } from "@nanosandbox/ui/combobox";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { Confirm } from "./confirm-dialog";
import { cardHeading, cardHit, findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";
import { IMPORTING_TEXT, watchKeychainImport } from "../keychain-import";

/** The kit's credential-source chip per source (Variant A's colours, mark and label). */
export const SOURCE_CHIP: Record<KeySource, ChipSource> = {
  Stored: "stored",
  Environment: "environment",
  LoginShell: "login-shell",
  Missing: "missing"
};

/** A confirm of this page: Remove / Delete / Reset are destructive (danger), Save is not. */
interface KeyConfirm extends Confirm {
  danger: boolean;
}

/** Why a row from the environment or the login shell has no Remove. */
export const SHELL_KEY_TIP = "Unset it in your shell to remove it";

/** A name a non-catalog key may take (keys.rs `check_added_name`). */
export const KEY_NAME_RULE = /^[A-Z_][A-Z0-9_]{1,63}$/;
/** Names reserved for the sandbox or the runtime; `*` = the prefix (keys.rs `RESERVED_NAMES`). */
export const RESERVED_KEY_NAMES = RESERVED_NAMES;

/**
 * Why `name` cannot be added ("" when it can): a listed key is set from its
 * row instead; a catalog key always passes; any other name follows
 * {@link KEY_NAME_RULE} and is not reserved (the app's `key_add` checks the same).
 */
export function keyNameError(name: string, data: Pick<ProviderKeys, "rows" | "catalog">): string {
  if (name === "") return "Type a key name";
  if (data.rows.some((r) => r.key === name)) return `${name} is already in the list; use its Set key or Edit`;
  if (data.catalog.some((c) => c.key === name)) return "";
  if (!KEY_NAME_RULE.test(name)) return "Use 2–64 capital letters, digits and _, not starting with a digit";
  return isReserved(name) ? `${name} is reserved for the sandbox or the runtime` : "";
}

/** The Add key / Set key / Edit dialog. */
interface KeyForm {
  /** Add a key, or set a listed key's value. */
  mode: "add" | "set";
  /** The listed key (set) or the typed name (add). */
  name: string;
  /** Set: the dialog's verb ("Set key" / "Edit"). */
  verb: string;
  /** Add, a custom key: pass it to every agent. */
  all: boolean;
  /** Add, a custom key: the chosen agents. */
  chosen: string[];
  error: string;
}

/**
 * Settings → Provider keys: the common keys, every other catalog key that has
 * a value and the keys the user added — who uses each and where its value
 * comes from; names and sources only, the page never sees a value. Add key,
 * Set key and Edit open a dialog with a password field (cleared once sent,
 * never logged) that stores the value in the app's encrypted secret store;
 * Save copies the value the app already sees; Remove (the stored value) and
 * Delete (an added key: value and row) ask first (`nsb-dialog`, danger).
 * The Secret store card says what the store protects, resets it (danger)
 * and retries the one-time import from the Keychain; a store that cannot
 * be read is a page notice with its reason and Reset.
 * The From your login shell card holds the login-shell import (provider
 * key names only, once at launch; its result under the label). The app-wide
 * environment variables are on the Environment page.
 */
export class NsbSettingsKeys extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    data: { state: true },
    vault: { state: true },
    form: { state: true },
    editing: { state: true },
    busy: { state: true },
    error: { state: true },
    confirm: { state: true },
    asking: { state: true },
    importing: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  data: ProviderKeys | null = null;
  /** The secret store's state (paths, problem, last Keychain import). */
  vault: SecretStoreStatus | null = null;
  /** The launch Keychain import still runs: saved keys may not show yet. */
  importing = false;
  private stopWatch: (() => void) | null = null;
  /** The last key form opened (kept while its dialog fades out). */
  form: KeyForm | null = null;
  /** The key form's dialog is open. */
  editing = false;
  busy = false;
  error: string | null = null;
  /** The last confirm asked (kept while the dialog fades out). */
  confirm: KeyConfirm | null = null;
  /** The confirm dialog is open. */
  asking = false;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      table {
        table-layout: fixed;
      }
      th.key {
        width: 34%;
      }
      th.used {
        width: 26%;
      }
      th.src {
        width: 16%;
      }
      th.acts {
        width: 24%;
      }
      td {
        height: 44px;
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
        align-items: center;
      }
      nsb-chip {
        vertical-align: middle;
      }
      tr.hit td {
        background: rgba(var(--accent-rgb), 0.05);
      }
      .notice.in-form {
        margin-top: 8px;
      }
      .agents {
        display: grid;
        grid-template-columns: repeat(3, minmax(0, 1fr));
        gap: 6px 12px;
        padding: 8px 0;
      }
      nsb-dialog.key-form {
        --dialog-width: 560px;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
    this.stopWatch = watchKeychainImport((importing) => {
      this.importing = importing;
      if (!importing) void this.load();
    });
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.stopWatch?.();
    this.stopWatch = null;
  }

  async load(): Promise<void> {
    try {
      [this.data, this.vault] = await Promise.all([providerKeys(), secretStoreStatus()]);
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    }
  }

  /** A secret-store action (Reset / Import), then the keys again (their sources changed). */
  private async runStore(what: () => Promise<SecretStoreStatus>, done: string, doing: string): Promise<void> {
    this.busy = true;
    try {
      this.vault = await what();
      this.data = await providerKeys();
      notify({ tone: "success", title: done, source: "settings-keys" });
    } catch (err) {
      notifyError(doing, err, { source: "settings-keys" });
      await this.load();
    } finally {
      this.busy = false;
    }
  }

  private askReset(): void {
    this.ask({
      danger: true,
      title: "Reset the secret store?",
      body: "Deletes the encrypted store and its key file. Every provider key and secret variable saved in the app is gone and shows as Missing; keys from the environment or the login shell stay. This can't be undone.",
      label: "Reset secret store",
      run: () => this.runStore(secretStoreReset, "Secret store reset", "Could not reset the secret store")
    });
  }

  private importKeychain(): Promise<void> {
    return this.runStore(secretStoreImportKeychain, "Imported from the Keychain", "Could not import from the Keychain");
  }

  /** Run a confirmed action and notify its outcome (`doing` titles a failure). Never a key value. */
  private async run(what: () => Promise<ProviderKeys>, done: string, doing: string): Promise<void> {
    this.busy = true;
    try {
      this.data = await what();
      notify({ tone: "success", title: done, source: "settings-keys" });
    } catch (err) {
      notifyError(doing, err, { source: "settings-keys" });
    } finally {
      this.busy = false;
    }
  }

  private store(): string {
    return this.data?.store ?? "secret store";
  }

  private catalogKey(name: string): CatalogKey | undefined {
    return this.data?.catalog.find((c) => c.key === name);
  }

  private openForm(form: Partial<KeyForm> & Pick<KeyForm, "mode">): void {
    this.form = { name: "", verb: "", all: true, chosen: [], error: "", ...form };
    this.editing = true;
  }

  private patchForm(p: Partial<KeyForm>): void {
    if (this.form) this.form = { ...this.form, ...p };
  }

  private valueField(): NsbTextField | null {
    return this.renderRoot.querySelector<NsbTextField>("nsb-dialog.key-form nsb-text-field[type=password]");
  }

  /** The key form closed (Cancel, Esc, or saved): drop the typed value. */
  private formClosed(): void {
    this.editing = false;
    const field = this.valueField();
    if (field) field.value = "";
  }

  /**
   * Send the form once: the typed value is read, cleared from the field and
   * sent; an error stays in the dialog.
   */
  private async submitForm(): Promise<void> {
    const f = this.form;
    const d = this.data;
    if (!f || !d || this.busy) return;
    const field = this.valueField();
    // A value over 32 KiB or with a NUL: the field says why; nothing is sent.
    if (field && !field.reportValidity()) return;
    const value = field?.value ?? "";
    if (field) field.value = "";
    if (f.mode === "set") {
      if (value.trim() === "") {
        this.patchForm({ error: `Type a value for ${f.name}` });
        return;
      }
      await this.send(() => providerKeySet(f.name, value), `${f.name} saved to the ${this.store()}`);
      return;
    }
    const name = f.name.trim();
    const why = keyNameError(name, d);
    if (why !== "") {
      // A bad name is already shown on the field as it is typed.
      this.patchForm({ error: name === "" ? why : "" });
      return;
    }
    if (!this.catalogKey(name) && !f.all && f.chosen.length === 0) {
      this.patchForm({ error: "Choose the agents that get it, or All agents" });
      return;
    }
    const agents = this.catalogKey(name) || f.all ? [] : f.chosen;
    const stored = value.trim() === "" ? "" : ` and its value saved to the ${this.store()}`;
    await this.send(() => keyAdd(name, agents, value.trim() === "" ? null : value), `${name} added${stored}`);
  }

  /** Run the form's call; close on success, keep the error in the dialog otherwise. */
  private async send(what: () => Promise<ProviderKeys>, done: string): Promise<void> {
    this.busy = true;
    try {
      this.data = await what();
      this.editing = false;
      notify({ tone: "success", title: done, source: "settings-keys" });
    } catch (err) {
      this.patchForm({ error: errorText(err) });
      // A half-done add (row saved, value not) shows, and a retry is not "already in the list".
      await this.load();
    } finally {
      this.busy = false;
    }
  }

  private ask(c: KeyConfirm): void {
    this.confirm = c;
    this.asking = true;
  }

  private askRemove(key: string): void {
    this.ask({
      danger: true,
      title: `Remove ${key}?`,
      body: `Deletes ${key} from the ${this.store()}. New sandboxes then take it from the next source, if any.`,
      label: "Remove",
      run: () => this.run(() => providerKeyRemove(key), `${key} removed from the ${this.store()}`, `Could not remove ${key}`)
    });
  }

  private askDelete(key: string): void {
    this.ask({
      danger: true,
      title: `Delete ${key}?`,
      body: `Removes ${key}'s value from the ${this.store()} and the key from this list. New sandboxes no longer get it from the app.`,
      label: "Delete",
      run: () => this.run(() => keyDelete(key), `${key} deleted`, `Could not delete ${key}`)
    });
  }

  private askSave(row: ProviderKeyRow): void {
    const from = row.source === "LoginShell" ? "the login shell" : "the app's environment";
    this.ask({
      danger: false,
      title: `Save ${row.key} to the ${this.store()}?`,
      body: `Copies the value from ${from} into the ${this.store()}, so new sandboxes keep it when the app is opened from the Dock. The value is not shown.`,
      label: "Save",
      run: () => this.run(() => providerKeySave(row.key), `${row.key} saved to the ${this.store()}`, `Could not save ${row.key}`)
    });
  }

  /** The dialog closed: run the confirm when its button closed it. */
  private async closed(value: string): Promise<void> {
    this.asking = false;
    const c = this.confirm;
    if (value === "confirm" && c) await c.run();
  }

  /** Turn the login-shell import on or off (instant; only a failure is notified). */
  private async toggleImport(): Promise<void> {
    const on = !this.settings.keys.import_login_shell;
    try {
      await patchSettings({ keys: { import_login_shell: on } });
      // The switch shows its own state; turning it on starts work in the background, so say so.
      if (on) notify({ tone: "info", title: "Importing provider keys from your login shell", detail: "The result shows under Import from login shell.", source: "settings-keys" });
      // The import runs in the background; show its result (and the keys it found) when it lands.
      setTimeout(() => void this.load(), on ? 3500 : 0);
    } catch (err) {
      notifyError("Could not change the login-shell import", err, { source: "settings-keys" });
      // The switch flipped itself: put it back on the saved state.
      const sw = this.renderRoot.querySelector<NsbSwitch>('nsb-card[aria-label="From your login shell"] nsb-switch');
      if (sw) sw.checked = this.settings.keys.import_login_shell;
    }
  }

  /** The From your login shell card: the import switch and its last result. */
  private renderLoginShell(d: ProviderKeys) {
    const q = this.query;
    const on = this.settings.keys.import_login_shell;
    const ls = d.login_shell;
    const status = !on
      ? null
      : ls.error
        ? html`<span class="notice" role="alert">Import failed: ${ls.error}</span>`
        : ls.ran
          ? html`<span class="muted">Imported at launch: ${ls.imported.length === 0 ? "no provider keys" : ls.imported.join(", ")}</span>`
          : html`<span class="muted">Runs at the next launch.</span>`;
    return html`<nsb-card
      role="region"
      aria-label="From your login shell"
      heading="From your login shell"
      hint="Apps opened from the Dock don't see your shell's variables."
      class=${cardHit("keys", "From your login shell", q)}
      data-setting="From your login shell"
    >
      ${cardHeading("keys", "From your login shell", q)}
      ${findRow(
        "keys",
        "Import from login shell",
        q,
        html`<nsb-switch .checked=${live(on)} @change=${() => void this.toggleImport()}></nsb-switch>`,
        html`<div>Runs <span class="mono">$SHELL -l -c 'env -0'</span> once at launch (3 s timeout) · known key names only</div>
          ${status ?? nothing}`
      )}
    </nsb-card>`;
  }

  /** Fixed right-aligned actions per source; an added row also has Delete. */
  private renderActions(row: ProviderKeyRow) {
    const k = row.key;
    // The sketch's `.btn.sm` / `.btn.sm.ghost` are both bordered: the kit's outline.
    const set = (verb: string) =>
      html`<nsb-button size="sm" variant="outline" label="${verb} ${k}" @click=${() => this.openForm({ mode: "set", name: k, verb })}>${verb}</nsb-button>`;
    const remove = html`<nsb-button size="sm" variant="danger" label="Remove ${k}" @click=${() => this.askRemove(k)}>Remove</nsb-button>`;
    const del = row.added
      ? html`<nsb-button size="sm" variant="danger" label="Delete ${k}" @click=${() => this.askDelete(k)}>Delete</nsb-button>`
      : nothing;
    const main =
      row.source === "Missing"
        ? set("Set key")
        : row.source === "Stored" || row.stored
          ? html`${set("Edit")}${remove}`
          : html`<nsb-tooltip text=${SHELL_KEY_TIP}
              ><nsb-button size="sm" variant="outline" label="Save ${k} to the secret store" @click=${() => this.askSave(row)}>Save</nsb-button></nsb-tooltip
            >`;
    return html`<div class="acts-in">${main}${del}</div>`;
  }

  private usedBy(row: ProviderKeyRow): string {
    return row.added && row.used_by.length === 0 ? "All agents" : row.used_by.join(", ");
  }

  private renderKeys(d: ProviderKeys) {
    const q = this.query;
    const filter = isHit("keys", "Keys", q) ? "" : q.trim().toUpperCase();
    return html`<nsb-card
      role="region"
      aria-label="Keys"
      heading="Keys"
      hint="Common keys, keys with a value, and the keys you added. New sandboxes use the first source found."
      class=${cardHit("keys", "Keys", q)}
      data-setting="Keys"
    >
      ${cardHeading("keys", "Keys", q)}
      <nsb-button slot="actions" size="sm" variant="outline" @click=${() => this.openForm({ mode: "add" })}>Add key</nsb-button>
      <table>
        <thead>
          <tr><th class="key">Key</th><th class="used">Used by</th><th class="src">Source</th><th class="acts"></th></tr>
        </thead>
        <tbody>
          ${d.rows.map((r) => {
            const hit = filter !== "" && r.key.includes(filter);
            const used = this.usedBy(r);
            return html`<tr class=${hit ? "hit" : ""}>
              <td class="mono" title=${r.key}>${highlight(r.key, hit ? filter : "")}</td>
              <td title=${used}>${used}</td>
              <td><nsb-chip source=${SOURCE_CHIP[r.source]}></nsb-chip></td>
              <td class="acts">${this.renderActions(r)}</td>
            </tr>`;
          })}
        </tbody>
      </table>
    </nsb-card>`;
  }

  /** What the last Keychain import did (counts only). */
  private importHelp(v: SecretStoreStatus): string {
    const k = v.keychain;
    if (v.importing) return "Importing from the Keychain…";
    if (!k.ran) return "Copies what earlier versions kept in the Keychain, once";
    if (k.unavailable !== null && k.imported.length === 0 && k.failed.length === 0) return "No keychain on this computer: nothing to import";
    const n = k.imported.length;
    const done = n === 0 ? "Nothing to import" : `Imported ${n} secret${n === 1 ? "" : "s"}`;
    if (k.failed.length === 0 && !k.error) return done;
    return `${k.failed.length} could not be read (${k.error ?? "unknown error"}); imported ${n}`;
  }

  /** The Secret store card: what it protects, Reset, the Keychain import. */
  private renderStore(v: SecretStoreStatus) {
    const q = this.query;
    const where = v.count === null ? v.vault : `${v.vault} · ${v.count} value${v.count === 1 ? "" : "s"}`;
    return html`<nsb-card
      role="region"
      aria-label="Secret store"
      heading="Secret store"
      hint="Protects copies and backups of the store file; not other software running as you."
      class=${cardHit("keys", "Secret store", q)}
      data-setting="Secret store"
    >
      ${cardHeading("keys", "Secret store", q)}
      ${findRow(
        "keys",
        "Encrypted store",
        q,
        html`<nsb-button size="sm" variant="danger" label="Reset secret store" ?disabled=${this.busy} @click=${() => this.askReset()}>Reset secret store</nsb-button>`,
        html`<span class="mono" title=${`Key file: ${v.key_file}`}>${where}</span>`
      )}
      ${findRow(
        "keys",
        "Import from Keychain",
        q,
        html`<nsb-button size="sm" variant="outline" label="Import from Keychain" ?loading=${v.importing} ?disabled=${this.busy || v.importing || v.problem !== null} @click=${() => void this.importKeychain()}
          >Import from Keychain</nsb-button
        >`,
        this.importHelp(v)
      )}
    </nsb-card>`;
  }

  /** Add key's suggestions: the catalog names not yet listed, with the agents that read them. */
  private suggestions(d: ProviderKeys): ComboboxOption[] {
    const listed = new Set(d.rows.map((r) => r.key));
    return d.catalog.filter((c) => !listed.has(c.key)).map((c) => ({ value: c.key, detail: c.used_by.join(", ") }));
  }

  private renderPassTo(d: ProviderKeys, f: KeyForm) {
    const cat = this.catalogKey(f.name.trim());
    if (cat) {
      return html`<nsb-row label="Pass to" help="Agents that accept it">
        <span class="muted">${cat.used_by.join(", ")}</span>
      </nsb-row>`;
    }
    return html`<nsb-row label="Pass to" help="The agents new sandboxes pass it to">
        <nsb-checkbox .checked=${live(f.all)} @change=${(e: Event) => this.patchForm({ all: (e.currentTarget as NsbCheckbox).checked, error: "" })}>All agents</nsb-checkbox>
      </nsb-row>
      ${f.all
        ? nothing
        : html`<div class="agents" role="group" aria-label="Agents">
            ${d.agents.map(
              (a) => html`<nsb-checkbox
                .checked=${live(f.chosen.includes(a))}
                @change=${(e: Event) => {
                  const on = (e.currentTarget as NsbCheckbox).checked;
                  // The current form, not the one this row was drawn with.
                  const was = this.form?.chosen ?? [];
                  const chosen = on ? [...was, a] : was.filter((x) => x !== a);
                  this.patchForm({ chosen: d.agents.filter((x) => chosen.includes(x)), error: "" });
                }}
                >${a}</nsb-checkbox
              >`
            )}
          </div>`}`;
  }

  /** Enter in a field sends the form (the input lives in the field's shadow root). */
  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter") return;
    e.preventDefault();
    void this.submitForm();
  }

  private renderForm(d: ProviderKeys | null) {
    const f = this.form;
    const add = f?.mode === "add";
    const heading = !f ? "" : add ? "Add key" : `${f.verb === "Edit" ? "Edit" : "Set"} ${f.name}`;
    const valueHelp = add
      ? `Optional. Saved in the ${this.store()}; never shown again.`
      : `Saved in the ${this.store()}. The stored value is never shown${f?.verb === "Edit" ? "; saving replaces it" : ""}.`;
    // Validated as typed; an empty name is only flagged when sent.
    const nameError = add && d && f && f.name.trim() !== "" ? keyNameError(f.name.trim(), d) : "";
    return html`<nsb-dialog class="key-form" heading=${heading} .open=${this.editing} @close=${() => this.formClosed()}>
      ${add ? "A provider key agents read from their environment. The name and the agents are saved in settings.json, the value only in the encrypted secret store." : ""}
      <div slot="body">
        ${add && d && f
          ? html`<nsb-row label="Name" help="A known provider key, or your own (capital letters, digits and _)">
                <nsb-combobox
                  mono
                  placeholder="MY_API_KEY"
                  autofocus
                  ${fieldRules({ kind: "env-name", validate: (v) => keyNameError(v.trim(), d) })}
                  .options=${this.suggestions(d)}
                  .value=${live(f.name)}
                  .error=${nameError}
                  @input=${(e: CustomEvent<{ value: string }>) => this.patchForm({ name: e.detail.value.toUpperCase(), error: "" })}
                  @keydown=${(e: KeyboardEvent) => this.enter(e)}
                ></nsb-combobox>
              </nsb-row>`
          : nothing}
        <nsb-row label="Value" help=${valueHelp}>
          <nsb-text-field
            type="password"
            mono
            label=${f ? `Value for ${add ? "the new key" : f.name}` : "Value"}
            placeholder=${add ? "Optional" : "New value"}
            autocomplete="off"
            ?autofocus=${!add}
            ${fieldRules(RULES.secretValue)}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        ${add && d && f ? this.renderPassTo(d, f) : nothing}
        ${f?.error ? html`<div class="notice in-form" role="alert">${f.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || nameError !== ""} @click=${() => void this.submitForm()}>${add ? "Add key" : "Save"}</nsb-button>
    </nsb-dialog>`;
  }

  render() {
    const d = this.data;
    const c = this.confirm;
    return html`<nsb-section
        heading="Provider keys"
        sub="Keys agents use to reach model providers. Stored encrypted by Nanosandbox — never shown again, never written in plain text."
      >
        ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
        ${this.importing ? html`<div class="hint importing" role="status">${IMPORTING_TEXT}</div>` : nothing}
        ${this.vault?.problem
          ? html`<div class="notice" role="alert">
              The secret store can't be read: ${this.vault.problem}. Saved keys show as Missing and nothing can be saved until it is fixed or reset.
            </div>`
          : nothing}
        ${d ? this.renderKeys(d) : nothing}
        ${this.vault ? this.renderStore(this.vault) : nothing}
        ${d ? this.renderLoginShell(d) : nothing}
      </nsb-section>
      ${this.renderForm(d)}
      <nsb-dialog
        class="confirm"
        heading=${c?.title ?? ""}
        tone=${c?.danger ? "danger" : "default"}
        .open=${this.asking}
        @close=${(e: CustomEvent<{ value: string }>) => void this.closed(e.detail.value)}
      >
        ${c?.body ?? ""}
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant=${c?.danger ? "danger" : "filled"} ?solid=${c?.danger ?? false} data-close="confirm">${c?.label ?? ""}</nsb-button>
      </nsb-dialog>`;
  }
}

customElements.define("nsb-settings-keys", NsbSettingsKeys);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-keys": NsbSettingsKeys;
  }
}
