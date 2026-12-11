import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { RESOLUTION_ORDER } from "../env-vars";
import type { AppEnv } from "../ipc/bindings/AppEnv";
import type { Settings } from "../ipc/bindings/Settings";
import { envImportApply, envImportPreview, envVarDelete, envVarSet, envVarsGet } from "../ipc/env";
import { defaultSettings, patchSettings } from "../settings";
import "@nanosandbox/ui/card";
import "@nanosandbox/ui/section";
import "@nanosandbox/ui/switch";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import "./nsb-env-editor";
import { pickEnvFile, type EnvChangeDetail, type EnvDeleteDetail, type EnvImportDetail, type NsbEnvEditor } from "./nsb-env-editor";
import { cardHeading, cardHit, findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

/**
 * Settings → Environment: the app-wide variables every new sandbox starts
 * with (`nsb-env-editor`: Name / Value, a secret shown masked with a lock,
 * Edit, Delete; Add variable; Import .env file → a preview with keep /
 * replace per existing name), then where values come from: the login-shell
 * import (moved here from Provider keys) and the resolution order. Values
 * of secrets go to the OS keychain and never come back.
 */
export class NsbSettingsEnv extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    data: { state: true },
    error: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  data: AppEnv | null = null;
  error: string | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      nsb-env-editor {
        display: block;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  async load(): Promise<void> {
    try {
      this.data = await envVarsGet();
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private store(): string {
    return this.data?.store ?? "keychain";
  }

  /** Run `work` for an editor event; notify success; a failure stays in the editor's dialog. */
  private respond(e: CustomEvent<{ respondWith(p: Promise<unknown>): void }>, work: () => Promise<AppEnv>, done: string): void {
    e.detail.respondWith(
      work().then(
        (d) => {
          this.data = d;
          notify({ tone: "success", title: done, source: "settings-env" });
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

  private onDelete(e: CustomEvent<EnvDeleteDetail>): void {
    const { name } = e.detail;
    e.detail.respondWith(
      envVarDelete(name).then(
        (d) => {
          this.data = d;
          notify({ tone: "success", title: `${name} deleted`, source: "settings-env" });
        },
        (err: unknown) => notifyError(`Could not delete ${name}`, err, { source: "settings-env" })
      )
    );
  }

  private async onLoadFile(): Promise<void> {
    try {
      const path = await pickEnvFile("Import .env file");
      if (!path) return;
      const preview = await envImportPreview(path);
      this.renderRoot.querySelector<NsbEnvEditor>("nsb-env-editor")?.showImport(preview);
    } catch (err) {
      notifyError("Could not read the .env file", err, { source: "settings-env" });
    }
  }

  private onImport(e: CustomEvent<EnvImportDetail>): void {
    const { path, picks } = e.detail;
    const n = picks.length;
    this.respond(e, () => envImportApply(path, picks), n === 1 ? "Imported 1 variable" : `Imported ${n} variables`);
  }

  private async toggleImport(): Promise<void> {
    const on = !this.settings.keys.import_login_shell;
    try {
      await patchSettings({ keys: { import_login_shell: on } });
      // The switch shows its own state; turning it on starts work in the background, so say so.
      if (on) notify({ tone: "info", title: "Importing provider keys from your login shell", detail: "The result shows under Import from login shell.", source: "settings-env" });
      // The import runs in the background; show its result when it lands.
      setTimeout(() => void this.load(), on ? 3500 : 0);
    } catch (err) {
      notifyError("Could not change the login-shell import", err, { source: "settings-env" });
      // The switch flipped itself: put it back on the saved state.
      const sw = this.renderRoot.querySelector<NsbSwitch>('nsb-card[aria-label="Where values come from"] nsb-switch');
      if (sw) sw.checked = this.settings.keys.import_login_shell;
    }
  }

  private renderVariables(d: AppEnv) {
    return html`<nsb-card role="region" aria-label="Variables" heading="Variables" hint="Passed to every new sandbox. A sandbox's env file and its own variables override them." class=${cardHit("env", "Variables", this.query)} data-setting="Variables">
      ${cardHeading("env", "Variables", this.query)}
      <nsb-env-editor
        .own=${d.vars}
        .store=${d.store}
        file-label="Import .env file"
        @nsb-env-add=${(e: CustomEvent<EnvChangeDetail>) => this.onAdd(e)}
        @nsb-env-edit=${(e: CustomEvent<EnvChangeDetail>) => this.onEdit(e)}
        @nsb-env-delete=${(e: CustomEvent<EnvDeleteDetail>) => this.onDelete(e)}
        @nsb-env-load-file=${() => void this.onLoadFile()}
        @nsb-env-import=${(e: CustomEvent<EnvImportDetail>) => this.onImport(e)}
      ></nsb-env-editor>
    </nsb-card>`;
  }

  private renderSources(d: AppEnv) {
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
      aria-label="Where values come from"
      heading="Where values come from"
      hint="Apps opened from the Dock don't see your shell's variables."
      class=${cardHit("env", "Where values come from", q)}
      data-setting="Where values come from"
    >
      ${cardHeading("env", "Where values come from", q)}
      ${findRow(
        "env",
        "Import from login shell",
        q,
        html`<nsb-switch .checked=${live(on)} @change=${() => void this.toggleImport()}></nsb-switch>`,
        html`<div>Runs <span class="mono">$SHELL -l -c 'env -0'</span> once at launch (3 s timeout) · known key names only</div>
          ${status ?? nothing}`
      )}
      ${findRow("env", "Resolution order", q, html`<span class="mono">${RESOLUTION_ORDER}</span>`, "Later wins")}
    </nsb-card>`;
  }

  render() {
    const d = this.data;
    return html`<nsb-section
      heading="Environment"
      sub="Variables every new sandbox starts with. Secret values are stored in your ${d?.store ?? "OS keychain"} — never shown again, never written to disk by the app."
    >
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${d ? html`${this.renderVariables(d)} ${this.renderSources(d)}` : nothing}
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-env", NsbSettingsEnv);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-env": NsbSettingsEnv;
  }
}
