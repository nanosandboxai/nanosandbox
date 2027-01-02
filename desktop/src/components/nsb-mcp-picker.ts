import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { NAME_TAKEN_BY_YML, NO_MCP_PICKS, effectiveMcpIds, tickMcp } from "../mcp-picks";
import { skippedText, transportLabel } from "../mcp";
import { authStatus, cancelSignIn, followMcpAuth, onAuthChanged, proxyIsDown, retryAuth, signIn, signInOrigin } from "../mcp-auth";
import { checkFailure, ensureChecked, ignoreSignIn, isChecking, needsAction, onCheckChanged, rowAction } from "../mcp-check";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import type { YmlServer } from "../ipc/bindings/YmlServer";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "./nsb-mcp-add-sheet";
import type { McpAddedDetail, NsbMcpAddSheet } from "./nsb-mcp-add-sheet";
import { barIcon, barIconStyles, kitIcon } from "./icons";
import { PANEL_SECTIONS } from "../panel-sections";
import { chooseButton, panelSection } from "./panel-parts";
import { rowWarning, rowWarningStyles } from "./row-warning";
import { renderRowAction, rowActionStyles } from "./mcp-row-action";
import "./nsb-mcp-dialog";
import type { NsbMcpDialog } from "./nsb-mcp-dialog";

/** Where the picker sits: the sandbox panel (an uppercase cap, one line per server, the description only as the name's tooltip) or a form / the drawer (a group heading, the description under the name). */
export type McpPickerVariant = "panel" | "form";

