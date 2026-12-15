import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { NAME_TAKEN_BY_YML, NO_MCP_PICKS, effectiveMcpIds, tickMcp } from "../mcp-picks";
import { skippedText, transportLabel } from "../mcp";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import type { YmlServer } from "../ipc/bindings/YmlServer";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "./nsb-mcp-add-sheet";
import type { McpAddedDetail, NsbMcpAddSheet } from "./nsb-mcp-add-sheet";
import { barIcon, barIconStyles } from "./icons";

/** Where the picker sits: the sandbox panel (an uppercase cap, one line per server) or a form / the drawer (a group heading, the description under the name). */
export type McpPickerVariant = "panel" | "form";

/**
 * The MCP server picker (sketch 3h, 3c), shared by the sandbox panel's MCP
 * section, the Sandboxes drawer's MCP tab and the New sandbox sheet's MCP
 * servers group: every store server as a row — a checkbox (ticked = the
 * sandbox uses it: a default it does not exclude, or one it picks), the
 * name, a Local / Remote chip, a `default` chip, and the description.
 * Unticking a default records it in `excluded` (`mcp-picks.ts`). Rows the
 * sandbox's agent skips (`skipped`: an SSE server on Codex, Goose or
 * OpenCode) say so; rows whose name its sandbox.yml uses (`conflicts`) can't
 * be ticked. The sandbox.yml's own servers (`yml`) follow as read-only rows,
 * "Set by sandbox.yml". **Add servers** opens the Add servers sheet in
 * sandbox mode and ticks what it added.
 *
 * Events: `change` (detail: the new {@link EntryPicks}), and the sheet's
 * `nsb-mcp-added` (bubbling, composed).
 */
export class NsbMcpPicker extends LitElement {
  static properties = {
    servers: { attribute: false },
    picks: { attribute: false },
    yml: { attribute: false },
    skipped: { attribute: false },
    conflicts: { attribute: false },
    agent: {},
    variant: {},
    disabled: { type: Boolean },
    note: {}
  };

