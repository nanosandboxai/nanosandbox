import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules, problem } from "../validation";
import { mcpCatalogDelete, mcpCatalogSave, mcpCatalogSetEnabled, mcpCatalogs } from "../ipc/mcp";
import type { McpCatalogEntry } from "../ipc/bindings/McpCatalogEntry";
import { MCP_SOURCE } from "../mcp";
import { catalogAddedTitle, catalogStatus, fieldError } from "../mcp-page";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { BAR_ICONS, barIconStyles } from "./icons";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";
import { settingsStyles } from "./settings.styles";

/** `nsb-mcp-catalogs-changed` (bubbling, composed): a source was added, removed or switched. */
export const MCP_CATALOGS_CHANGED = "nsb-mcp-catalogs-changed";

interface AddForm {
  name: string;
  url: string;
  /** mcp_catalog_save's refusal (shown under the URL: the fetch check is about it). */
  error: string;
}

const EMPTY_FORM: AddForm = { name: "", url: "", error: "" };

/**
 * MCP catalogs (sketch 5p), a kit side sheet from the MCP servers toolbar:
 * one row per catalog (the built-in Official MCP registry first, then the
 * user's in the order added) with its name, URL, "N MCP servers" or its
 * last error, an enabled switch (instant) and Remove (asks first; servers
 * added from it stay and show "Catalog removed"). The built-in one can be
 * switched off or removed, not edited. **Add catalog**, on the heading's
 * line, opens Name + URL; Save calls `mcp_catalog_save`, which fetches it
 * once: success notifies "Catalog <name> added — N MCP servers", a refusal
 * shows under the URL and nothing is saved. Every change fires
 * `nsb-mcp-catalogs-changed`.
 */
export class NsbMcpCatalogs extends LitElement {
  static properties = {
    open: { state: true },
    list: { state: true },
    loadError: { state: true },
    switching: { state: true },
    adding: { state: true },
    form: { state: true },
    saving: { state: true },
    confirm: { state: true }
  };

