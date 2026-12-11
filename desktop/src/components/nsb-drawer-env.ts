import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/text-field";
import { NsbTextField, type ValueDetail } from "@nanosandbox/ui/text-field";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules } from "../validation";
import { secretList, secretRemove, secretSet } from "../ipc/client";
import type { SecretName } from "../ipc/bindings/SecretName";
import { validSecretKey } from "../drawer";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";
import { requestConfirm } from "./confirm-dialog";

/** How a stored value is shown: never the value itself. */
export const MASK = "••••••••";

/**
 * Drawer Env tab: the sandbox's runtime secret store. Names only come back
 * from the runtime; a value is typed into a password field, sent once and
 * cleared.
 */
export class NsbDrawerEnv extends LitElement {
  static properties = {
    sandbox: {},
    keys: { state: true },
    key: { state: true },
    error: { state: true },
    busy: { state: true }
  };

  sandbox = "";
  keys: SecretName[] = [];
  /** The new secret's name (the value lives only in the password input). */
  key = "";
  error: string | null = null;
  busy = false;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-height: 0;
    }
    form {
      display: flex;
      gap: 6px;
    }
    /* Two fields share the drawer's width. */
    form nsb-text-field {
      flex: 1 1 0;
      width: auto;
      min-width: 0;
    }
    .sub {
      font-size: 12px;
      color: var(--text-muted);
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
    try {
      this.keys = await secretList(this.sandbox);
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private valueInput(): NsbTextField | null {
    return this.renderRoot.querySelector<NsbTextField>('nsb-text-field[type="password"]');
  }

  /** Send the typed value once, then clear the field. */
  async submit(e?: Event): Promise<void> {
    e?.preventDefault();
    // Each field shows its own reason (the validation table); nothing is sent.
    const checks = [...this.renderRoot.querySelectorAll<NsbTextField>("form nsb-text-field")].map((f) => f.reportValidity());
    if (checks.includes(false)) return;
    const input = this.valueInput();
    const value = input?.value ?? "";
    const key = this.key.trim();
    if (input) input.value = "";
    if (!validSecretKey(key)) {
      this.error = `'${key}' is not a valid name (letters, digits and _, not starting with a digit).`;
      return;
    }
    if (value === "") {
      this.error = "Type a value.";
      return;
    }
    this.busy = true;
    try {
      await secretSet(this.sandbox, key, value);
      this.key = "";
      this.error = null;
      notify({ tone: "success", title: `${key} set in ${this.sandbox}`, source: "drawer-env" });
    } catch (err) {
      notifyError(`Could not set ${key}`, err, { source: "drawer-env" });
    } finally {
      this.busy = false;
    }
    await this.load();
  }

  private removeSecret(key: string): void {
    requestConfirm(this, {
      title: `Remove ${key}?`,
      body: `The secret is removed from ${this.sandbox}'s secret store. This cannot be undone.`,
      label: "Remove",
      run: async () => {
        await secretRemove(this.sandbox, key);
        notify({ tone: "success", title: `${key} removed from ${this.sandbox}`, source: "drawer-env" });
        await this.load();
      }
    });
  }

  render() {
    return html`
      <div>
        <h4>Secrets</h4>
        <div class="sub">Runtime secret store · values are never shown</div>
      </div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.keys.length === 0
        ? html`<div class="empty">No secrets in ${this.sandbox}.</div>`
        : html`<table>
            <thead><tr><th>Key</th><th>Value</th><th></th></tr></thead>
            <tbody>
              ${this.keys.map(
                (s) => html`<tr>
                  <td><span class="mono">${s.key}</span></td>
                  <td class="muted">${MASK}</td>
                  <td><span class="rowact"><button class="ib" aria-label="Remove ${s.key}" title="Remove" @click=${() => this.removeSecret(s.key)}>${barIcon("x")}</button></span></td>
                </tr>`
              )}
            </tbody>
          </table>`}
      <form
        @submit=${(e: Event) => void this.submit(e)}
        @keydown=${(e: KeyboardEvent) => {
          // Enter in a kit field sends the form (its input is in the field's shadow root).
          if (e.key !== "Enter" || e.isComposing || e.keyCode === 229 || !e.composedPath().some((n) => n instanceof NsbTextField)) return;
          e.preventDefault();
          void this.submit();
        }}
      >
        <nsb-text-field mono label="Secret name" placeholder="NAME" ${fieldRules(RULES.secretName)} .value=${live(this.key)} @input=${(e: CustomEvent<ValueDetail>) => (this.key = e.detail.value)}></nsb-text-field>
        <nsb-text-field type="password" label="Secret value" placeholder="value" autocomplete="off" ${fieldRules(RULES.secretValue)}></nsb-text-field>
        <button class="btn" type="submit" ?disabled=${this.busy}>Set</button>
      </form>
    `;
  }
}

customElements.define("nsb-drawer-env", NsbDrawerEnv);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-drawer-env": NsbDrawerEnv;
  }
}
