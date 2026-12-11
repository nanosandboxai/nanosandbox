import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/text-field";
import { NsbTextField, type ValueDetail } from "@nanosandbox/ui/text-field";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules } from "../validation";
import { secretRemove, secretSet, secretsOverview } from "../ipc/client";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { SecretRow } from "../ipc/bindings/SecretRow";
import type { SecretsOverview } from "../ipc/bindings/SecretsOverview";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";
import { bulkNotice, count, keepShown, runBulk, shortList, type Noun } from "../bulk";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";

const SECRET: Noun = ["secret", "secrets"];

/** A secret row's selection id (sandbox names have no `/`). */
export function secretId(r: SecretRow): string {
  return `${r.sandbox}/${r.key}`;
}

/** How a secret is named in the confirm and the notification: "API_TOKEN in web". */
function secretLabel(r: SecretRow): string {
  return `${r.key} in ${r.sandbox}`;
}

/** Why Set secret is disabled with no running sandbox. */
export const SET_NEEDS_RUNNING = "Start a sandbox first: secrets live in a running sandbox's memory.";

/** A key the runtime accepts: `[A-Za-z_][A-Za-z0-9_]*` (as `secrets::valid_key`). */
export function validSecretKey(key: string): boolean {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(key);
}

/** "3 secrets · 2 running sandboxes" (page subtitle). */
export function secretsSummary(o: SecretsOverview): string {
  const n = o.rows.length;
  const m = o.sandboxes.length;
  return `${n} secret${n === 1 ? "" : "s"} · ${m} running sandbox${m === 1 ? "" : "es"} · in memory`;
}

const EMPTY: SecretsOverview = { sandboxes: [], rows: [], failed: [] };

/**
 * Secrets page: secret NAMES across every running sandbox (never values —
 * the IPC carries none), Set secret into one of them, Remove with a
 * confirm. Gated on the runtime's `secrets` capability.
 */
export class NsbSecrets extends LitElement {
  static properties = {
    capabilities: { attribute: false },
    sandboxes: { attribute: false },
    data: { state: true },
    loaded: { state: true },
    error: { state: true },
    setting: { state: true },
    target: { state: true },
    key: { state: true },
    confirm: { state: true },
    picked: { state: true }
  };

  capabilities: string[] = [];
  /** Every sandbox (from the shell): a change in the running set reloads. */
  sandboxes: SandboxRow[] = [];
  data: SecretsOverview = EMPTY;
  loaded = false;
  error: string | null = null;
  /** The Set secret form is open. */
  setting = false;
  /** The form's sandbox. */
  target = "";
  key = "";
  confirm: Confirm | null = null;
  /** Secrets ticked for bulk delete ({@link secretId}). */
  picked: string[] = [];