/**
 * The MCP server picker (sketch 3h, 3c), shared by the sandbox panel's MCP
 * section, the Sandboxes drawer's MCP tab and the New sandbox sheet's MCP
 * servers group. As a checklist (`variant="form"`: the drawer tab and the
 * New sandbox sheet): every store server as a row — a checkbox (ticked =
 * the sandbox uses it: a default it does not exclude, or one it picks),
 * the name, a Local / Remote chip, a `default` chip, and the description.
 * Unticking a default records it in `excluded` (`mcp-picks.ts`). In the
 * panel (`variant="panel"`) only the servers the sandbox has (staged ones
 * included), each with a remove button ("Remove from <sandbox>") at the
 * row's right end that stages the same un-pick; an empty section says
 * "No MCP servers in this sandbox.". Rows the
 * sandbox's agent skips (`skipped`: an SSE server on Codex, Goose or
 * OpenCode) and rows whose name its sandbox.yml uses (`conflicts`, which
 * can't be ticked) show a warning icon whose tooltip says why (only real
 * problems). A remote server the sandbox uses ends in one plain action
 * (`mcp-check.ts` `rowAction`, the Design table): "Checking" while its
 * check runs; **Connect** / **Reconnect** for one that signs in with OAuth
 * in the app (`mcp-auth.ts`; no restart: the agent reaches it through the
 * app's proxy; off with the proxy's text while the proxy isn't running),
 * "Connecting" with **Cancel** while it signs in (removing a row whose
 * Connect started that sign-in cancels it; one started elsewhere goes on);
 * **Add token** for one that wants a token (the Edit dialog on its
 * Headers); nothing when it is ready, unchecked or ignored. In a sandbox's
 * list (`sandbox` set) such a row's More menu has **Ignore** (before the
 * remove button). Ticking or adding a remote server checks it at once, and
 * a sandbox's list checks the servers it shows whose check is missing or
 * older than 24 h; nothing waits for a check. The
 * sandbox.yml's own servers (`yml`) follow as read-only rows, "Set by
 * sandbox.yml" (no remove button; one it turns off has an `off` chip in
 * the panel). **Add servers** opens the Add servers sheet in sandbox mode
 * (servers the sandbox has say "In this sandbox"; the panel opens it on
 * Installed when the store has a server the sandbox does not) and picks
 * what it added.
 *
 * In the panel (`variant="panel"`) the section folds (the kit
 * `nsb-disclosure`, remembered as `panel.mcp`, a dot while `pending`):
 * Add servers stays on its header line, folded or not.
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
    note: {},
    pending: { type: Boolean },
    sandbox: {}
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
  /** The panel section holds changes not applied: a dot on its folded or open header. */
  pending = false;
  /** The sandbox's name (the panel's remove buttons say "Remove from <sandbox>"); "" when it has none yet. */
  sandbox = "";

  static styles = [
    boxSizing,
    barIconStyles,
    rowWarningStyles,
    rowActionStyles,
    css`
      :host {
        display: block;
        min-width: 0;
        font-size: var(--fs-sm);
      }
      .gh {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .gh h4 {
        margin: 0;
        font-size: var(--fs-sm);
        font-weight: 600;
        color: var(--text-subtle);
      }
      .gh .n {
        font-weight: 400;
        color: var(--text-muted);
        margin-left: 6px;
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
        font: var(--fs-sm) var(--mono);
        color: var(--text);
        white-space: nowrap;
      }
      .head {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        flex: none;
        min-width: 0;
      }
      /* Beside a long action the chips go under the name, never under the action. */
      .panel .head,
      .panel .nm {
        flex: 0 1 auto;
      }
      .panel .nm {
        flex-wrap: wrap;
      }
      .d {
        min-width: 0;
        font-size: var(--fs-xs);
        color: var(--text-muted);
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .yml .nm {
        color: var(--text-subtle);
      }
      .note,
      .empty {
        padding: 6px 0;
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      .end {
        display: inline-flex;
        align-items: center;
        gap: 2px;
        flex: none;
        margin-left: auto;
      }
    `
  ];

  private stopAuth: (() => void) | null = null;
  private stopCheck: (() => void) | null = null;

  connectedCallback(): void {
    super.connectedCallback();
    this.stopAuth = onAuthChanged(() => this.requestUpdate());
    this.stopCheck = onCheckChanged(() => this.requestUpdate());
    void followMcpAuth();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.stopAuth?.();
    this.stopCheck?.();
    this.stopAuth = null;
    this.stopCheck = null;
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    // A sandbox's list checks the servers it shows (missing or older than 24 h); the New sandbox sheet only what is ticked.
    if (this.sandbox && !this.disabled && (changed.has("servers") || changed.has("picks") || changed.has("sandbox"))) {
      const used = effectiveMcpIds(this.servers, this.picks);
      const shown = this.servers.filter((s) => used.has(s.id) && !this.conflicts.includes(s.id));
      // After this update: a check that starts redraws the row (Checking).
      queueMicrotask(() => ensureChecked(shown));
    } else if (!this.sandbox && !this.disabled && (changed.has("servers") || changed.has("picks"))) {
      // The New sandbox sheet: what is ticked when it opens (the store's defaults, a project's last picks) is checked too.
      const used = effectiveMcpIds(this.servers, this.picks);
      const ticked = this.servers.filter((s) => used.has(s.id) && !this.conflicts.includes(s.id));
      queueMicrotask(() => ensureChecked(ticked));
    }
  }

  private emit(picks: EntryPicks): void {
    this.dispatchEvent(new CustomEvent<EntryPicks>("change", { detail: picks }));
  }

  /** This picker's rows as a sign-in's origin (`mcp-auth.ts` `signInOrigin`). */
  private origin(): string {
    return `picker:${this.variant}:${this.sandbox}`;
  }

  private toggle(id: string, on: boolean): void {
    // Removing a row whose sign-in it started (still under way) cancels that sign-in; one started elsewhere goes on.
    if (!on && authStatus(id)?.state === "signing_in" && signInOrigin(id) === this.origin()) {
      void cancelSignIn(id, this.servers.find((s) => s.id === id)?.name ?? id);
    }
    this.picks = tickMcp(this.servers, this.picks, id, on);
    this.emit(this.picks);
    // A ticked remote server is checked at once; nothing waits for it.
    const entry = this.servers.find((s) => s.id === id);
    if (on && entry) ensureChecked([entry]);
  }

  /** Add token: the Edit dialog on the server's Headers. */
  private async addToken(s: McpEntry, key: string | null = null): Promise<void> {
    await this.updateComplete;
    await this.renderRoot.querySelector<NsbMcpDialog>("nsb-mcp-dialog")?.openEdit(s, { focus: "headers", key });
  }

  /**
   * The panel's remove: stage the un-pick, then move focus to the next
   * row's remove button, else the previous row's, else Add (the row and its
   * button are gone, so focus would fall to the page).
   */
  private async removeRow(id: string, ids: readonly string[]): Promise<void> {
    const i = ids.indexOf(id);
    const next = ids[i + 1] ?? ids[i - 1];
    this.toggle(id, false);
    await this.updateComplete;
    const target = next === undefined ? null : this.renderRoot.querySelector<HTMLElement>(`.it[data-id="${next}"] nsb-icon-button.rm`);
    (target ?? this.renderRoot.querySelector<HTMLElement>("nsb-button.add, nsb-button.choose"))?.focus();
  }

  /** The panel's rows (ids), in order. */
  private listedIds(): string[] {
    const used = effectiveMcpIds(this.servers, this.picks);
    return this.servers.filter((s) => used.has(s.id)).map((s) => s.id);
  }

  private async openAdd(): Promise<void> {
    await this.updateComplete;
    const used = effectiveMcpIds(this.servers, this.picks);
    // The panel lists only what the sandbox has: open where the rest of the store is.
    const tab = this.variant === "panel" && this.servers.some((s) => !used.has(s.id)) ? "installed" : "catalog";
    await this.renderRoot.querySelector<NsbMcpAddSheet>("nsb-mcp-add-sheet")?.show(tab);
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
    ensureChecked(e.detail.entries.filter((x) => !this.conflicts.includes(x.id)));
  }

  private renderRow(s: McpEntry, used: Set<string>) {
    const conflict = this.conflicts.includes(s.id);
    const skipped = this.skipped.includes(s.id);
    const why = conflict ? NAME_TAKEN_BY_YML : skipped && this.agent ? skippedText(this.agent) : "";
    const panel = this.variant === "panel";
    // Only a server the sandbox uses (and writes) asks for anything.
    const st = authStatus(s.id);
    const down = proxyIsDown(s);
    const usable = used.has(s.id) && !conflict && !skipped;
    const action = usable ? rowAction(s, st, { place: "panel", checking: isChecking(s.id), proxyDown: down, failure: checkFailure(s) }) : ({ kind: "none" } as const);
    const ignorable = usable && this.sandbox !== "" && needsAction(s, st, down) !== null;
    return html`<div class="it" data-id=${s.id}>
      ${panel
        ? nothing
        : html`<nsb-checkbox
            label="Use ${s.name}"
            .checked=${live(used.has(s.id) && !conflict)}
            ?disabled=${this.disabled || conflict}
            @change=${(e: Event) => this.toggle(s.id, (e.currentTarget as NsbCheckbox).checked)}
          ></nsb-checkbox>`}
      <div class="lab">
        <span class="head"
          ><span class="nm" title=${this.variant === "panel" ? s.description : nothing}
            >${s.name}<nsb-chip>${transportLabel(s.transport)}</nsb-chip>${s.default ? html`<nsb-chip title="A default for all sandboxes">default</nsb-chip>` : nothing}</span
          >${why ? rowWarning(why) : nothing}</span
        >
        ${this.variant === "panel" ? nothing : html`<span class="d" title=${s.description}>${s.description}</span>`}
      </div>
      ${action.kind === "none" && !ignorable && !panel
        ? nothing
        : html`<span class="end"
            >${renderRowAction(s, action, {
              connect: () => void signIn(s.id, s.name, this.origin()),
              cancel: () => void cancelSignIn(s.id, s.name),
              addToken: (key) => void this.addToken(s, key),
              retry: () => void retryAuth(s.id, s.name)
            })}
            ${ignorable
              ? html`<nsb-menu class="row-menu" label="Actions for ${s.name}" align="end" .items=${[{ value: "ignore", label: "Ignore", icon: kitIcon("hide") }]} @select=${() => void ignoreSignIn(s)}>
                  <nsb-icon-button slot="trigger" size="sm" label="More for ${s.name}" tip="More" title="More: Ignore">${barIcon("more")}</nsb-icon-button>
                </nsb-menu>`
              : nothing}
            ${panel
              ? html`<nsb-icon-button
                  class="rm"
                  size="sm"
                  label="Remove ${s.name} from ${this.sandbox || "this sandbox"}" tip="Remove"
                  ?disabled=${this.disabled}
                  @click=${() => void this.removeRow(s.id, this.listedIds())}
                  >${barIcon("x")}</nsb-icon-button
                >`
              : nothing}</span
          >`}
    </div>`;
  }

  private renderYml(y: YmlServer) {
    const panel = this.variant === "panel";
    return html`<div class="it yml" data-yml=${y.name}>
      ${panel ? nothing : html`<nsb-checkbox label="${y.name} (set by sandbox.yml)" .checked=${y.enabled} disabled></nsb-checkbox>`}
      <div class="lab">
        <span class="nm" title=${panel ? y.summary : nothing}
          >${y.name}<nsb-chip>${y.remote ? "Remote" : "Local"}</nsb-chip><nsb-chip title="Set by sandbox.yml: change it there">sandbox.yml</nsb-chip>${panel && !y.enabled
            ? html`<nsb-chip title="Turned off in sandbox.yml">off</nsb-chip>`
            : nothing}</span
        >
        ${this.variant === "panel" ? nothing : html`<span class="d" title=${y.summary}>${y.summary}</span>`}
      </div>
    </div>`;
  }

  render() {
    const used = effectiveMcpIds(this.servers, this.picks);
    const panel = this.variant === "panel";
    // The panel lists only what the sandbox has; the checklist every store server.
    const listed = panel ? this.servers.filter((s) => used.has(s.id)) : this.servers;
    // Counted: the servers it really uses (one named like a sandbox.yml server is not written).
    const n = this.servers.filter((s) => used.has(s.id) && !this.conflicts.includes(s.id)).length + this.yml.filter((y) => y.enabled).length;
    const add = panel ? chooseButton("servers", null, () => void this.openAdd(), this.disabled) : html`<nsb-button class="add" size="sm" variant="ghost" ?disabled=${this.disabled} @click=${() => void this.openAdd()}
      >${barIcon("plus")}Add servers</nsb-button
    >`;
    const body = html`${this.note ? html`<div class="note" role="note">${this.note}</div>` : nothing}
    ${listed.length === 0 && this.yml.length === 0
      ? panel && !this.note
        ? html`<div class="empty">${PANEL_SECTIONS.mcp.empty}</div>`
        : nothing
      : html`<div class="list">${listed.map((s) => this.renderRow(s, used))}${this.yml.map((y) => this.renderYml(y))}</div>`}`;
    const sheet = html`<nsb-mcp-dialog class="token"></nsb-mcp-dialog><nsb-mcp-add-sheet mode="sandbox" .inSandbox=${this.servers.filter((s) => used.has(s.id) && !this.conflicts.includes(s.id)).map((s) => s.id)}
      .nameTaken=${this.conflicts} @nsb-mcp-added=${(e: CustomEvent<McpAddedDetail>) => this.onAdded(e)}></nsb-mcp-add-sheet>`;
    if (panel) {
      // The sheet stays outside the folding body: a hidden parent keeps a modal from showing.
      return html`<section class="panel" aria-label="MCP servers" @change=${(e: Event) => e.stopPropagation()}>
        ${panelSection("mcp", { count: n, dot: this.pending, actions: add, rows: body })}
        ${sheet}
      </section>`;
    }
    return html`<section class="form" aria-label="MCP servers" @change=${(e: Event) => e.stopPropagation()}>
      <div class="gh">
        <h4>MCP servers ${this.servers.length > 0 ? html`<span class="n">${n} of ${this.servers.length + this.yml.length}</span>` : nothing}</h4>
        ${add}
      </div>
      ${body} ${sheet}
    </section>`;
  }
}

customElements.define("nsb-mcp-picker", NsbMcpPicker);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-mcp-picker": NsbMcpPicker;
  }
}
