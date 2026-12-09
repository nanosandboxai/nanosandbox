import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { toApiError } from "../ipc/client";
import type { KeySource } from "../ipc/bindings/KeySource";
import type { ProviderKeyRow } from "../ipc/bindings/ProviderKeyRow";
import type { ProviderKeys } from "../ipc/bindings/ProviderKeys";
import type { Settings } from "../ipc/bindings/Settings";
import { providerKeyRemove, providerKeySave, providerKeySet, providerKeys } from "../ipc/settings";
import { highlight, isHit } from "../settings-search";
import { defaultSettings, patchSettings } from "../settings";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { ChipSource } from "@nanosandbox/ui/chip";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { Confirm } from "./confirm";
import { cardHit, findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

/** The kit's credential-source chip per source (Variant A's colours, mark and label). */
export const SOURCE_CHIP: Record<KeySource, ChipSource> = {
  Keychain: "keychain",
  Environment: "environment",
  LoginShell: "login-shell",
  Missing: "missing"
};

/** A confirm of this page: Remove is destructive (danger), Save to Keychain is not. */
interface KeyConfirm extends Confirm {
  danger: boolean;
}

/** The resolution order agent creation uses (keys.rs, new_agent.rs). */
export const RESOLUTION_ORDER = "sandbox env-file → app env → login shell → Keychain";

/**
 * Settings → Provider keys: every provider key the catalog knows, who uses it
 * and where its value comes from — names and sources only, the page never
 * sees a value. Set… / Replace… take a value in a password field (cleared
 * once sent, never logged) and store it in the OS keychain; Save to
 * Keychain… copies the value the app already sees; Remove asks first
 * (`nsb-dialog`, danger). The Environment card holds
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
    confirm: { state: true },
    asking: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  data: ProviderKeys | null = null;
  /** The key whose value field is open (Set… / Replace…). */
  editing: string | null = null;
  busy = false;
  error: string | null = null;
  note: string | null = null;
  /** The last confirm asked (kept while the dialog fades out). */
  confirm: KeyConfirm | null = null;
  /** The confirm dialog is open. */
  asking = false;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      td.acts {
        text-align: right;
      }
      td.acts nsb-button + nsb-button {
        margin-left: 4px;
      }
      tr.hit td {
        background: rgba(var(--accent-rgb), 0.05);
      }
      .setval {
        display: flex;
        gap: 6px;
        justify-content: flex-end;
        align-items: center;
      }
      .setval nsb-text-field {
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
  private async submit(key: string, field: NsbTextField): Promise<void> {
    const value = field.value;
    field.value = "";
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
      run: () => this.run(() => providerKeyRemove(key), `${key} removed from the ${this.store()}`)
    });
  }

  private askSave(row: ProviderKeyRow): void {
    const from = row.source === "LoginShell" ? "the login shell" : "the app's environment";
    this.ask({
      danger: false,
      title: `Save ${row.key} to the ${this.store()}?`,
      body: `Copies the value from ${from} into the ${this.store()}, so new sandboxes keep it when the app is opened from the Dock. The value is not shown.`,
      label: "Save",
      run: () => this.run(() => providerKeySave(row.key), `${row.key} saved to the ${this.store()}`)
    });
  }

  /** The dialog closed: run the confirm when its button closed it. */
  private async closed(value: string): Promise<void> {
    this.asking = false;
    const c = this.confirm;
    if (value === "confirm" && c) await c.run();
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
      // The switch flipped itself: put it back on the saved state, even when
      // this error message is the same as the last one (no re-render then).
      const sw = this.renderRoot.querySelector<NsbSwitch>('nsb-card[aria-label="Environment"] nsb-switch');
      if (sw) sw.checked = this.settings.keys.import_login_shell;
    }
  }

  private renderActions(row: ProviderKeyRow) {
    const k = row.key;
    if (this.editing === k) {
      return html`<form class="setval" @submit=${(e: Event) => {
        e.preventDefault();
        // One save at a time: a second Enter during a slow keychain write is ignored.
        if (this.busy) return;
        const field = (e.currentTarget as HTMLFormElement).querySelector("nsb-text-field");
        if (field) void this.submit(k, field);
      }}>
        <nsb-text-field
          type="password"
          mono
          label="Value for ${k}"
          placeholder="value"
          autocomplete="off"
          autofocus
          @keydown=${(e: KeyboardEvent) => {
            // The field's input lives in its shadow root, so Enter does not submit the form by itself.
            if (e.key !== "Enter") return;
            e.preventDefault();
            if (this.busy) return;
            (e.currentTarget as HTMLElement).closest("form")?.requestSubmit();
          }}
        ></nsb-text-field>
        <nsb-button size="sm" variant="filled" type="submit" ?disabled=${this.busy}>Save</nsb-button>
        <nsb-button size="sm" variant="ghost" @click=${() => (this.editing = null)}>Cancel</nsb-button>
      </form>`;
    }
    // The sketch's `.btn.sm` / `.btn.sm.ghost` are both bordered: the kit's outline.
    const set = (label: string) => html`<nsb-button size="sm" variant="outline" label="${label} ${k}" @click=${() => (this.editing = k)}>${label}</nsb-button>`;
    const remove = html`<nsb-button size="sm" variant="danger" label="Remove ${k}" @click=${() => this.askRemove(k)}>Remove</nsb-button>`;
    switch (row.source) {
      case "Keychain":
        return html`${set("Replace…")}${remove}`;
      case "Environment":
      case "LoginShell":
        return row.in_keychain
          ? html`${set("Replace…")}${remove}`
          : html`<nsb-button size="sm" variant="outline" label="Save ${k} to Keychain" @click=${() => this.askSave(row)}>Save to Keychain…</nsb-button>`;
      case "Missing":
        return set("Set…");
    }
  }

  private renderKeys(d: ProviderKeys) {
    const q = this.query;
    const filter = isHit("keys", "Keys", q) ? "" : q.trim().toUpperCase();
    return html`<nsb-card
      role="region"
      aria-label="Keys"
      heading="Keys"
      hint="Status shows where each key comes from. New sandboxes use the first source found."
      class=${cardHit("keys", "Keys", q)}
      data-setting="Keys"
    >
      <table>
        <thead>
          <tr><th>Key</th><th>Used by</th><th>Source</th><th></th></tr>
        </thead>
        <tbody>
          ${d.rows.map((r) => {
            const hit = filter !== "" && r.key.includes(filter);
            return html`<tr class=${hit ? "hit" : ""}>
              <td class="mono">${highlight(r.key, hit ? filter : "")}</td>
              <td>${r.used_by.join(", ")}</td>
              <td><nsb-chip source=${SOURCE_CHIP[r.source]}></nsb-chip></td>
              <td class="acts">${this.renderActions(r)}</td>
            </tr>`;
          })}
        </tbody>
      </table>
    </nsb-card>`;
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
    return html`<nsb-card
      role="region"
      aria-label="Environment"
      heading="Environment"
      hint="Apps opened from the Dock don't see your shell's variables."
      class=${cardHit("keys", "Environment", q)}
      data-setting="Environment"
    >
      ${findRow(
        "keys",
        "Import from login shell",
        q,
        html`<nsb-switch .checked=${live(on)} @change=${() => void this.toggleImport()}></nsb-switch>`,
        html`<div>Runs <span class="mono">$SHELL -l -c 'env -0'</span> once at launch (3 s timeout) · known key names only</div>
          ${status ?? nothing}`
      )}
      ${findRow("keys", "Resolution order", q, html`<span class="mono">${RESOLUTION_ORDER}</span>`)}
    </nsb-card>`;
  }

  render() {
    const d = this.data;
    const c = this.confirm;
    return html`<nsb-section
        heading="Provider keys"
        sub="Keys agents use to reach model providers. Stored in your ${d?.store ?? "OS keychain"} — never shown again, never written to disk by the app."
      >
        ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
        ${this.note ? html`<div class="note" role="status">${this.note}</div>` : nothing}
        ${d ? html`${this.renderKeys(d)} ${this.renderEnvironment(d)}` : nothing}
      </nsb-section>
      <nsb-dialog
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
