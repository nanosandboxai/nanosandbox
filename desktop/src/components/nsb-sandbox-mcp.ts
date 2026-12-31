import { LitElement, css, html, nothing } from "lit";
import { endsWith, restartConfirm, restartEnds, snapshotLost } from "../sandboxes";
import { endsNote } from "./nsb-ends-note";
import { requestConfirm } from "./confirm-dialog";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { RESTART_BODY, RESTART_TO_LOAD, unappliedText } from "../skill-picks";
import { MCP_CHANGED_ELSEWHERE, MCP_SAVED_FOR_NEXT_START, NO_MCP_PICKS, effectiveMcpIds, mcpApplyBar, mcpRestartTitle, stagedMcpIds } from "../mcp-picks";
import { connectNotice } from "../mcp-check";
import { NO_MCP_TEXT } from "../mcp";
import { sandboxAction } from "../ipc/client";
import { sandboxRecreate } from "../ipc/env";
import { mcpList, sandboxMcpApply, sandboxMcpGet, sandboxMcpSavePicks } from "../ipc/mcp";
import { MCP_CHANGED_EVENT, type McpChangedDetail } from "../mcp-sync";
import type { EntryPicks } from "../ipc/bindings/EntryPicks";
import type { McpEntry } from "../ipc/bindings/McpEntry";
import type { SandboxMcpView } from "../ipc/bindings/SandboxMcpView";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/disclosure";
import { noPending, type SectionPending } from "../panel-changes";
import "@nanosandbox/ui/dialog";
import { barIcon, barIconStyles, kitIcon } from "./icons";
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
 * `nsb-sandbox-skills` (the panel lists only the sandbox's servers, each
 * with a remove button; the drawer a checklist): ticks and removes are
 * staged; the bar "N changes not applied"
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
 * Goose, OpenCode) say so. A remote server that needs the user ends in
 * **Connect** or **Add token** (the picker, `mcp-check.ts`): a sign-in
 * never stages a change or asks for a restart, and after an Apply one
 * notification names the servers still waiting ("sentry needs you to
 * connect"); nothing waits for a server's check.
 */
export class NsbSandboxMcp extends LitElement {
  static properties = {
    sandbox: {},
    variant: {},
    sharedBar: { type: Boolean, attribute: "shared-bar" },
    status: {},
    active: { type: Boolean },
    acting: { attribute: false },
    ends: { attribute: false },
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
  /** The sandbox panel draws one changes bar for Skills and MCP servers: no bar or restart dialog here; it reports `nsb-pending`. */
  sharedBar = false;
  status = "";
  /** The view holding it shows (false: hidden); shown again, it reads the sandbox again. */
  active = true;
  /** Why the sandbox can't be restarted or recreated now (the app acts on it), if it can't. */
  acting: string | null = null;
  /** Its row's `ends_with_run`: the files that go with its run, if any do. */
  ends: string | null = null;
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
  /** The last `nsb-pending` sent (only a change is sent again). */
  private lastPending = "";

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
        border-radius: var(--radius-sm);
        background: rgba(var(--accent-rgb), 0.08);
        font-size: var(--fs-sm);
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
        font-size: var(--fs-sm);
        color: var(--text-muted);
        overflow-wrap: anywhere;
      }
      h4 {
        margin: 0;
        font-size: var(--fs-sm);
        font-weight: 600;
        color: var(--text-subtle);
      }
      .cap {
        font-size: var(--fs-micro);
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
        font: var(--fs-xs) var(--mono);
        color: var(--text-muted);
      }
      .ro {
        display: flex;
        flex-direction: column;
      }
      .ro div {
        padding: 5px 0;
        border-top: 1px solid var(--border-subtle);
        font: var(--fs-sm) var(--mono);
        color: var(--text-subtle);
      }
      .ro div:first-child {
        border-top: 0;
      }
      .error {
        margin-top: 8px;
        padding: 6px 10px;
        border-radius: var(--radius-sm);
        background: rgba(var(--err-rgb), 0.1);
        color: var(--err);
        font-size: var(--fs-sm);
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

  /** Back to the sandbox's picks (the bar's Discard). */
  discardStaged(): void {
    this.staged = this.view?.picks ?? NO_MCP_PICKS;
  }

  /** What this section holds and has not applied (`nsb-pending` with `shared-bar`). */
  pending(): SectionPending {
    const view = this.view;
    if (!view || !view.managed || !view.supported) return { ...noPending("mcp", this.sandbox), restartPending: view?.restart_pending ?? false, busy: this.busy };
    const bar = mcpApplyBar(view, this.servers, this.staged);
    return { kind: "mcp", sandbox: this.sandbox, count: bar.count, staged: bar.staged, restartPending: view.restart_pending, busy: this.busy };
  }

  protected updated(): void {
    if (!this.sharedBar) return;
    const p = this.pending();
    const key = JSON.stringify(p);
    if (key === this.lastPending) return;
    this.lastPending = key;
    this.dispatchEvent(new CustomEvent<SectionPending>("nsb-pending", { detail: p, bubbles: true, composed: true }));
  }

  /**
   * Write the staged picks into the sandbox: what it applied (`n` changes,
   * whether the sandbox runs), or null when nothing was staged or it failed
   * (its dialog says why). No restart dialog: the caller decides.
   */
  async applyStaged(): Promise<{ sandbox: string; n: number; running: boolean } | null> {
    const view = this.view;
    if (!view || this.busy) return null;
    const sandbox = this.sandbox;
    const picks = this.staged;
    const n = mcpApplyBar(view, this.servers, picks).count;
    if (n === 0) return null;
    this.busy = true;
    try {
      const result = await sandboxMcpApply(sandbox, picks, this);
      if (sandbox === this.sandbox) await this.load(true);
      this.tellWhatTheyNeed(sandbox, picks, view);
      return { sandbox, n, running: result.running };
    } catch (err) {
      if (sandbox === this.sandbox) this.failure = { sandbox, error: errorText(err), picks, canRecreate: view.can_recreate };
      else notifyError(`Could not apply the MCP servers of ${sandbox}`, err, { source: SOURCE });
      return null;
    } finally {
      this.busy = false;
    }
  }

  /**
   * After an Apply: one notification when servers `sandbox` now uses still
   * need the user (Connect, Add token), unless they're ignored. Never a
   * dialog, and a check still running counts as nothing to ask.
   */
  private tellWhatTheyNeed(sandbox: string, picks: EntryPicks, view: SandboxMcpView): void {
    const used = effectiveMcpIds(this.servers, picks);
    const left = new Set([...view.conflict_ids, ...view.skipped_ids]);
    const notice = connectNotice(
      sandbox,
      this.servers.filter((s) => used.has(s.id) && !left.has(s.id))
    );
    if (notice) notify(notice);
  }

  /** Write the staged picks into the sandbox; a running one asks to restart. */
  async apply(): Promise<void> {
    const r = await this.applyStaged();
    if (!r) return;
    if (!r.running) notify({ tone: "success", title: MCP_SAVED_FOR_NEXT_START, detail: r.sandbox, source: SOURCE });
    else if (r.sandbox === this.sandbox) this.asking = { sandbox: r.sandbox, n: r.n };
    // The panel moved to another sandbox meanwhile: no dialog for one it no longer shows.
    else notify({ tone: "info", title: `MCP servers applied to ${r.sandbox}`, detail: RESTART_TO_LOAD, source: SOURCE });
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

  /** The bar's Restart; a snapshot being taken is lost, so that is asked first. */
  private askRestart(): void {
    const sandbox = this.sandbox;
    const ask = restartConfirm(sandbox, { state: this.status, ends_with_run: this.ends }, () => this.restart(sandbox));
    if (ask) requestConfirm(this, ask);
    else void this.restart(sandbox);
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
    // Each sandbox.yml row carries its own sandbox.yml chip: no extra note.
    return html`<nsb-mcp-picker .servers=${[]} .yml=${view.yml} variant=${this.variant === "panel" ? "panel" : "form"} disabled></nsb-mcp-picker>`;
  }

  private renderDialogs() {
    const ends = endsWith({ ends_with_run: this.ends });
    // With the shared bar the panel owns the one restart dialog.
    const restart = this.sharedBar
      ? nothing
      : html`<nsb-dialog
        class="restart"
        heading=${this.asking === null ? "" : mcpRestartTitle(this.asking.sandbox, this.asking.n)}
        .open=${this.asking !== null}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.restartClosed(e.detail.value)}
      >
        ${RESTART_BODY}${restartEnds(ends)}${snapshotLost({ state: this.status })} ${endsNote(ends)}
        <nsb-button slot="actions" data-close="later">Later</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="restart" ?disabled=${this.acting !== null} title=${this.acting ?? nothing}>Restart now</nsb-button>
      </nsb-dialog>`;
    return html`${restart}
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
        ${this.failure?.canRecreate === false ? nothing : endsNote(ends)}
        ${this.failure?.canRecreate === false
          ? html`<nsb-button slot="actions" variant="filled" data-close="close">Close</nsb-button>`
          : html`<nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
              <nsb-button slot="actions" variant="filled" data-close="recreate" ?disabled=${this.acting !== null} title=${this.acting ?? nothing}>Recreate</nsb-button>`}
      </nsb-dialog>`;
  }

  render() {
    if (this.loadError) {
      return this.variant === "panel"
        ? html`<nsb-disclosure quiet heading="MCP servers" persist="panel.mcp">${kitIcon("plug", "icon")}<p class="note">${this.loadError}</p></nsb-disclosure>`
        : html`<p class="note">${this.loadError}</p>`;
    }
    const view = this.view;
    if (!view) return nothing;
    if (!view.managed) return this.renderReadOnly(view);
    const bar = mcpApplyBar(view, this.servers, this.staged);
    return html`<nsb-mcp-picker
        sandbox=${this.sandbox}
        .servers=${this.servers}
        .picks=${this.staged}
        .yml=${view.yml}
        .skipped=${view.skipped_ids}
        .conflicts=${view.conflict_ids}
        agent=${view.agent ?? ""}
        variant=${this.variant === "panel" ? "panel" : "form"}
        .note=${view.supported ? "" : NO_MCP_TEXT}
        ?disabled=${!view.supported || this.busy}
        ?pending=${bar.show && view.supported}
        @change=${(e: CustomEvent<EntryPicks>) => (this.staged = e.detail)}
        @nsb-mcp-added=${() => void mcpList().then((s) => (this.servers = s), () => undefined)}
      ></nsb-mcp-picker>
      ${this.sharedBar ? this.renderDialogs() : this.renderBars(view, bar)}`;
  }

  private renderBars(view: SandboxMcpView, bar: ReturnType<typeof mcpApplyBar>) {
    return html`${view.restart_pending
        ? html`<div class="bar restart-line" role="status">
            ${barIcon("dot")}<span>${RESTART_TO_LOAD}</span>
            <nsb-button size="sm" variant="tonal" ?disabled=${this.busy || this.acting !== null} title=${this.acting ?? nothing} @click=${() => this.askRestart()}>Restart</nsb-button>
          </div>`
        : nothing}
      ${bar.show && view.supported
        ? html`<div class="bar unapplied" role="status">
            ${barIcon("dot")}<span>${unappliedText(bar.count)}</span>
            <nsb-button size="sm" variant="ghost" ?disabled=${bar.staged === 0 || this.busy} @click=${() => this.discardStaged()}>Discard</nsb-button>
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
