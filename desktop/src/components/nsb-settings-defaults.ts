import { LitElement, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { agentsCatalog } from "../ipc/client";
import type { AgentOption } from "../ipc/bindings/AgentOption";
import type { ProjectDefault } from "../ipc/bindings/ProjectDefault";
import type { Settings } from "../ipc/bindings/Settings";
import type { SettingsPatch } from "../ipc/settings";
import { PERMISSIONS } from "../new-agent";
import { RULES, fieldRules, hostLimits, numberOrNull, problem, type FieldRules } from "../validation";
import { DEFAULT_SIZE, SIZES, sizeHelp, sizeName, sizeOptions } from "../sizes";
import { defaultSettings, patchSettings, settingsNotices } from "../settings";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/select";
import "@nanosandbox/ui/text-field";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import type { SelectOption } from "@nanosandbox/ui/select";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { cardHeading, cardHit, findRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

const PROJECT_LABEL: Record<ProjectDefault, string> = { last_used: "Last used", ask: "Ask" };

/**
 * Settings → Sandboxes: the defaults the New sandbox sheet starts with
 * (agent, model per agent, resources, timeout, permissions, project). Only
 * the options `/add` and the sheet already support. Each change is saved
 * at once; the sheet can still override every value per sandbox.
 */
export class NsbSettingsDefaults extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    catalog: { state: true },
    error: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  catalog: AgentOption[] = [];
  error: string | null = null;

  static styles = [boxSizing, settingsStyles];

  connectedCallback(): void {
    super.connectedCallback();
    void this.loadCatalog();
  }

  private async loadCatalog(): Promise<void> {
    try {
      this.catalog = await agentsCatalog();
    } catch (err) {
      this.error = `Could not load the agents: ${errorText(err)}`;
    }
  }

  /**
   * Save `patch`. When the app refuses it, `restore` puts a number field back
   * on the saved value (a typed value the section rejects itself never gets
   * here, so its text stays next to its message).
   */
  private async save(patch: SettingsPatch, what: string, restore?: () => void): Promise<void> {
    try {
      await patchSettings(patch);
      this.error = null;
      // Controls apply instantly and show their own state: only the Reset button says it worked.
      if (patch.defaults === null) notify({ tone: "success", title: "Sandbox defaults reset", source: "settings" });
    } catch (err) {
      notifyError(`Could not save ${what}`, err, { source: "settings" });
      restore?.();
      // Re-render even when the message is the same, so live() puts a kit
      // control that already moved back on the saved value.
      this.requestUpdate();
    }
  }

  private renderNew() {
    const d = this.settings.defaults;
    const q = this.query;
    const first = this.catalog[0];
    const agents: SelectOption[] = [
      { value: "", label: `First in the list${first ? ` (${first.label})` : ""}` },
      ...this.catalog.map((a) => ({ value: a.name, label: a.label }))
    ];
    const projects: SegmentedOption[] = (["last_used", "ask"] as const).map((p) => ({ value: p, label: PROJECT_LABEL[p] }));
    return html`<nsb-card role="region" aria-label="Launch agent" heading="Launch agent" hint="Pre-filled in the Launch agent sheet." class=${cardHit("defaults", "Launch agent", q)} data-setting="Launch agent">
      ${cardHeading("defaults", "Launch agent", q)}
      ${findRow(
        "defaults",
        "Default agent",
        q,
        html`<nsb-select id="agent" .options=${agents} .value=${live(d.agent ?? "")} @change=${(e: CustomEvent<ValueDetail>) => {
          const v = e.detail.value;
          void this.save({ defaults: { agent: v === "" ? null : v } }, "default agent");
        }}></nsb-select>`
      )}
      ${findRow(
        "defaults",
        "Project",
        q,
        html`<nsb-segmented .options=${projects} .value=${live(d.project)} @change=${(e: CustomEvent<ValueDetail>) => {
          const p = e.detail.value;
          if (p === "last_used" || p === "ask") void this.save({ defaults: { project: p } }, "project");
        }}></nsb-segmented>`,
        "Last used: the selected, focused or most recent project. Ask: start with no project unless one is selected in the title line."
      )}
    </nsb-card>`;
  }

  private renderModels() {
    const d = this.settings.defaults;
    const q = this.query;
    return html`<nsb-card
      role="region"
      aria-label="Default model"
      heading="Default model"
      hint="Per agent, from the provider catalog. “Agent default” lets the agent pick."
      class=${cardHit("defaults", "Default model", q)}
      data-setting="Default model"
    >
      ${cardHeading("defaults", "Default model", q)}
      ${this.catalog.map((a) => {
        const value = d.models[a.name] ?? "";
        const models = value !== "" && !a.models.includes(value) ? [value, ...a.models] : a.models;
        const options: SelectOption[] = [{ value: "", label: "Agent default" }, ...models.map((m) => ({ value: m, label: m }))];
        return findRow(
          "defaults",
          a.label,
          q,
          html`<nsb-select id=${`model-${a.name}`} .options=${options} .value=${live(value)} ?disabled=${models.length === 0} @change=${(e: CustomEvent<ValueDetail>) => {
            const v = e.detail.value;
            void this.save({ defaults: { models: { [a.name]: v === "" ? null : v } } }, `${a.label} model`);
          }}></nsb-select>`
        );
      })}
    </nsb-card>`;
  }

  /**
   * A number row: the field checks its rule (letters never get in; a value
   * out of range shows why under it) and only a valid value is saved; blank
   * saves "the agent's own" (null).
   */
  private numberRow(label: string, id: string, value: string, placeholder: string, unit: string, rules: FieldRules, onSet: (v: string, restore: () => void) => void) {
    return findRow(
      "defaults",
      label,
      this.query,
      html`<nsb-text-field
        id=${id}
        type="number"
        placeholder=${placeholder}
        ${fieldRules(rules)}
        .value=${value}
        @change=${(e: CustomEvent<ValueDetail>) => {
          const field = e.currentTarget as NsbTextField;
          if (problem(e.detail.value, rules) !== "") return;
          // `value` is the saved one this row was rendered with.
          onSet(e.detail.value, () => (field.value = value));
        }}
        ><span slot="suffix" class="muted">${unit}</span></nsb-text-field
      >`
    );
  }

  private renderResources() {
    const d = this.settings.defaults;
    const q = this.query;
    const size = d.cpus === null && d.memory_mb === null ? DEFAULT_SIZE.name : sizeName(d.cpus, d.memory_mb);
    const permissions: SelectOption[] = PERMISSIONS.map((p) => ({ value: p, label: p }));
    return html`<nsb-card
      role="region"
      aria-label="Resources & policy"
      heading="Resources & policy"
      hint="How much a new sandbox gets, how long it runs and what its agent may do."
      class=${cardHit("defaults", "Resources & policy", q)}
      data-setting="Resources & policy"
    >
      ${cardHeading("defaults", "Resources & policy", q)}
      ${findRow(
        "defaults",
        "Size",
        q,
        html`<nsb-segmented id="size" label="Size" .options=${sizeOptions(hostLimits())} .value=${live(size)} @change=${(e: CustomEvent<ValueDetail>) => {
          const s = SIZES.find((x) => x.name === e.detail.value);
          if (s) void this.save({ defaults: { cpus: s.cpus, memory_mb: s.memory_mb } }, "size");
        }}></nsb-segmented>`,
        sizeHelp(size)
      )}
      ${this.numberRow("Timeout", "timeout", d.timeout_secs === null ? "" : String(d.timeout_secs), "No timeout", "seconds", RULES.timeout, (t, restore) =>
        void this.save({ defaults: { timeout_secs: numberOrNull(t) } }, "timeout", restore)
      )}
      ${findRow(
        "defaults",
        "Permissions",
        q,
        html`<nsb-select id="permissions" .options=${permissions} .value=${live(d.permissions ?? "default")} @change=${(e: CustomEvent<ValueDetail>) => {
          const v = e.detail.value;
          void this.save({ defaults: { permissions: v === "default" ? null : v } }, "permissions");
        }}></nsb-select>`,
        html`The levels <span class="mono">/add --permissions</span> takes.`
      )}
    </nsb-card>`;
  }

  render() {
    const notices = settingsNotices();
    return html`<nsb-section heading="Sandboxes" sub="What Launch agent starts with. You can still change any of it per sandbox.">
      ${notices.length > 0 ? html`<div class="warnbox" role="status">${notices.map((n) => html`<div>${n}</div>`)}</div>` : nothing}
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.renderNew()} ${this.renderModels()} ${this.renderResources()}
      <div class="actions">
        <nsb-button variant="outline" @click=${() => void this.save({ defaults: null }, "built-in defaults")}>Reset defaults</nsb-button>
      </div>
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-defaults", NsbSettingsDefaults);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-defaults": NsbSettingsDefaults;
  }
}