  private runningKey = "";

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${bulkStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
      align-self: stretch;
      justify-self: stretch;
      position: relative;
    }
    .pagehead {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 14px 16px 10px;
    }
    h2 {
      margin: 0;
      font-size: 16px;
      font-weight: 600;
    }
    .sub {
      color: var(--text-muted);
      font-size: 12px;
    }
    .pagehead .r {
      margin-left: auto;
      display: flex;
      gap: 8px;
    }
    .notice,
    form {
      margin: 0 16px 10px;
    }
    form {
      display: flex;
      gap: 6px;
      flex-wrap: wrap;
      align-items: flex-start;
    }
    .tablewrap {
      flex: 1;
      overflow: auto;
      padding: 0 4px;
      min-height: 0;
    }
    .empty {
      padding: 40px 16px;
    }
    td.key {
      font: 12px var(--mono);
    }
  `;

  get supported(): boolean {
    return this.capabilities.includes("secrets");
  }

  connectedCallback(): void {
    super.connectedCallback();
    if (this.supported) void this.load();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("data") || changed.has("picked")) this.picked = keepShown(this.picked, this.data.rows.map(secretId));
    const key = this.sandboxes
      .filter((s) => s.state === "running")
      .map((s) => s.name)
      .sort()
      .join("\n");
    const runningChanged = key !== this.runningKey;
    this.runningKey = key;
    if (!this.supported) return;
    const capsArrived = changed.has("capabilities") && changed.get("capabilities") !== undefined && !this.loaded;
    if (capsArrived || (this.loaded && runningChanged && changed.has("sandboxes"))) void this.load();
  }

  async load(): Promise<void> {
    try {
      this.data = await secretsOverview();
      this.error = null;
      if (!this.data.sandboxes.includes(this.target)) this.target = this.data.sandboxes[0] ?? "";
    } catch (err) {
      this.data = EMPTY;
      this.error = errorText(err);
    } finally {
      this.loaded = true;
    }
  }

  /** Run an action; a failure is notified under `doing`. */
  private async run(doing: string, fn: () => Promise<unknown>): Promise<boolean> {
    try {
      await fn();
      return true;
    } catch (err) {
      notifyError(doing, err, { source: "secrets" });
      return false;
    }
  }

  /** Submit the form: the value goes to the runtime and is cleared here. */
  async submit(e?: Event): Promise<void> {
    e?.preventDefault();
    const form = this.renderRoot.querySelector<HTMLFormElement>("form");
    // Each field shows its own reason (the validation table); nothing is sent.
    const checks = [...(form?.querySelectorAll<NsbTextField>("nsb-text-field") ?? [])].map((f) => f.reportValidity());
    if (checks.includes(false)) return;
    const valueInput = form?.querySelector<NsbTextField>('nsb-text-field[type="password"]');
    const value = valueInput?.value ?? "";
    if (valueInput) valueInput.value = "";
    const key = this.key.trim();
    if (!validSecretKey(key)) {
      this.error = `'${key}' is not a valid secret name (letters, digits and _).`;
      return;
    }
    if (value === "") {
      this.error = "A secret needs a value.";
      return;
    }
    const target = this.target;
    this.error = null;
    const ok = await this.run(`Could not set ${key} in ${target}`, () => secretSet(target, key, value));
    if (ok) {
      this.key = "";
      this.setting = false;
      notify({ tone: "success", title: `${key} set in ${target}`, source: "secrets" });
    }
    await this.load();
  }

  private requestRemove(r: SecretRow): void {
    this.confirm = {
      title: `Remove ${r.key} from ${r.sandbox}?`,
      body: "The secret is removed from the sandbox's store. Processes that already read it keep their copy.",
      label: "Remove",
      run: async () => {
        await secretRemove(r.sandbox, r.key);
        notify({ tone: "success", title: `${r.key} removed from ${r.sandbox}`, source: "secrets" });
        await this.load();
      }
    };
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /** Confirm, then remove every ticked secret; one notification says how it went. */
  requestBulkDelete(): void {
    const rows = this.data.rows.filter((r) => this.picked.includes(secretId(r)));
    if (rows.length === 0) return;
    this.confirm = {
      title: `Delete ${count(rows.length, SECRET)}?`,
      body: `Removes ${shortList(rows.map(secretLabel))} from the sandboxes' stores. Processes that already read them keep their copy.`,
      label: "Delete",
      run: async () => {
        this.picked = [];
        const report = await runBulk(
          rows.map((r) => ({ label: secretLabel(r), item: r, skip: null })),
          (r) => secretRemove(r.sandbox, r.key)
        );
        notify(bulkNotice(report, SECRET, "secrets"));
        await this.load();
      }
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (c) await this.run(failedTitle(c), c.run);
  }

  private renderForm() {
    if (!this.setting) return nothing;
    // Enter in a kit field sends the form (its input is in the field's shadow root).
    return html`<form
      @submit=${(e: Event) => void this.submit(e)}
      @keydown=${(e: KeyboardEvent) => {
        if (e.key !== "Enter" || e.isComposing || e.keyCode === 229 || !e.composedPath().some((n) => n instanceof NsbTextField)) return;
        e.preventDefault();
        void this.submit();
      }}
    >
      <nsb-select
        label="Sandbox"
        .options=${this.data.sandboxes.map((s) => ({ value: s, label: s }))}
        .value=${this.target}
        @change=${(e: CustomEvent<ValueDetail>) => (this.target = e.detail.value)}
      ></nsb-select>
      <nsb-text-field mono label="Secret name" placeholder="NAME" ${fieldRules(RULES.secretName)} .value=${live(this.key)} @input=${(e: CustomEvent<ValueDetail>) => (this.key = e.detail.value)}></nsb-text-field>
      <nsb-text-field type="password" label="Secret value" placeholder="value" autocomplete="off" ${fieldRules(RULES.secretValue)}></nsb-text-field>
      <button class="btn primary" type="submit">Set</button>
      <button class="btn ghost" type="button" @click=${() => (this.setting = false)}>Cancel</button>
    </form>`;
  }

  private renderTable() {
    if (!this.loaded) return nothing;
    if (this.data.sandboxes.length === 0) {
      return html`<div class="empty">${this.error ? "" : "No running sandbox, so no secrets. Start one from Sandboxes or New sandbox."}</div>`;
    }
    if (this.data.rows.length === 0) return html`<div class="empty">No secrets set in the running sandboxes.</div>`;
    const ids = this.data.rows.map(secretId);
    return html`<table @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
      <colgroup><col style="width:2.5%" /><col style="width:44%" /><col style="width:43.5%" /><col style="width:10%" /></colgroup>
      <thead><tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "secrets")}</th><th>Name</th><th>Sandbox</th><th></th></tr></thead>
      <tbody>
        ${this.data.rows.map(
          (r) => html`<tr
            class="pickable ${this.picked.includes(secretId(r)) ? "picked" : ""}"
            tabindex="0"
            @keydown=${(e: KeyboardEvent) => rowKeydown(e, secretId(r), this.picked, this.setPicked)}
          >
            <td class="pk">${renderRowBox(secretId(r), secretLabel(r), this.picked, this.setPicked)}</td>
            <td class="key">${r.key}</td>
            <td>${r.sandbox}</td>
            <td>
              <span class="rowact">
                <button class="ib" aria-label="Remove ${r.key} from ${r.sandbox}" title="Remove" @click=${() => this.requestRemove(r)}>${barIcon("x")}</button>
              </span>
            </td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  render() {
    if (!this.supported) {
      return html`<div class="pagehead"><h2>Secrets</h2></div>
        <div class="notice" role="alert">This runtime does not advertise the <span class="mono">secrets</span> capability.</div>`;
    }
    const none = this.loaded && this.data.sandboxes.length === 0;
    return html`
      <div class="pagehead">
        <h2>Secrets</h2>
        <span class="sub">${this.loaded ? secretsSummary(this.data) : ""}</span>
        <div class="r">
          ${renderSelectBar(this.picked.length, () => this.requestBulkDelete(), () => (this.picked = []))}
          <button class="btn ghost" title="Refresh" aria-label="Refresh" @click=${() => void this.load()}>${barIcon("refresh")}</button>
          <button class="btn" ?disabled=${none} title=${none ? SET_NEEDS_RUNNING : "Set a secret in a running sandbox"} @click=${() => (this.setting = !this.setting)}>
            ${barIcon("plus")}Set secret
          </button>
        </div>
      </div>
      ${this.renderForm()}
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.data.failed.map((f) => html`<div class="notice" role="alert">Could not list ${f.sandbox}'s secrets: ${errorText(f.error)}</div>`)}
      <div class="tablewrap">${this.renderTable()}</div>
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}
    `;
  }
}

customElements.define("nsb-secrets", NsbSecrets);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-secrets": NsbSecrets;
  }
}
