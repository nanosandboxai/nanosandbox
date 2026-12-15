import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { mcpCatalog, mcpCatalogs, mcpDelete, mcpList, mcpSetDefault, mcpUsage } from "../ipc/mcp";
import type { McpCatalogEntry } from "../ipc/bindings/McpCatalogEntry";
import type { McpDeleteResult } from "../ipc/bindings/McpDeleteResult";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import { count, keepShown, listNames, shortList } from "../bulk";
import { MCP_SERVER, MCP_SOURCE, mcpSourceChip, transportLabel, transportSummary } from "../mcp";
import { MCP_COLUMNS, MCP_EMPTY, mcpSummary } from "../mcp-page";
import type { NotifyOptions } from "../notices";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/switch";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import { drawerStyles } from "./drawer.styles";
import { BAR_ICONS, barIcon, barIconStyles } from "./icons";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";
import "./nsb-mcp-add-sheet";
import type { NsbMcpAddSheet } from "./nsb-mcp-add-sheet";
import "./nsb-mcp-catalogs";
import type { NsbMcpCatalogs } from "./nsb-mcp-catalogs";
import "./nsb-mcp-dialog";
import type { NsbMcpDialog } from "./nsb-mcp-dialog";

/** "Used by sb-a and sb-b. " (nothing when no sandbox uses them, or it can't tell). */
function usedBy(sandboxes: readonly string[]): string {
  return sandboxes.length === 0 ? "" : `Used by ${shortList(sandboxes)}. `;
}

/** The delete's one notification: `title`, or a warning naming the sandboxes whose MCP file could not be updated. */
function deletedNotice(title: string, result: McpDeleteResult): NotifyOptions {
  const skipped = result.sandboxes_unreadable;
  if (skipped.length === 0) return { tone: "success", title, source: MCP_SOURCE };
  return { tone: "warning", title, detail: `The MCP servers of ${listNames(skipped)} could not be updated: their saved MCP file can't be read.`, source: MCP_SOURCE };
}

/**
 * MCP servers (sketch 5m): the MCP store in a table — checkbox, Name,
 * Description, Transport (Local / Remote / Remote · SSE), Source (the
 * catalog's name, Custom, Imported, or "Catalog removed"), Default (a
 * switch, *Default for all sandboxes*, that saves at once; a refusal is
 * notified and the switch goes back), Edit (`nsb-mcp-dialog`) and Delete
 * (danger confirm naming the sandboxes that use it) — with bulk delete in
 * one `mcp_delete` call. Toolbar: Refresh (re-reads the store and fetches
 * the catalogs), Catalogs (`nsb-mcp-catalogs`), New server and Add servers
 * (`nsb-mcp-add-sheet`). Every result is a notification.
 */
export class NsbMcp extends LitElement {
  static properties = {
    servers: { state: true },
    catalogs: { state: true },
    loaded: { state: true },
    error: { state: true },
    picked: { state: true },
    confirm: { state: true },
    switching: { state: true },
    refreshing: { state: true }
  };

