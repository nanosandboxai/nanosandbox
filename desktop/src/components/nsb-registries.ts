import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import type { RegistryLogin } from "../ipc/bindings/RegistryLogin";
import { registryLoginRemove, registryLoginSave, registryLogins } from "../ipc/registries";
import { errorText } from "../errors";
import { notify } from "../notices";
import { boxSizing, pageStyles } from "../styles/shared";
import { RULES, fieldRules, problem } from "../validation";
import { CONFIRM_IDLE, renderConfirmDialog, runStaying, type Confirm, type ConfirmRun } from "./confirm-dialog";
import { drawerStyles } from "./drawer.styles";
import { barIcon, barIconStyles } from "./icons";
import "./nsb-agent-icon";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/text-field";

interface Form {
  /** The registry whose login is changed; null for a new one. */
  edits: string | null;
  registry: string;
  username: string;
  password: string;
}

const EMPTY: Form = { edits: null, registry: "", username: "", password: "" };

/**
 * The Images page's Registries: the logins for private image registries,
 * with their user names (a password is never shown). Add one, change it,
 * delete it, or pull one of its images to try it (`nsb-try-registry`,
 * detail: the registry). Every pull uses them, also a sandbox's at its start.
 */
export class NsbRegistries extends LitElement {
  static properties = {
    rows: { state: true },
    error: { state: true },
    open: { state: true },
    form: { state: true },
    busy: { state: true },
    formError: { state: true },
    confirm: { state: true },
    confirmRun: { state: true }
  };

