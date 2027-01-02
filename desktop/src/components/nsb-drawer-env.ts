import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { NOT_CREATED_IN_APP, SECRET_MASK } from "../env-vars";
import { sandboxEnvGet } from "../ipc/env";
import type { SandboxEnv } from "../ipc/bindings/SandboxEnv";
import { drawerStyles } from "./drawer.styles";

/**
 * Drawer Env tab: the variables the sandbox uses (`/env`'s list): each
 * Secrets and Environment entry it uses (`sandbox_env_get`, the ticked
 * rows) under the same columns as the picker: Name, Variable, the value (a
 * secret masked, never sent to the page); and its env file. Read-only: the sandbox panel's
 * Env sheet and the Secrets / Environment pages change it. A sandbox the
 * app did not create (`managed: false`) shows a note instead.
 */
export class NsbDrawerEnv extends LitElement {
  static properties = {
    sandbox: {},
    env: { state: true },
    error: { state: true }
  };

  sandbox = "";
  env: SandboxEnv | null = null;
  error: string | null = null;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-height: 0;
    }
    .sub {
      font-size: var(--fs-sm);
      color: var(--text-muted);
    }
    td {
      max-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("sandbox") && changed.get("sandbox") !== undefined && this.isConnected) {
      void this.load();
    }
  }

  async load(): Promise<void> {
    const sandbox = this.sandbox;
    try {
      const env = await sandboxEnvGet(sandbox);
      if (sandbox !== this.sandbox) return;
      this.env = env;
      this.error = null;
    } catch (err) {
      if (sandbox === this.sandbox) this.error = errorText(err);
    }
  }

  render() {
    const used = this.env?.entries.filter((r) => r.ticked) ?? [];
    return html`
      <div>
        <h4>Secrets &amp; variables</h4>
        <div class="sub">What ${this.sandbox} uses from Secrets and Variables · secret values are never shown</div>
      </div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.env && !this.env.managed ? html`<div class="empty" role="note">${NOT_CREATED_IN_APP}</div>` : nothing}
      ${this.env?.managed && used.length === 0 ? html`<div class="empty">${this.sandbox} uses no secrets or variables.</div>` : nothing}
      ${used.length > 0
        ? html`<table>
            <thead><tr><th>Name</th><th>Variable</th><th>Value</th></tr></thead>
            <tbody>
              ${used.map(
                (r) => html`<tr>
                  <td title=${r.name}>${r.name}</td>
                  <td><span class="mono" title=${r.variable}>${r.variable}</span></td>
                  <td class=${r.kind === "secret" ? "muted" : ""}>${r.kind === "secret" ? SECRET_MASK : html`<span class="mono" title=${r.value ?? ""}>${r.value}</span>`}</td>
                </tr>`
              )}
            </tbody>
          </table>`
        : nothing}
      ${this.env?.env_file ? html`<div class="sub">Env file <span class="mono">${this.env.env_file}</span></div>` : nothing}
      ${this.env?.pending ? html`<div class="sub">Saved changes apply when the sandbox is recreated.</div>` : nothing}
    `;
  }
}

customElements.define("nsb-drawer-env", NsbDrawerEnv);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-drawer-env": NsbDrawerEnv;
  }
}
