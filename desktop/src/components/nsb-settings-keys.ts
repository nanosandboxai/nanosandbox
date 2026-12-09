import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { toApiError } from "../ipc/client";
import type { KeySource } from "../ipc/bindings/KeySource";
import type { ProviderKeyRow } from "../ipc/bindings/ProviderKeyRow";
import type { ProviderKeys } from "../ipc/bindings/ProviderKeys";
import type { Settings } from "../ipc/bindings/Settings";
import { providerKeyRemove, providerKeySave, providerKeySet, providerKeys } from "../ipc/settings";
import { highlight, isHit } from "../settings-search";
import { defaultSettings, patchSettings } from "../settings";
import { confirmStyles, renderConfirm, type Confirm } from "./confirm";
import { cardTitle, settingRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

/** The Source chip per source (Variant A's colours). */
export const SOURCE_CHIP: Record<KeySource, { label: string; cls: string; dot: string }> = {
  Keychain: { label: "Keychain", cls: "ok", dot: "●" },
  Environment: { label: "Environment", cls: "v", dot: "●" },
  LoginShell: { label: "Login shell", cls: "v", dot: "●" },
  Missing: { label: "Missing", cls: "e", dot: "○" }
};

/** The resolution order agent creation uses (keys.rs, new_agent.rs). */
export const RESOLUTION_ORDER = "sandbox env-file → app env → login shell → Keychain";

/**
 * Settings → Provider keys: every provider key the catalog knows, who uses it
 * and where its value comes from — names and sources only, the page never
 * sees a value. Set… / Replace… take a value in a password field (cleared
 * once sent) and store it in the OS keychain; Save to Keychain… copies the
 * value the app already sees; Remove asks first. The Environment card holds
 * the login-shell import (off by default).
 */
export class NsbSettingsKeys extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    data: { state: true },
    editing: { state: true },
    busy: { state: true },
    error: { state: true },
    note: { state: true },
    confirm: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  data: ProviderKeys | null = null;
  /** The key whose value field is open (Set… / Replace…). */
  editing: string | null = null;
  busy = false;
  error: string | null = null;
  note: string | null = null;
  confirm: Confirm | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    confirmStyles,
    css`
      :host {
        position: relative;
      }
      td.acts {
        text-align: right;
      }
      tr.hit td {
        background: rgba(var(--accent-rgb), 0.05);
      }
      .setval {
        display: flex;
        gap: 6px;
        justify-content: flex-end;
      }
      .setval input {
        width: 240px;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  async load(): Promise<void> {
    try {
      this.data = await providerKeys();
      this.error = null;
    } catch (err) {
      this.error = toApiError(err).message;
    }
  }

  private async run(what: () => Promise<ProviderKeys>, done: string): Promise<void> {
    this.busy = true;
    try {
      this.data = await what();
      this.error = null;
      this.note = done;
    } catch (err) {
      this.error = toApiError(err).message;
      this.note = null;
    } finally {
      this.busy = false;
    }
  }

  /** Send the typed value once and clear the field, whatever happens. */
  private async submit(key: string, input: HTMLInputElement): Promise<void> {
    const value = input.value;
    input.value = "";
    if (value.trim() === "") {
      this.error = `Type a value for ${key}`;
      return;
    }
    await this.run(() => providerKeySet(key, value), `${key} saved to the ${this.store()}`);
    if (this.error === null) this.editing = null;
  }

  private store(): string {
    return this.data?.store ?? "keychain";
  }

  private askRemove(key: string): void {
    this.confirm = {
      title: `Remove ${key}?`,
      body: `Deletes ${key} from the ${this.store()}. New sandboxes then take it from the next source, if any.`,
      label: "Remove",
      run: () => this.run(() => providerKeyRemove(key), `${key} removed from the ${this.store()}`)
    };
  }

  private askSave(row: ProviderKeyRow): void {
    const from = row.source === "LoginShell" ? "the login shell" : "the app's environment";
    this.confirm = {
      title: `Save ${row.key} to the ${this.store()}?`,
      body: `Copies the value from ${from} into the ${this.store()}, so new sandboxes keep it when the app is opened from the Dock. The value is not shown.`,
      label: "Save",
      run: () => this.run(() => providerKeySave(row.key), `${row.key} saved to the ${this.store()}`)
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (c) await c.run();
  }

  private async toggleImport(): Promise<void> {
    const on = !this.settings.keys.import_login_shell;
    try {
      await patchSettings({ keys: { import_login_shell: on } });
      this.error = null;
      this.note = on ? "Importing provider keys from your login shell…" : "Login-shell import turned off";
      // The import runs in the background; show its result when it lands.
      setTimeout(() => void this.load(), on ? 3500 : 0);
    } catch (err) {
      this.error = toApiError(err).message;
    }
  }

  private renderActions(row: ProviderKeyRow) {
    const k = row.key;
    if (this.editing === k) {
      return html`<form class="setval" @submit=${(e: Event) => {
        e.preventDefault();
        const input = (e.currentTarget as HTMLFormElement).querySelector("input");
        if (input) void this.submit(k, input);
      }}>
        <input class="field mono" type="password" aria-label="Value for ${k}" placeholder="value" autocomplete="off" autofocus />
        <button class="btn sm primary" type="submit" ?disabled=${this.busy}>Save</button>
        <button class="btn sm ghost" type="button" @click=${() => (this.editing = null)}>Cancel</button>
      </form>`;
    }
    const set = (label: string, ghost: boolean) =>
      html`<button class="btn sm ${ghost ? "ghost" : ""}" aria-label="${label} ${k}" @click=${() => (this.editing = k)}>${label}</button>`;
    const remove = html`<button class="btn sm ghost danger" aria-label="Remove ${k}" @click=${() => this.askRemove(k)}>Remove</button>`;
    switch (row.source) {
      case "Keychain":
        return html`${set("Replace…", true)} ${remove}`;
      case "Environment":
      case "LoginShell":
        return row.in_keychain
          ? html`${set("Replace…", true)} ${remove}`
          : html`<button class="btn sm ghost" aria-label="Save ${k} to Keychain" @click=${() => this.askSave(row)}>Save to Keychain…</button>`;
      case "Missing":
        return set("Set…", false);
    }
  }

  private renderKeys(d: ProviderKeys) {
    const q = this.query;
    const filter = isHit("keys", "Keys", q) ? "" : q.trim().toUpperCase();
    return html`<section class="card" aria-label="Keys">
      ${cardTitle("keys", "Keys", q)}
      <p class="hint">Status shows where each key comes from. New sandboxes use the first source found.</p>
      <table>
        <thead>
          <tr><th>Key</th><th>Used by</th><th>Source</th><th></th></tr>
        </thead>
        <tbody>
          ${d.rows.map((r) => {
            const chip = SOURCE_CHIP[r.source];
            const hit = filter !== "" && r.key.includes(filter);
            return html`<tr class=${hit ? "hit" : ""}>
              <td class="mono">${highlight(r.key, hit ? filter : "")}</td>
              <td>${r.used_by.join(", ")}</td>
              <td><span class="chip ${chip.cls}">${chip.dot} ${chip.label}</span></td>
              <td class="acts">${this.renderActions(r)}</td>
            </tr>`;
          })}
        </tbody>
      </table>
    </section>`;
  }

  private renderEnvironment(d: ProviderKeys) {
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
    return html`<section class="card" aria-label="Environment">
      ${cardTitle("keys", "Environment", q)}
      <p class="hint">Apps opened from the Dock don't see your shell's variables.</p>
      ${settingRow(
        "keys",
        "Import from login shell",
        q,
        html`<button class="tog ${on ? "on" : ""}" role="switch" aria-checked=${on ? "true" : "false"} aria-label="Import from login shell" @click=${() => void this.toggleImport()}></button>`,
        {
          help: html`<div>Runs <span class="mono">$SHELL -l -c 'env -0'</span> once at launch (3 s timeout) · known key names only</div>
            ${status ?? nothing}`
        }
      )}
      ${settingRow("keys", "Resolution order", q, html`<span class="mono">${RESOLUTION_ORDER}</span>`)}
    </section>`;
  }

  render() {
    const d = this.data;
    return html`<div>
        <h2 class="h2">Provider keys</h2>
        <div class="sub">Keys agents use to reach model providers. Stored in your ${d?.store ?? "OS keychain"} — never shown again, never written to disk by the app.</div>
      </div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.note ? html`<div class="note" role="status">${this.note}</div>` : nothing}
      ${d ? html`${this.renderKeys(d)} ${this.renderEnvironment(d)}` : nothing}
      ${renderConfirm(this.confirm, () => (this.confirm = null), () => void this.confirmed())}`;
  }
}

customElements.define("nsb-settings-keys", NsbSettingsKeys);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-keys": NsbSettingsKeys;
  }
}