  servers: McpEntry[] = [];
  /** The catalogs (null: not read; chips show the catalog id). */
  catalogs: McpCatalogEntry[] | null = null;
  loaded = false;
  error: string | null = null;
  picked: string[] = [];
  confirm: Confirm | null = null;
  switching: string[] = [];
  refreshing = false;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${bulkStyles}
    ${barIconStyles}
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
      align-items: center;
      gap: 8px;
    }
    .notice {
      margin: 0 16px 10px;
    }
    .tablewrap {
      flex: 1;
      overflow: auto;
      padding: 0 4px;
      min-height: 0;
    }
    table {
      table-layout: fixed;
    }
    td:nth-child(n + 2):nth-child(-n + 3) {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    td.name {
      font: 12px var(--mono);
    }
    td.desc {
      color: var(--text-subtle);
    }
    .rowact {
      gap: 2px;
    }
    .blank {
      padding: 56px 16px;
      text-align: center;
      color: var(--text-muted);
      font-size: 12.5px;
    }
    .blank p {
      margin: 0 auto 14px;
      max-width: 440px;
    }
    .blank .acts {
      display: inline-flex;
      gap: 8px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("servers") || changed.has("picked")) this.picked = keepShown(this.picked, this.servers.map((s) => s.id));
  }

  /** Read the store and the catalogs (for the Source chips). */
  async load(): Promise<void> {
    try {
      const [servers, catalogs] = await Promise.all([mcpList(), mcpCatalogs().catch(() => null)]);
      this.servers = servers;
      if (catalogs !== null) this.catalogs = catalogs;
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.loaded = true;
    }
  }

  /** Fetch every enabled catalog again and re-read the store. */
  async refresh(): Promise<void> {
    if (this.refreshing) return;
    this.refreshing = true;
    try {
      const list = await mcpCatalog("", true);
      await this.load();
      if (list.offline || list.errors.length > 0) {
        notify({ tone: "warning", title: "Some catalogs could not be reached", detail: list.errors.join(". ") || "Their servers are from the last good fetch.", source: MCP_SOURCE });
      } else {
        notify({ tone: "success", title: "Catalogs refreshed", source: MCP_SOURCE });
      }
    } catch (err) {
      notifyError("Could not refresh the catalogs", err, { source: MCP_SOURCE });
    } finally {
      this.refreshing = false;
    }
  }

  private editor(): NsbMcpDialog | null {
    return this.renderRoot.querySelector<NsbMcpDialog>("nsb-mcp-dialog");
  }

  /** Open Add servers. */
  openAdd(): void {
    void this.renderRoot.querySelector<NsbMcpAddSheet>("nsb-mcp-add-sheet")?.show();
  }

  /** Open the editor on a new server. */
  openNew(): void {
    this.editor()?.openNew();
  }

  /** Open the editor on `server`. */
  openEdit(server: McpEntry): void {
    this.editor()?.openEdit(server);
  }

  /** Open Catalogs. */
  openCatalogs(): void {
    void this.renderRoot.querySelector<NsbMcpCatalogs>("nsb-mcp-catalogs")?.show();
  }

  /** The Default switch: saved at once; a refusal is notified and the switch goes back. */
  async setDefault(server: McpEntry, on: boolean): Promise<void> {
    this.switching = [...this.switching, server.id];
    try {
      const next = await mcpSetDefault(server.id, on);
      this.servers = this.servers.map((s) => (s.id === server.id ? next : s));
    } catch (err) {
      notifyError(on ? `Could not make ${server.name} a default` : `Could not turn off ${server.name}'s default`, err, { source: MCP_SOURCE });
      this.requestUpdate();
    } finally {
      this.switching = this.switching.filter((id) => id !== server.id);
    }
  }

  /** Delete one server, after the danger confirm (which names the sandboxes using it, when it can tell). */
  async requestDelete(server: McpEntry): Promise<void> {
    const users = await mcpUsage(server.id).catch(() => [] as string[]);
    this.confirm = {
      title: `Delete ${server.name}?`,
      body: `${usedBy(users)}Removes ${server.name} and its secrets from the store and from the sandboxes that chose it. Running sandboxes keep it until their MCP servers are applied.`,
      label: "Delete",
      run: async () => {
        const result = await mcpDelete([server.id]);
        this.servers = this.servers.filter((s) => s.id !== server.id);
        notify(deletedNotice(`${server.name} deleted`, result));
      }
    };
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /** Confirm (naming the sandboxes that use any of them, each once), then delete every ticked server in one call. */
  async requestBulkDelete(): Promise<void> {
    const servers = this.servers.filter((s) => this.picked.includes(s.id));
    if (servers.length === 0) return;
    const users = new Set<string>();
    for (const s of servers) for (const sandbox of await mcpUsage(s.id).catch(() => [] as string[])) users.add(sandbox);
    this.confirm = {
      title: `Delete ${count(servers.length, MCP_SERVER)}?`,
      body: `${usedBy([...users])}Removes ${shortList(servers.map((s) => s.name))} and their secrets from the store and from the sandboxes that chose them.`,
      label: "Delete",
      run: async () => {
        this.picked = [];
        const result = await mcpDelete(servers.map((s) => s.id));
        notify(deletedNotice(`Deleted ${count(servers.length, MCP_SERVER)}`, result));
        await this.load();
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

  private renderActions() {
    return html`<nsb-button variant="ghost" class="refresh" ?loading=${this.refreshing} ?disabled=${this.refreshing} @click=${() => void this.refresh()}
        ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.refresh}</svg>${this.refreshing ? "Refreshing…" : "Refresh"}</nsb-button
      >
      <nsb-button class="catalogs" @click=${() => this.openCatalogs()}>Catalogs</nsb-button>
      <nsb-button class="new" @click=${() => this.openNew()}>New server</nsb-button>
      <nsb-button class="add" @click=${() => this.openAdd()}
        ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add servers</nsb-button
      >`;
  }

  private renderRow(s: McpEntry) {
    const chip = mcpSourceChip(s, this.catalogs);
    const desc = s.description || transportSummary(s.transport);
    return html`<tr class="pickable ${this.picked.includes(s.id) ? "picked" : ""}" tabindex="0" @keydown=${(ev: KeyboardEvent) => rowKeydown(ev, s.id, this.picked, this.setPicked)}>
      <td class="pk">${renderRowBox(s.id, s.name, this.picked, this.setPicked)}</td>
      <td class="name" title=${s.name}>${s.name}</td>
      <td class="desc" title=${desc}>${desc}</td>
      <td class="transport"><nsb-chip title=${transportSummary(s.transport)}>${transportLabel(s.transport)}</nsb-chip></td>
      <td class="src"><nsb-chip tone=${chip.removed ? "warn" : "neutral"} title=${chip.removed ? "Its catalog was removed" : ""}>${chip.label}</nsb-chip></td>
      <td>
        <nsb-switch
          label="Default for all sandboxes: ${s.name}"
          title="Default for all sandboxes"
          .checked=${live(s.default)}
          ?disabled=${this.switching.includes(s.id)}
          @change=${(ev: Event) => void this.setDefault(s, (ev.currentTarget as NsbSwitch).checked)}
        ></nsb-switch>
      </td>
      <td>
        <span class="rowact">
          <nsb-icon-button label="Edit ${s.name}" @click=${() => this.openEdit(s)}>${barIcon("edit")}</nsb-icon-button>
          <nsb-icon-button label="Delete ${s.name}" @click=${() => void this.requestDelete(s)}>${barIcon("x")}</nsb-icon-button>
        </span>
      </td>
    </tr>`;
  }

  private renderBody() {
    if (!this.loaded || this.error !== null) return nothing;
    if (this.servers.length === 0) {
      return html`<div class="blank">
        <p>${MCP_EMPTY}</p>
        <span class="acts">${this.renderActions()}</span>
      </div>`;
    }
    const ids = this.servers.map((s) => s.id);
    return html`<table aria-label="MCP servers" @keydown=${(ev: KeyboardEvent) => tableKeydown(ev, ids, this.setPicked)}>
      <colgroup>${MCP_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead>
        <tr>
          <th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "MCP servers")}</th>
          <th>Name</th>
          <th>Description</th>
          <th>Transport</th>
          <th>Source</th>
          <th title="Default for all sandboxes">Default</th>
          <th></th>
        </tr>
      </thead>
      <tbody>
        ${this.servers.map((s) => this.renderRow(s))}
      </tbody>
    </table>`;
  }

  render() {
    const read = this.loaded && this.error === null;
    return html`
      <div class="pagehead">
        <h2>MCP servers</h2>
        ${read ? html`<span class="sub">${mcpSummary(this.servers)}</span>` : nothing}
        <div class="r">
          ${read ? renderSelectBar(this.picked.length, () => void this.requestBulkDelete(), () => (this.picked = [])) : nothing}
          ${read && this.servers.length > 0 ? this.renderActions() : nothing}
        </div>
      </div>
      ${this.error !== null ? html`<div class="notice" role="alert">Could not load the MCP servers: ${this.error}</div>` : nothing}
      <div class="tablewrap">${this.renderBody()}</div>
      <nsb-mcp-add-sheet mode="store" @nsb-mcp-added=${() => void this.load()}></nsb-mcp-add-sheet>
      <nsb-mcp-dialog class="editor" @nsb-mcp-saved=${() => void this.load()}></nsb-mcp-dialog>
      <nsb-mcp-catalogs @nsb-mcp-catalogs-changed=${() => void this.load()}></nsb-mcp-catalogs>
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}
    `;
  }
}

customElements.define("nsb-mcp", NsbMcp);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-mcp": NsbMcp;
  }
}
