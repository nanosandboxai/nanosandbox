import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { RESTART_BODY, RESTART_TO_LOAD, unappliedText } from "../skill-picks";
import { MCP_CHANGED_ELSEWHERE, MCP_SAVED_FOR_NEXT_START, NO_MCP_PICKS, mcpApplyBar, mcpRestartTitle, stagedMcpIds } from "../mcp-picks";
import { NO_MCP_TEXT } from "../mcp";
import { sandboxAction } from "../ipc/client";
import { sandboxRecreate } from "../ipc/env";
import { mcpList, sandboxMcpApply, sandboxMcpGet, sandboxMcpSavePicks } from "../ipc/mcp";
import { MCP_CHANGED_EVENT, type McpChangedDetail } from "../mcp-sync";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import type { SandboxMcpView } from "../ipc/bindings/SandboxMcpView";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import { barIcon, barIconStyles } from "./icons";
import "./nsb-mcp-picker";
import type { RecreatedDetail } from "./nsb-panel-env";

/** Who reported a notification from here. */
const SOURCE = "sandbox-mcp";


/** The restart dialog: the sandbox an Apply ran for and how many changes it wrote. */
interface Asking {
  sandbox: string;
  n: number;
}

/** A failed Apply's dialog: its sandbox, the error, the picks Recreate saves first and whether the app can recreate it. */
interface Failure {
  sandbox: string;
  error: string;
  picks: EntryPicks;
  canRecreate: boolean;
}

/**
 * One sandbox's MCP servers (sketch 3h): the sandbox panel's section below
 * Skills (`variant="panel"`, it replaces the read-only "from sandbox.yml"
 * sheet) and the Sandboxes drawer's MCP tab (`variant="drawer"`), around
 * the shared picker (`nsb-mcp-picker`). The same flow as
 * `nsb-sandbox-skills`: ticks are staged; the bar "N changes not applied"
 * has **Discard** and **Apply** (`sandbox_mcp_apply`: only the MCP section
 * of the agent's own config is changed). Applied to a running sandbox, a
 * dialog asks "Restart <name> to load N MCP changes?" (**Later** /
 * **Restart now**); a stopped one gets "MCP servers saved — loads on next
 * start"; a failed Apply offers **Recreate** with the staged picks. Copies
 * stay in step through `MCP_CHANGED_EVENT`.
 *
 * A sandbox the app did not create shows its sandbox.yml servers read-only;
 * an agent with no MCP (Aider, the oh-my agents) says "This agent can't use
 * MCP servers." with the boxes off; rows the agent skips (SSE on Codex,
 * Goose, OpenCode) say so.
 */
export class NsbSandboxMcp extends LitElement {
  static properties = {
    sandbox: {},
    variant: {},
    status: {},
    active: { type: Boolean },
    view: { state: true },
    servers: { state: true },
    staged: { state: true },
    loadError: { state: true },
    busy: { state: true },
    asking: { state: true },
    failure: { state: true }
  };