  open = false;
  list: McpCatalogEntry[] | null = null;
  loadError = "";
  /** Source ids whose switch is saving. */
  switching: string[] = [];
  /** The Add catalog dialog is open. */
  adding = false;
  form: AddForm = EMPTY_FORM;
  saving = false;
  confirm: Confirm | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    barIconStyles,
    css`
      nsb-sheet {
        --sheet-width: min(560px, 92vw);
      }
      nsb-dialog {
        --dialog-width: 560px;
      }
      .item {
        display: flex;
        align-items: center;
        gap: 10px;
        padding: 8px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .item:first-child {
        border-top: 0;
      }
      .lab {
        flex: 1;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
      }
      .nm {
        font-size: var(--fs-sm);
        color: var(--text);
      }
      .u {
        font: var(--fs-xs) var(--mono);
        color: var(--text-muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .c {
        font-size: var(--fs-xs);
        color: var(--text-muted);
      }
      .c.err {
        color: var(--err);
      }
      .blank {
        padding: 24px 0;
        text-align: center;
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      .loading {
        display: flex;
        justify-content: center;
        padding: 24px 0;
      }
    `
  ];

  /** Open and read the sources. */
  async show(): Promise<void> {
    this.open = true;
    await this.load();
  }

  async load(): Promise<void> {
    try {
      this.list = await mcpCatalogs();
      this.loadError = "";
    } catch (err) {
      this.loadError = errorText(err);
    }
  }

  private changed(): void {
    this.dispatchEvent(new CustomEvent(MCP_CATALOGS_CHANGED, { bubbles: true, composed: true }));
  }

  /** The switch: saved at once; a refusal is notified and the switch goes back. */
  async setEnabled(entry: McpCatalogEntry, on: boolean): Promise<void> {
    this.switching = [...this.switching, entry.id];
    try {
      const next = await mcpCatalogSetEnabled(entry.id, on);
      this.list = (this.list ?? []).map((c) => (c.id === entry.id ? next : c));
      this.changed();
    } catch (err) {
      notifyError(on ? `Could not switch ${entry.name} on` : `Could not switch ${entry.name} off`, err, { source: MCP_SOURCE });
      this.requestUpdate();
    } finally {
      this.switching = this.switching.filter((id) => id !== entry.id);
    }
  }

  /** Remove a source, after the danger confirm. */
  requestRemove(entry: McpCatalogEntry): void {
    const back = entry.builtin ? ` To list it again, add a catalog with its URL: ${entry.url}` : "";
    this.confirm = {
      title: `Remove ${entry.name}?`,
      body: `Add MCP servers no longer lists its servers. Servers you added from it stay and show Catalog removed.${back}`,
      label: "Remove",
      run: async () => {
        await mcpCatalogDelete(entry.id);
        this.list = (this.list ?? []).filter((c) => c.id !== entry.id);
        notify({ tone: "success", title: `Catalog ${entry.name} removed`, source: MCP_SOURCE });
        this.changed();
      }
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (!c) return;
    try {
      await c.run();
    } catch (err) {
      notifyError(failedTitle(c), err, { source: MCP_SOURCE });
      await this.load();
    }
  }

  /** Open Add catalog with blank fields. */
  openAdd(): void {
    this.form = { ...EMPTY_FORM };
    this.adding = true;
  }

  private patch(p: Partial<AddForm>): void {
    this.form = { ...this.form, ...p, error: "" };
  }

  private invalid(): boolean {
    return problem(this.form.name, RULES.catalogName) !== "" || problem(this.form.url, RULES.catalogUrl) !== "";
  }

  /** Check and save the new source; a refusal stays under the URL field. */
  async save(): Promise<void> {
    if (this.saving || this.invalid()) return;
    this.saving = true;
    try {
      const entry = await mcpCatalogSave({ id: null, name: this.form.name.trim(), url: this.form.url.trim() });
      this.adding = false;
      notify({ tone: "success", title: catalogAddedTitle(entry), source: MCP_SOURCE });
      await this.load();
      this.changed();
    } catch (err) {
      this.form = { ...this.form, error: fieldError(errorText(err)).message };
    } finally {
      this.saving = false;
    }
  }

  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter" || e.isComposing || e.keyCode === 229) return;
    e.preventDefault();
    void this.save();
  }

  private renderRow(c: McpCatalogEntry) {
    const status = catalogStatus(c);
    return html`<div class="item" data-id=${c.id}>
      <div class="lab">
        <span class="nm">${c.name}</span>
        <span class="u" title=${c.url}>${c.url}</span>
        <span class="c ${status.error ? "err" : ""}">${status.text}</span>
      </div>
      <nsb-switch
        label="Use ${c.name}"
        .checked=${live(c.enabled)}
        ?disabled=${this.switching.includes(c.id)}
        @change=${(e: Event) => void this.setEnabled(c, (e.currentTarget as NsbSwitch).checked)}
      ></nsb-switch>
      <nsb-button size="sm" variant="danger" class="remove" label="Remove ${c.name}" @click=${() => this.requestRemove(c)}>Remove</nsb-button>
    </div>`;
  }

  private renderBody() {
    if (this.loadError) return html`<div class="notice" role="alert">Could not read the catalogs: ${this.loadError}</div>`;
    if (this.list === null) return html`<div class="loading"><nsb-progress circular size="16" label="Loading the catalogs"></nsb-progress></div>`;
    if (this.list.length === 0) return html`<div class="blank">No catalogs. Add one to find servers in Add MCP servers.</div>`;
    return html`<div class="list">${this.list.map((c) => this.renderRow(c))}</div>`;
  }

  private renderAdd() {
    const f = this.form;
    return html`<nsb-dialog class="add" heading="Add catalog" .open=${this.adding} @close=${(e: Event) => e.target === e.currentTarget && (this.adding = false)}>
      An MCP registry (the official registry's API). It is fetched once to check it; nothing is saved if that fails.
      <div slot="body">
        <nsb-row label="Name" help="How its servers' Source chip reads">
          <nsb-text-field
            class="name"
            autofocus
            placeholder="Team registry"
            ${fieldRules(RULES.catalogName)}
            .value=${live(f.name)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ name: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="URL" help="https://, or http:// for localhost only">
          <nsb-text-field
            class="url"
            mono
            placeholder="https://registry.example.com"
            ${fieldRules(RULES.catalogUrl)}
            .error=${f.error}
            .value=${live(f.url)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ url: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
      </div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.saving}>Cancel</nsb-button>
      <nsb-button slot="actions" class="save" variant="filled" ?loading=${this.saving} ?disabled=${this.saving || this.invalid()} @click=${() => void this.save()}>Save</nsb-button>
    </nsb-dialog>`;
  }

  render() {
    return html`<nsb-sheet heading="Catalogs" sub="Where Add MCP servers finds servers" .open=${this.open} @close=${(e: Event) => e.target === e.currentTarget && (this.open = false)}>
        <nsb-button slot="actions" size="sm" class="add-catalog" @click=${() => this.openAdd()}
          ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add catalog</nsb-button
        >
        ${this.open ? this.renderBody() : nothing}
      </nsb-sheet>
      ${this.renderAdd()} ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}`;
  }
}

customElements.define("nsb-mcp-catalogs", NsbMcpCatalogs);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-mcp-catalogs": NsbMcpCatalogs;
  }
}
