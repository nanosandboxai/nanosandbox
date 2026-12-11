import { LitElement, css, html } from "lit";
import { notify } from "../notices";
import { notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import type { SandboxEnv } from "../ipc/bindings/SandboxEnv";
import { envImportPreview, sandboxEnvDelete, sandboxEnvFileSet, sandboxEnvImportApply, sandboxEnvSet, sandboxRecreate } from "../ipc/env";
import "./nsb-env-editor";
import { pickEnvFile, type EnvChangeDetail, type EnvDeleteDetail, type EnvImportDetail, type NsbEnvEditor } from "./nsb-env-editor";

/** Detail of `nsb-env-changed`: the sandbox's environment after a save. */
export type EnvChangedDetail = SandboxEnv;

/** Detail of `nsb-recreated`: the pane the sandbox was created again in. */
export interface RecreatedDetail {
  sandbox: string;
  paneId: number;
}

/**
 * The sandbox panel's Env sheet content: `nsb-env-editor` on one sandbox's
 * variables (its own editable; the app-wide and env-file ones it inherits
 * read-only), saved through the per-sandbox IPC (`sandbox_env_*`). A saved
 * change applies when the sandbox is recreated: the editor then shows
 * "Saved. Applies when you recreate the sandbox." with **Apply and
 * recreate** (`sandbox_recreate`, confirmed first). Fires
 * `nsb-env-changed` (detail: the new SandboxEnv) after every save and
 * `nsb-recreated` after a recreate; outcomes are notifications, a failed
 * save stays in the editor's dialog.
 */
export class NsbPanelEnv extends LitElement {
  static properties = {
    sandbox: {},
    env: { attribute: false },
    store: {}
  };

  sandbox = "";
  env: SandboxEnv | null = null;
  /** Where secret values go ("encrypted secret store"). */
  store = "encrypted secret store";

  static styles = [
    boxSizing,
    css`
      :host {
        display: block;
      }
    `
  ];

  private changed(env: SandboxEnv): void {
    this.env = env;
    this.dispatchEvent(new CustomEvent<EnvChangedDetail>("nsb-env-changed", { detail: env, bubbles: true, composed: true }));
  }

  /** Run `work` for an editor event; notify `done`; a failure stays in the editor's dialog. */
  private respond(e: CustomEvent<{ respondWith(p: Promise<unknown>): void }>, work: () => Promise<SandboxEnv>, done: string): void {
    e.detail.respondWith(
      work().then((env) => {
        this.changed(env);
        notify({ tone: "success", title: done, source: "sandbox-panel" });
      })
    );
  }

  private onAdd(e: CustomEvent<EnvChangeDetail>): void {
    const { name, value, secret } = e.detail;
    this.respond(e, () => sandboxEnvSet(this.sandbox, { name, value, secret }), secret ? `${name} added; its value is in the ${this.store}` : `${name} added`);
  }

  private onEdit(e: CustomEvent<EnvChangeDetail>): void {
    const { name, value, secret } = e.detail;
    this.respond(e, () => sandboxEnvSet(this.sandbox, { name, value, secret }), `${name} saved`);
  }

  private onDelete(e: CustomEvent<EnvDeleteDetail>): void {
    const { name } = e.detail;
    this.respond(e, () => sandboxEnvDelete(this.sandbox, name), `${name} deleted`);
  }

  private async onLoadFile(): Promise<void> {
    try {
      const path = await pickEnvFile("Import .env file");
      if (!path) return;
      const preview = await envImportPreview(path, this.sandbox);
      this.renderRoot.querySelector<NsbEnvEditor>("nsb-env-editor")?.showImport(preview);
    } catch (err) {
      notifyError("Could not read the .env file", err, { source: "sandbox-panel" });
    }
  }

  private onImport(e: CustomEvent<EnvImportDetail>): void {
    const { path, picks } = e.detail;
    const n = picks.length;
    this.respond(e, () => sandboxEnvImportApply(this.sandbox, path, picks), n === 1 ? "Imported 1 variable" : `Imported ${n} variables`);
  }

  private async onFileClear(): Promise<void> {
    try {
      this.changed(await sandboxEnvFileSet(this.sandbox, null));
      notify({ tone: "success", title: `Env file removed from ${this.sandbox}`, source: "sandbox-panel" });
    } catch (err) {
      notifyError("Could not remove the env file", err, { source: "sandbox-panel" });
    }
  }

  private onRecreate(e: CustomEvent<{ respondWith(p: Promise<unknown>): void }>): void {
    const sandbox = this.sandbox;
    e.detail.respondWith(
      sandboxRecreate(sandbox).then((paneId) => {
        notify({ tone: "success", title: `Recreating ${sandbox} with its variables`, source: "sandbox-panel" });
        this.dispatchEvent(new CustomEvent<RecreatedDetail>("nsb-recreated", { detail: { sandbox, paneId }, bubbles: true, composed: true }));
      })
    );
  }

  render() {
    const env = this.env;
    return html`<nsb-env-editor
      .own=${env?.own ?? []}
      .inherited=${env?.inherited ?? []}
      .envFile=${env?.env_file ?? null}
      .pending=${env?.pending ?? false}
      .store=${this.store}
      recreate
      recreate-blocked=${env?.recreate_blocked ?? ""}
      file-label="Import .env file"
      @nsb-env-add=${(e: CustomEvent<EnvChangeDetail>) => this.onAdd(e)}
      @nsb-env-edit=${(e: CustomEvent<EnvChangeDetail>) => this.onEdit(e)}
      @nsb-env-delete=${(e: CustomEvent<EnvDeleteDetail>) => this.onDelete(e)}
      @nsb-env-load-file=${() => void this.onLoadFile()}
      @nsb-env-import=${(e: CustomEvent<EnvImportDetail>) => this.onImport(e)}
      @nsb-env-file-clear=${() => void this.onFileClear()}
      @nsb-env-recreate=${(e: CustomEvent<{ respondWith(p: Promise<unknown>): void }>) => this.onRecreate(e)}
    ></nsb-env-editor>`;
  }
}

customElements.define("nsb-panel-env", NsbPanelEnv);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-panel-env": NsbPanelEnv;
  }
}