  sandbox = "";
  variant: "panel" | "drawer" = "panel";
  status = "";
  /** The view holding it shows (false: hidden); shown again, it reads the sandbox again. */
  active = true;
  /** What the sandbox has (null until read). */
  view: SandboxMcpView | null = null;
  /** The store's servers (the picker's rows). */
  servers: McpEntry[] = [];
  /** The ticks shown: the sandbox's picks, or changes not applied yet. */
  staged: EntryPicks = NO_MCP_PICKS;
  loadError: string | null = null;
  /** Apply or a restart runs. */
  busy = false;
  /** The restart dialog is open (for its sandbox). */
  asking: Asking | null = null;
  /** A failed Apply's dialog is open. */
  failure: Failure | null = null;
  /** Bumped by every read: an older answer is dropped. */
  private loadSeq = 0;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: flex;
        flex-direction: column;
        gap: 8px;
        min-width: 0;
      }
      .bar {
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 6px 6px 6px 10px;
        border-radius: 6px;
        background: rgba(var(--accent-rgb), 0.08);
        font-size: 12px;
        color: var(--text-subtle);
      }
      .bar span {
        flex: 1;
        min-width: 0;
      }
      .bar svg {
        color: var(--accent);
      }
      .note {
        margin: 0;
        font-size: 12px;
        color: var(--text-muted);
        overflow-wrap: anywhere;
      }
      h4 {
        margin: 0;
        font-size: 12px;
        font-weight: 600;
        color: var(--text-subtle);
      }
      .cap {
        font-size: 10.5px;
        text-transform: uppercase;
        letter-spacing: 0.08em;
        color: var(--text-muted);
        font-weight: 600;
      }
      .head {
        display: flex;
        align-items: center;
        gap: 8px;
        min-height: 26px;
      }
      .head .n {
        font: 11px var(--mono);
        color: var(--text-muted);
      }
      .ro {
        display: flex;
        flex-direction: column;
      }
      .ro div {
        padding: 5px 0;
        border-top: 1px solid var(--border-subtle);
        font: 12px var(--mono);
        color: var(--text-subtle);
      }
      .ro div:first-child {
        border-top: 0;
      }
      .error {
        margin-top: 8px;
        padding: 6px 10px;
        border-radius: 6px;
        background: rgba(var(--err-rgb), 0.1);
        color: var(--err);
        font-size: 12px;
        overflow-wrap: anywhere;
      }
    `
  ];

  private readonly onChanged = (e: Event) => this.changedElsewhere((e as CustomEvent<McpChangedDetail>).detail);

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(MCP_CHANGED_EVENT, this.onChanged);
    void this.load(true);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(MCP_CHANGED_EVENT, this.onChanged);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (!this.hasUpdated || !this.isConnected) return;
    if (changed.has("sandbox")) {
      // A dialog belongs to the sandbox it was opened for.
      this.asking = null;
      this.failure = null;
      // An Apply or restart still running belongs to the sandbox it was for.
      this.busy = false;
      void this.load(true);
    } else if (changed.has("status") || (changed.has("active") && this.active && changed.get("active") === false)) {
      void this.load(false);
    }
  }

  /** Another copy changed this sandbox's servers, or the store changed. */
  private changedElsewhere(d: McpChangedDetail): void {
    if (d.origin === this || (d.sandbox !== null && d.sandbox !== this.sandbox)) return;
    if (d.sandbox === null) {
      void this.load(false);
      return;
    }
    const sandbox = this.sandbox;
    const had = this.view !== null && stagedMcpIds(this.servers, this.view.picks, this.staged).length > 0;
    void this.load(true).then(() => {
      if (had && sandbox === this.sandbox) notify({ tone: "info", title: MCP_CHANGED_ELSEWHERE, detail: sandbox, source: SOURCE });
    });
  }

  /** Read the sandbox's servers and the store; `reset` (or nothing staged): its picks become the ticks. */
  async load(reset: boolean): Promise<void> {
    const sandbox = this.sandbox;
    if (!sandbox) return;
    const seq = ++this.loadSeq;
    try {
      const [view, servers] = await Promise.all([sandboxMcpGet(sandbox), mcpList()]);
      if (sandbox !== this.sandbox || seq !== this.loadSeq) return;
      // Against the list just read: ticks staged for servers added meanwhile are kept.
      const keep = !reset && this.view !== null && stagedMcpIds(servers, this.view.picks, this.staged).length > 0;
      this.view = view;
      this.servers = servers;
      if (!keep) this.staged = view.picks;
      this.loadError = null;
    } catch (err) {
      if (sandbox === this.sandbox && seq === this.loadSeq) this.loadError = errorText(err);
    }
  }

  private discard(): void {
    this.staged = this.view?.picks ?? NO_MCP_PICKS;
  }

  /** Write the staged picks into the sandbox; a running one asks to restart. */
  async apply(): Promise<void> {
    const view = this.view;
    if (!view || this.busy) return;
    const sandbox = this.sandbox;
    const picks = this.staged;
    const n = mcpApplyBar(view, this.servers, picks).count;
    this.busy = true;
    try {
      const result = await sandboxMcpApply(sandbox, picks, this);
      const still = sandbox === this.sandbox;
      if (still) await this.load(true);
      if (!result.running) notify({ tone: "success", title: MCP_SAVED_FOR_NEXT_START, detail: sandbox, source: SOURCE });
      else if (still) this.asking = { sandbox, n };
      // The panel moved to another sandbox meanwhile: no dialog for one it no longer shows.
      else notify({ tone: "info", title: `MCP servers applied to ${sandbox}`, detail: RESTART_TO_LOAD, source: SOURCE });
    } catch (err) {
      if (sandbox === this.sandbox) this.failure = { sandbox, error: errorText(err), picks, canRecreate: view.can_recreate };
      else notifyError(`Could not apply the MCP servers of ${sandbox}`, err, { source: SOURCE });
    } finally {
      this.busy = false;
    }
  }

  /** `sandbox`'s restart (the panel's More → Restart); it loads the applied servers. */
  async restart(sandbox: string = this.sandbox): Promise<void> {
    this.busy = true;
    try {
      await sandboxAction(sandbox, "restart");
      notify({ tone: "info", title: `Restarting ${sandbox}`, source: SOURCE });
      if (sandbox === this.sandbox) await this.load(false);
    } catch (err) {
      notifyError(`Could not restart ${sandbox}`, err, { source: SOURCE });
    } finally {
      this.busy = false;
    }
  }

  private restartClosed(value: string): void {
    const asking = this.asking;
    this.asking = null;
    // Later, Esc or the scrim: it keeps running; the section says "Restart to load changes".
    if (asking && value === "restart") void this.restart(asking.sandbox);
  }

  private async failureClosed(value: string): Promise<void> {
    const failure = this.failure;
    this.failure = null;
    if (!failure || value !== "recreate") return;
    const sandbox = failure.sandbox;
    try {
      // The staged picks first: the recreate creates it with them.
      await sandboxMcpSavePicks(sandbox, failure.picks, this);
      const paneId = await sandboxRecreate(sandbox);
      notify({ tone: "success", title: `Recreating ${sandbox}`, source: SOURCE });
      this.dispatchEvent(new CustomEvent<RecreatedDetail>("nsb-recreated", { detail: { sandbox, paneId }, bubbles: true, composed: true }));
    } catch (err) {
      notifyError(`Could not recreate ${sandbox}`, err, { source: SOURCE });
    }
  }

  private renderReadOnly(view: SandboxMcpView) {
    return html`<nsb-mcp-picker .servers=${[]} .yml=${view.yml} variant=${this.variant === "panel" ? "panel" : "form"} disabled></nsb-mcp-picker>
      <p class="note" role="note">${view.yml.length === 0 ? "No MCP servers. " : ""}Set by sandbox.yml</p>`;
  }

  private renderDialogs() {
    return html`<nsb-dialog
        class="restart"
        heading=${this.asking === null ? "" : mcpRestartTitle(this.asking.sandbox, this.asking.n)}
        .open=${this.asking !== null}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.restartClosed(e.detail.value)}
      >
        ${RESTART_BODY}
        <nsb-button slot="actions" data-close="later">Later</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="restart">Restart now</nsb-button>
      </nsb-dialog>
      <nsb-dialog
        class="apply-error"
        heading="Could not apply the MCP servers of ${this.failure?.sandbox ?? this.sandbox}"
        .open=${this.failure !== null}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && void this.failureClosed(e.detail.value)}
      >
        ${this.failure?.canRecreate === false
          ? "Its MCP servers stay as they were. The app can't recreate a sandbox it imported: to start it from clean files, import its sandbox.yml again."
          : "Its MCP servers stay as they were. Recreate creates it again with the servers ticked here."}
        <div slot="body"><div class="error" role="alert">${this.failure?.error ?? ""}</div></div>
        ${this.failure?.canRecreate === false
          ? html`<nsb-button slot="actions" variant="filled" data-close="close">Close</nsb-button>`
          : html`<nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
              <nsb-button slot="actions" variant="filled" data-close="recreate">Recreate</nsb-button>`}
      </nsb-dialog>`;
  }

  render() {
    if (this.loadError) return html`<p class="note">${this.loadError}</p>`;
    const view = this.view;
    if (!view) return nothing;
    if (!view.managed) return this.renderReadOnly(view);
    const bar = mcpApplyBar(view, this.servers, this.staged);
    return html`<nsb-mcp-picker
        .servers=${this.servers}
        .picks=${this.staged}
        .yml=${view.yml}
        .skipped=${view.skipped_ids}
        .conflicts=${view.conflict_ids}
        agent=${view.agent ?? ""}
        variant=${this.variant === "panel" ? "panel" : "form"}
        .note=${view.supported ? "" : NO_MCP_TEXT}
        ?disabled=${!view.supported || this.busy}
        @change=${(e: CustomEvent<EntryPicks>) => (this.staged = e.detail)}
        @nsb-mcp-added=${() => void mcpList().then((s) => (this.servers = s), () => undefined)}
      ></nsb-mcp-picker>
      ${view.restart_pending
        ? html`<div class="bar restart-line" role="status">
            ${barIcon("dot")}<span>${RESTART_TO_LOAD}</span>
            <nsb-button size="sm" variant="tonal" ?disabled=${this.busy} @click=${() => void this.restart()}>Restart</nsb-button>
          </div>`
        : nothing}
      ${bar.show && view.supported
        ? html`<div class="bar unapplied" role="status">
            ${barIcon("dot")}<span>${unappliedText(bar.count)}</span>
            <nsb-button size="sm" variant="ghost" ?disabled=${bar.staged === 0 || this.busy} @click=${() => this.discard()}>Discard</nsb-button>
            <nsb-button size="sm" variant="filled" ?loading=${this.busy} ?disabled=${this.busy} @click=${() => void this.apply()}>Apply</nsb-button>
          </div>`
        : nothing}
      ${this.renderDialogs()}`;
  }
}

customElements.define("nsb-sandbox-mcp", NsbSandboxMcp);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-mcp": NsbSandboxMcp;
  }
}
