import { LitElement, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { agentsCatalog, toApiError } from "../ipc/client";
import type { AgentOption } from "../ipc/bindings/AgentOption";
import type { ProjectDefault } from "../ipc/bindings/ProjectDefault";
import type { Settings } from "../ipc/bindings/Settings";
import type { SettingsPatch } from "../ipc/settings";
import { PERMISSIONS, gbToMb, mbToGb, positiveInt } from "../new-agent";
import { defaultSettings, patchSettings, settingsNotices } from "../settings";
import { cardTitle, settingRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

const PROJECT_LABEL: Record<ProjectDefault, string> = { last_used: "Last used", ask: "Ask" };

/**
 * Settings → Sandbox defaults: what the New sandbox sheet starts with
 * (agent, model per agent, resources, timeout, permissions, project). Only
 * the options `/add` and the sheet already support. Each change is saved
 * at once; the sheet can still override every value per sandbox.
 */
export class NsbSettingsDefaults extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    catalog: { state: true },
    error: { state: true },
    saved: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  catalog: AgentOption[] = [];
  error: string | null = null;
  /** The last saved change, for the status line. */
  saved: string | null = null;

  static styles = [boxSizing, settingsStyles];

  connectedCallback(): void {
    super.connectedCallback();
    void this.loadCatalog();
  }

  private async loadCatalog(): Promise<void> {
    try {
      this.catalog = await agentsCatalog();
    } catch (err) {
      this.error = `Could not load the agents: ${toApiError(err).message}`;
    }
  }

  private async save(patch: SettingsPatch, what: string): Promise<void> {
    try {
      await patchSettings(patch);
      this.error = null;
      this.saved = `Saved: ${what}`;
    } catch (err) {
      this.error = toApiError(err).message;
      this.saved = null;
    }
  }

  private renderNew() {
    const d = this.settings.defaults;
    const q = this.query;
    const first = this.catalog[0];
    return html`<section class="card" aria-label="New sandbox">
      ${cardTitle("defaults", "New sandbox", q)}
      <p class="hint">Pre-filled in the New sandbox sheet.</p>
      ${settingRow(
        "defaults",
        "Default agent",
        q,
        html`<select id="agent" class="field" @change=${(e: Event) => {
          const v = (e.target as HTMLSelectElement).value;
          void this.save({ defaults: { agent: v === "" ? null : v } }, "default agent");
        }}>
          <option value="" ?selected=${d.agent === null}>First in the list${first ? ` (${first.label})` : ""}</option>
          ${this.catalog.map((a) => html`<option value=${a.name} ?selected=${d.agent === a.name}>${a.label}</option>`)}
        </select>`,
        { forId: "agent" }
      )}
      ${settingRow(
        "defaults",
        "Project",
        q,
        html`<div class="seg" role="radiogroup" aria-label="Project">
          ${(["last_used", "ask"] as const).map(
            (p) => html`<button role="radio" class=${d.project === p ? "on" : ""} aria-checked=${d.project === p} @click=${() => void this.save({ defaults: { project: p } }, "project")}>
              ${PROJECT_LABEL[p]}
            </button>`
          )}
        </div>`,
        { help: "Last used: the selected, focused or most recent project. Ask: start with no project unless one is selected in the title bar." }
      )}
    </section>`;
  }

  private renderModels() {
    const d = this.settings.defaults;
    const q = this.query;
    return html`<section class="card" aria-label="Default model">
      ${cardTitle("defaults", "Default model", q)}
      <p class="hint">Per agent, from the provider catalog. “Agent default” lets the agent pick.</p>
      ${this.catalog.map((a) => {
        const id = `model-${a.name}`;
        const value = d.models[a.name] ?? "";
        const models = value !== "" && !a.models.includes(value) ? [value, ...a.models] : a.models;
        return html`<div class="row" data-setting=${a.label}>
          <label for=${id}>${a.label}</label>
          <div class="val">
            <select id=${id} class="field" ?disabled=${models.length === 0} @change=${(e: Event) => {
              const v = (e.target as HTMLSelectElement).value;
              void this.save({ defaults: { models: { [a.name]: v === "" ? null : v } } }, `${a.label} model`);
            }}>
              <option value="" ?selected=${value === ""}>Agent default</option>
              ${models.map((m) => html`<option value=${m} ?selected=${m === value}>${m}</option>`)}
            </select>
          </div>
        </div>`;
      })}
    </section>`;
  }

  private numberRow(label: string, id: string, value: number | null, placeholder: string, unit: string, onSet: (v: string) => void, help?: string) {
    return settingRow(
      "defaults",
      label,
      this.query,
      html`<input id=${id} class="field" type="number" min="1" placeholder=${placeholder} .value=${value === null ? "" : String(value)} @change=${(e: Event) => onSet((e.target as HTMLInputElement).value)} /><span class="muted">${unit}</span>`,
      { forId: id, help }
    );
  }

  private renderResources() {
    const d = this.settings.defaults;
    const q = this.query;
    const parsed = (text: string, what: string, f: (t: string) => number | null): number | null | undefined => {
      if (text.trim() === "") return null;
      const v = f(text);
      if (v === null) {
        this.error = `${what}: '${text}' is not a positive number`;
        return undefined;
      }
      return v;
    };
    return html`<section class="card" aria-label="Resources & policy">
      ${cardTitle("defaults", "Resources & policy", q)}
      <p class="hint">Blank uses each agent's built-in value.</p>
      ${this.numberRow("vCPUs", "cpus", d.cpus, "agent default", "vCPU", (t) => {
        const v = parsed(t, "vCPUs", positiveInt);
        if (v !== undefined) void this.save({ defaults: { cpus: v } }, "vCPUs");
      })}
      ${this.numberRow("Memory", "memory", d.memory_mb === null ? null : Number(mbToGb(d.memory_mb)), "agent default", "GB", (t) => {
        const v = parsed(t, "Memory", gbToMb);
        if (v !== undefined) void this.save({ defaults: { memory_mb: v } }, "memory");
      })}
      ${this.numberRow("Timeout", "timeout", d.timeout_secs, "no timeout", "seconds", (t) => {
        const v = parsed(t, "Timeout", positiveInt);
        if (v !== undefined) void this.save({ defaults: { timeout_secs: v } }, "timeout");
      })}
      ${settingRow(
        "defaults",
        "Permissions",
        q,
        html`<select id="permissions" class="field" @change=${(e: Event) => {
          const v = (e.target as HTMLSelectElement).value;
          void this.save({ defaults: { permissions: v === "default" ? null : v } }, "permissions");
        }}>
          ${PERMISSIONS.map((p) => html`<option value=${p} ?selected=${(d.permissions ?? "default") === p}>${p}</option>`)}
        </select>`,
        { forId: "permissions", help: html`The levels <span class="mono">/add --permissions</span> takes.` }
      )}
    </section>`;
  }

  render() {
    const notices = settingsNotices();
    return html`<div><h2 class="h2">Sandbox defaults</h2><div class="sub">What New sandbox starts with. You can still change any of it per sandbox.</div></div>
      ${notices.length > 0 ? html`<div class="warnbox" role="status">${notices.map((n) => html`<div>${n}</div>`)}</div>` : nothing}
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.renderNew()} ${this.renderModels()} ${this.renderResources()}
      <div class="actions">
        <button class="btn ghost" @click=${() => void this.save({ defaults: null }, "built-in defaults")}>Reset to built-in defaults</button>
        ${this.saved ? html`<span class="note" role="status">${this.saved}</span>` : nothing}
      </div>`;
  }
}

customElements.define("nsb-settings-defaults", NsbSettingsDefaults);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-defaults": NsbSettingsDefaults;
  }
}