  /** The logins, or null before they are read. */
  rows: RegistryLogin[] | null = null;
  error = "";
  /** The login's dialog is open. */
  open = false;
  form: Form = EMPTY;
  busy = false;
  formError = "";
  confirm: Confirm | null = null;
  confirmRun: ConfirmRun = CONFIRM_IDLE;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${pageStyles}
    ${barIconStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 14px;
      min-width: 0;
      min-height: 0;
    }
    td {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    col.acts {
      width: 190px;
    }
    .rowact {
      display: flex;
      align-items: center;
      justify-content: flex-end;
    }
    nsb-dialog.login {
      --dialog-width: 560px;
    }
    .notice,
    .hint {
      margin: 0;
    }
    .hint {
      padding: 0 4px;
      color: var(--text-muted);
      font-size: var(--fs-sm);
    }
    .notice.in-form {
      margin-top: 8px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  async load(): Promise<void> {
    try {
      this.rows = await registryLogins();
      this.error = "";
    } catch (err) {
      this.error = errorText(err);
    }
  }

  /** Open the dialog: a new login, or `login`'s. */
  edit(login: RegistryLogin | null = null): void {
    this.form = login ? { edits: login.registry, registry: login.registry, username: login.username, password: "" } : EMPTY;
    this.formError = "";
    this.open = true;
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.formError = "";
  }

  private blocked(): boolean {
    const f = this.form;
    return problem(f.registry.trim(), RULES.registry) !== "" || problem(f.username.trim(), RULES.registryUser) !== "" || (f.edits === null && f.password === "");
  }

  private async submit(): Promise<void> {
    if (this.busy || this.blocked()) return;
    const f = this.form;
    this.busy = true;
    this.formError = "";
    try {
      this.rows = await registryLoginSave(f.registry.trim(), f.username.trim(), f.password === "" ? null : f.password);
      this.error = "";
      this.close();
      notify({ tone: "success", title: f.edits === null ? "Registry added" : `Login for ${f.edits} saved`, detail: "The next pull uses it.", source: "images" });
    } catch (err) {
      this.formError = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  /** Close the dialog; the typed password goes with it. */
  private close(): void {
    this.open = false;
    this.form = { ...this.form, password: "" };
  }

  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter") return;
    e.preventDefault();
    void this.submit();
  }

  private askDelete(login: RegistryLogin): void {
    this.confirmRun = CONFIRM_IDLE;
    this.confirm = {
      title: `Delete the login for ${login.registry}?`,
      body: "Its private images can't be pulled any more, unless Docker is signed in there. Images that are here stay.",
      label: "Delete",
      stay: true,
      run: async () => {
        this.rows = await registryLoginRemove(login.registry);
      }
    };
  }

  private async onConfirm(ok: boolean): Promise<void> {
    const c = this.confirm;
    if (!c || !ok) {
      this.confirm = null;
      return;
    }
    if (await runStaying(c, (s) => (this.confirmRun = s))) this.confirm = null;
  }

  private renderTable(rows: RegistryLogin[]) {
    if (rows.length === 0) {
      return html`<div class="blank"><nsb-agent-icon></nsb-agent-icon>
        <h3>No private registries yet</h3>
        <p>With a login for your registry, sandboxes can start from your own private images. Logins from docker login work without adding them here.</p>
        <nsb-button variant="filled" @click=${() => this.edit()}>${barIcon("plus")}Add registry</nsb-button>
      </div>`;
    }
    return html`<table aria-label="Registries">
      <colgroup><col /><col /><col class="acts" /></colgroup>
      <thead><tr><th>Registry</th><th>User name</th><th></th></tr></thead>
      <tbody>
        ${rows.map(
          (r) => html`<tr>
            <td title=${r.registry}>${r.registry}</td>
            <td title=${r.username}>${r.username}</td>
            <td>
              <span class="rowact">
                <nsb-button size="sm" label="Try ${r.registry}" title="Pull one of its images" @click=${() => this.dispatchEvent(new CustomEvent<string>("nsb-try-registry", { detail: r.registry }))}>Try it</nsb-button>
                <nsb-icon-button label="Edit ${r.registry}" tip="Edit" @click=${() => this.edit(r)}>${barIcon("edit")}</nsb-icon-button>
                <nsb-icon-button label="Delete the login for ${r.registry}" tip="Delete" @click=${() => this.askDelete(r)}>${barIcon("trash")}</nsb-icon-button>
              </span>
            </td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  private renderDialog() {
    const f = this.form;
    return html`<nsb-dialog class="login" heading=${f.edits === null ? "Add registry" : `Edit ${f.edits}`} .open=${live(this.open)} @close=${(e: Event) => e.target === e.currentTarget && this.close()}>
      Every pull from this registry uses the login, also when a sandbox starts. It is kept encrypted on this computer.
      <div slot="body">
        ${f.edits === null
          ? html`<nsb-row label="Registry" help="The image's name before the first slash. For Docker Hub: docker.io">
              <nsb-text-field
                class="registry"
                mono
                autofocus
                placeholder="ghcr.io"
                ${fieldRules(RULES.registry)}
                .value=${live(f.registry)}
                @input=${(e: CustomEvent<{ value: string }>) => this.patch({ registry: e.detail.value })}
                @keydown=${(e: KeyboardEvent) => this.enter(e)}
              ></nsb-text-field>
            </nsb-row>`
          : nothing}
        <nsb-row label="User name">
          <nsb-text-field
            class="username"
            mono
            ${fieldRules(RULES.registryUser)}
            .value=${live(f.username)}
            @input=${(e: CustomEvent<{ value: string }>) => this.patch({ username: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Password" help="Or an access token that may read images">
          <nsb-text-field
            class="password"
            mono
            type="password"
            autocomplete="off"
            placeholder=${f.edits === null ? "" : "Unchanged"}
            ${fieldRules(f.edits === null ? { ...RULES.secretValue, required: true } : RULES.secretValue)}
            .value=${live(f.password)}
            @input=${(e: CustomEvent<{ value: string }>) => this.patch({ password: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        ${this.formError ? html`<div class="notice in-form" role="alert">${this.formError}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || this.blocked()} @click=${() => void this.submit()}>${f.edits === null ? "Add" : "Save"}</nsb-button>
    </nsb-dialog>`;
  }

  render() {
    return html`${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.rows ? html`<section class="panel"><div class="tablewrap">${this.renderTable(this.rows)}</div></section>` : nothing}
      ${this.rows?.length ? html`<p class="hint">Logins from docker login are used too. One added here goes first.</p>` : nothing}
      ${this.renderDialog()} ${renderConfirmDialog(this, this.confirm, (ok) => void this.onConfirm(ok), this.confirmRun)}`;
  }
}

customElements.define("nsb-registries", NsbRegistries);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-registries": NsbRegistries;
  }
}