  servers: McpEntry[] = [];
  picks: EntryPicks = NO_MCP_PICKS;
  yml: YmlServer[] = [];
  skipped: string[] = [];
  conflicts: string[] = [];
  /** The sandbox's agent (for the skipped rows' text); "" when unknown. */
  agent = "";
  variant: McpPickerVariant = "form";
  disabled = false;
  note = "";

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: block;
        min-width: 0;
        font-size: 12.5px;
      }
      .gh {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .gh h4 {
        margin: 0;
        font-size: 12px;
        font-weight: 600;
        color: var(--text-subtle);
      }
      .gh .n {
        font-weight: 400;
        color: var(--text-muted);
        margin-left: 6px;
      }
      .cap {
        font-size: 10.5px;
        text-transform: uppercase;
        letter-spacing: 0.08em;
        color: var(--text-muted);
        font-weight: 600;
      }
      .panel .gh .n {
        margin-left: 0;
        font: 11px var(--mono);
      }
      .gh nsb-button {
        margin-left: auto;
      }
      .list {
        display: flex;
        flex-direction: column;
      }
      .it {
        display: flex;
        align-items: center;
        gap: 8px;
        min-width: 0;
        padding: 6px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .it:first-child {
        border-top: 0;
      }
      .it nsb-checkbox {
        flex: none;
      }
      .lab {
        flex: 1;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 2px;
      }
      .panel .lab {
        flex-direction: row;
        align-items: center;
        gap: 8px;
      }
      .nm {
        display: inline-flex;
        align-items: center;
        gap: 4px;
        flex: none;
        font: 12px var(--mono);
        color: var(--text);
        white-space: nowrap;
      }
      .d,
      .why {
        min-width: 0;
        font-size: 11.5px;
        color: var(--text-muted);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .why {
        color: var(--warn, var(--text-muted));
      }
      .yml .nm {
        color: var(--text-subtle);
      }
      .note,
      .empty {
        padding: 6px 0;
        font-size: 12px;
        color: var(--text-muted);
      }
    `
  ];

  private emit(picks: EntryPicks): void {
    this.dispatchEvent(new CustomEvent<EntryPicks>("change", { detail: picks }));
  }

  private toggle(id: string, on: boolean): void {
    this.picks = tickMcp(this.servers, this.picks, id, on);
    this.emit(this.picks);
  }

  private async openAdd(): Promise<void> {
    await this.updateComplete;
    await this.renderRoot.querySelector<NsbMcpAddSheet>("nsb-mcp-add-sheet")?.show();
  }

  /** The sheet added (or found) servers: list them and tick each for this sandbox. */
  private onAdded(e: CustomEvent<McpAddedDetail>): void {
    const known = new Set(this.servers.map((s) => s.id));
    const servers = [...this.servers.map((s) => e.detail.entries.find((x) => x.id === s.id) ?? s), ...e.detail.entries.filter((x) => !known.has(x.id))];
    this.servers = servers;
    let picks = this.picks;
    for (const entry of e.detail.entries) {
      if (!this.conflicts.includes(entry.id)) picks = tickMcp(servers, picks, entry.id, true);
    }
    this.picks = picks;
    this.emit(picks);
  }

  private renderRow(s: McpEntry, used: Set<string>) {
    const conflict = this.conflicts.includes(s.id);
    const skipped = this.skipped.includes(s.id);
    const why = conflict ? NAME_TAKEN_BY_YML : skipped && this.agent ? skippedText(this.agent) : "";
    return html`<div class="it" data-id=${s.id}>
      <nsb-checkbox
        label="Use ${s.name}"
        .checked=${live(used.has(s.id) && !conflict)}
        ?disabled=${this.disabled || conflict}
        @change=${(e: Event) => this.toggle(s.id, (e.currentTarget as NsbCheckbox).checked)}
      ></nsb-checkbox>
      <div class="lab">
        <span class="nm"
          >${s.name}<nsb-chip>${transportLabel(s.transport)}</nsb-chip>${s.default ? html`<nsb-chip title="A default for all sandboxes">default</nsb-chip>` : nothing}</span
        >
        ${why ? html`<span class="why" role="note" title=${why}>${why}</span>` : html`<span class="d" title=${s.description}>${s.description}</span>`}
      </div>
    </div>`;
  }

  private renderYml(y: YmlServer) {
    return html`<div class="it yml" data-yml=${y.name}>
      <nsb-checkbox label="${y.name} (set by sandbox.yml)" .checked=${y.enabled} disabled></nsb-checkbox>
      <div class="lab">
        <span class="nm">${y.name}<nsb-chip>${y.remote ? "Remote" : "Local"}</nsb-chip><nsb-chip title="Set by sandbox.yml: change it there">sandbox.yml</nsb-chip></span>
        <span class="d" title=${y.summary}>${y.summary}</span>
      </div>
    </div>`;
  }

  render() {
    const used = effectiveMcpIds(this.servers, this.picks);
    const n = this.servers.filter((s) => used.has(s.id) && !this.conflicts.includes(s.id)).length + this.yml.filter((y) => y.enabled).length;
    const panel = this.variant === "panel";
    return html`<section class=${panel ? "panel" : "form"} aria-label="MCP servers" @change=${(e: Event) => e.stopPropagation()}>
      <div class="gh">
        ${panel ? html`<span class="cap">MCP servers</span><span class="n">${n}</span>` : html`<h4>MCP servers ${this.servers.length > 0 ? html`<span class="n">${n} of ${this.servers.length + this.yml.length}</span>` : nothing}</h4>`}
        <nsb-button size="sm" variant="ghost" ?disabled=${this.disabled} @click=${() => void this.openAdd()}>${barIcon("plus")}Add servers</nsb-button>
      </div>
      ${this.note ? html`<div class="note" role="note">${this.note}</div>` : nothing}
      ${this.servers.length === 0 && this.yml.length === 0
        ? html`<div class="empty">No MCP servers in the store yet.</div>`
        : html`<div class="list">${this.servers.map((s) => this.renderRow(s, used))}${this.yml.map((y) => this.renderYml(y))}</div>`}
      <nsb-mcp-add-sheet mode="sandbox" @nsb-mcp-added=${(e: CustomEvent<McpAddedDetail>) => this.onAdded(e)}></nsb-mcp-add-sheet>
    </section>`;
  }
}

customElements.define("nsb-mcp-picker", NsbMcpPicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-mcp-picker": NsbMcpPicker;
  }
}
