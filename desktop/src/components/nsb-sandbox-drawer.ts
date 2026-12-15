import { LitElement, css, html, nothing } from "lit";
import { notify, type NotifyOptions } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { logsRecent, sandboxFork, snapshotCreate } from "../ipc/client";
import type { LogLineDto } from "../ipc/bindings/LogLineDto";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { bytes, duration } from "../format";
import { RECENT_LOG_LINES, formatLogLine, visibleTabs, type DrawerTab } from "../drawer";
import { drawerStyles } from "./drawer.styles";
import { barIcon, type BarIconName } from "./icons";
import { shortId } from "./nsb-drawer-snapshots";
import "./nsb-drawer-env";
import "./nsb-drawer-files";
import "./nsb-drawer-logs";
import type { NsbDrawerLogs } from "./nsb-drawer-logs";
import "./nsb-drawer-snapshots";
import "./nsb-sandbox-mcp";
import "./nsb-sandbox-skills";

/** Detail of `nsb-open-terminal`: the sandbox to open a terminal in. */
export interface OpenTerminalDetail {
  name: string;
}

export interface SandboxActionDetail {
  name: string;
  action: SandboxAction;
}

/** Status-dot modifier class for a row state. */
export function dotClass(state: SandboxRow["state"]): string {
  switch (state) {
    case "running":
      return "";
    case "starting":
    case "paused":
      return "w";
    case "error":
      return "e";
    case "stopped":
      return "i";
  }
}

export const ACTION_LABEL: Record<SandboxAction, string> = {
  stop: "Stop",
  kill: "Kill",
  pause: "Pause",
  resume: "Resume",
  restart: "Restart",
  remove: "Remove"
};

/** One action button: a sandbox action, or opening its terminal. */
export interface ActionButton {
  action: SandboxAction | "open";
  label: string;
  /** Why it is unavailable (shown as its tooltip), if it is. */
  disabled: string | null;
}

const OPEN: ActionButton = { action: "open", label: "Open terminal", disabled: null };

function needsCap(action: SandboxAction, capabilities: readonly string[], cap: string): ActionButton {
  const label = ACTION_LABEL[action];
  const ok = capabilities.includes(cap);
  return { action, label, disabled: ok ? null : `${label} needs a runtime with the \`${cap}\` capability` };
}

/**
 * The state's main actions, as the sketch lays them out (row: open, pause,
 * kill icons for a running sandbox, restart and remove for a stopped one; the
 * drawer: Pause/Kill). An action the runtime lacks is shown disabled with the
 * reason; Stop lives in the drawer's More menu.
 */
export function primaryActions(row: SandboxRow, capabilities: readonly string[]): ActionButton[] {
  const kill: ActionButton = { action: "kill", label: ACTION_LABEL.kill, disabled: null };
  switch (row.state) {
    case "running":
      return [needsCap("pause", capabilities, "pause"), kill];
    case "starting":
      return [kill];
    case "paused":
      return [needsCap("resume", capabilities, "pause"), kill];
    case "stopped":
    case "error":
      return [needsCap("restart", capabilities, "restart"), { action: "remove", label: ACTION_LABEL.remove, disabled: null }];
  }
}

/** Row actions: open terminal (running only), then the primary actions. */
export function rowActions(row: SandboxRow, capabilities: readonly string[]): ActionButton[] {
  return [...(row.state === "running" ? [OPEN] : []), ...primaryActions(row, capabilities)];
}

/** The icon a table row shows for an action (sketch `.rowact`, icons.ts). */
export const ACTION_ICON: Record<SandboxAction | "open", BarIconName> = {
  open: "chevRight",
  stop: "stop",
  pause: "pause",
  resume: "play",
  restart: "refresh",
  kill: "x",
  remove: "x"
};

/**
 * The 420 px sandbox detail drawer (sketch screen 2 `.drawer`): header with
 * Open terminal and a More menu (Stop, Close), the tabs (Overview · Logs ·
 * Files · Snapshots · Env · Skills — each hidden when the runtime lacks its
 * capability), and on Overview the metric cards, facts, recent logs and the
 * Snapshot / Fork / Pause / Kill actions. Fires `nsb-action`,
 * `nsb-open-terminal` and `nsb-close`; tabs fire `nsb-confirm` for
 * destructive actions.
 */
export class NsbSandboxDrawer extends LitElement {
  static properties = {
    row: { attribute: false },
    metrics: { attribute: false },
    capabilities: { attribute: false },
    now: { type: Number },
    tab: {},
    logTail: { attribute: false },
    menuOpen: { state: true },
    recent: { state: true },
    error: { state: true },
    busy: { state: true }
  };

  menuOpen = false;
  row: SandboxRow | null = null;
  metrics: MetricsEvent | null = null;
  capabilities: string[] = [];
  now = Date.now();
  tab: DrawerTab = "overview";
  /** History lines the Logs tab starts with (`/logs n`); null = the default. */
  logTail: number | null = null;
  /** The Overview's Recent logs (null until loaded). */
  recent: LogLineDto[] | null = null;
  /** Why the Overview's Recent logs could not be read (a page state). */
  error: string | null = null;
  busy = false;

  /** The sandbox whose Recent logs are shown ("" = load again). */
  private recentFor = "";
  /** The sandbox the Overview's result line belongs to. */
  private shownFor = "";

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      border-left: 1px solid var(--border);
      background: var(--bg-surface);
    }
    .dh {
      padding: 14px 16px 0;
    }
    .t {
      display: flex;
      align-items: center;
      gap: 8px;
    }
    h3 {
      margin: 0;
      font-size: 15px;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .t .r {
      margin-left: auto;
      display: flex;
      gap: 6px;
    }
    .sub {
      color: var(--text-muted);
      font-size: 12px;
      margin-top: 4px;
    }
    .dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: var(--ok);
      flex: none;
    }
    .dot.w {
      background: var(--warn);
    }
    .dot.e {
      background: var(--err);
    }
    .dot.i {
      background: var(--idle);
    }
    .dtabs {
      display: flex;
      gap: 14px;
      padding: 10px 16px 0;
      border-bottom: 1px solid var(--border-subtle);
      font-size: 12.5px;
      color: var(--text-muted);
    }
    .dtabs button {
      padding: 0 0 8px;
      border: 0;
      border-bottom: 2px solid transparent;
      margin-bottom: -1px;
      background: transparent;
      color: inherit;
      font: inherit;
      cursor: pointer;
    }
    .dtabs button:hover {
      color: var(--text-subtle);
    }
    .dtabs button.on {
      color: var(--text);
      border-bottom-color: var(--accent);
    }
    .dbody {
      padding: 14px 16px;
      display: flex;
      flex-direction: column;
      gap: 14px;
      overflow: auto;
      min-height: 0;
      flex: 1;
    }
    .cards {
      display: grid;
      grid-template-columns: 1fr 1fr 1fr;
      gap: 8px;
    }
    .card {
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 10px;
      background: var(--bg-elevated);
    }
    .card .l {
      font-size: 11px;
      color: var(--text-muted);
    }
    .card .v {
      font-size: 17px;
      font-weight: 600;
      margin-top: 2px;
    }
    .actions {
      display: flex;
      gap: 6px;
      flex-wrap: wrap;
    }
    .more {
      position: relative;
    }
    .menu {
      position: absolute;
      top: 30px;
      right: 0;
      z-index: 5;
      min-width: 140px;
      display: flex;
      flex-direction: column;
      padding: 4px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--bg-elevated);
      box-shadow: 0 8px 24px rgba(0, 0, 0, 0.35);
    }
    .menu button {
      text-align: left;
      border: 0;
      border-radius: 4px;
      background: transparent;
      color: var(--text);
      padding: 5px 8px;
      font: 12px var(--sans);
      cursor: pointer;
    }
    .menu button:hover {
      background: var(--bg-input);
    }
  `;

  private has(cap: string): boolean {
    return this.capabilities.includes(cap);
  }

  protected willUpdate(): void {
    const name = this.row?.name ?? "";
    if (name !== this.shownFor) {
      this.shownFor = name;
      this.error = null;
    }
    // A tab the runtime cannot serve falls back to Overview.
    if (!visibleTabs(this.capabilities).some((t) => t.key === this.tab)) this.tab = "overview";
    // Coming back to Overview shows fresh Recent logs.
    if (this.tab !== "overview") this.recentFor = "";
    if (this.tab === "overview" && name && name !== this.recentFor) {
      this.recentFor = name;
      void this.loadRecent(name);
    }
  }

  /** `/logs n`: show the Logs tab, starting with the last `tail` lines. */
  async showLogs(tail: number): Promise<void> {
    const already = this.tab === "logs";
    this.logTail = tail;
    this.tab = "logs";
    await this.updateComplete;
    // A Logs tab already showing keeps its stream: start it over with the new tail.
    if (already) this.renderRoot.querySelector<NsbDrawerLogs>("nsb-drawer-logs")?.restart();
  }

  private async loadRecent(name: string): Promise<void> {
    this.recent = null;
    if (!this.has("logs")) return;
    try {
      const lines = await logsRecent(name, RECENT_LOG_LINES);
      if (this.row?.name === name) this.recent = lines;
    } catch (err) {
      if (this.row?.name === name) this.error = `Recent logs: ${errorText(err)}`;
    }
  }

  private emit(action: SandboxAction) {
    if (!this.row) return;
    this.dispatchEvent(
      new CustomEvent<SandboxActionDetail>("nsb-action", {
        detail: { name: this.row.name, action },
        bubbles: true,
        composed: true
      })
    );
  }

  private openTerminal(name: string) {
    this.dispatchEvent(
      new CustomEvent<OpenTerminalDetail>("nsb-open-terminal", {
        detail: { name },
        bubbles: true,
        composed: true
      })
    );
  }

  private facts(row: SandboxRow): [string, string][] {
    const out: [string, string][] = [["image", row.image], ["state", row.state]];
    if (row.exit_code !== null) out.push(["exit code", String(row.exit_code)]);
    if (row.started_at_ms !== null) {
      out.push(["started", new Date(row.started_at_ms).toLocaleString()]);
      if (row.state === "running") out.push(["uptime", duration(this.now - row.started_at_ms)]);
    }
    if (row.project) out.push(["project", row.project]);
    if (row.branch) out.push(["branch", row.branch]);
    out.push(["ports", row.ports.length > 0 ? row.ports.join(", ") : "none published"]);
    for (const [k, v] of Object.entries(row.labels)) out.push([k, v]);
    return out;
  }

  private close(): void {
    this.menuOpen = false;
    this.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
  }

  /** Run an Overview action and notify its outcome (`doing` titles a failure). */
  private async act(doing: string, fn: () => Promise<NotifyOptions>): Promise<void> {
    this.busy = true;
    try {
      notify(await fn());
    } catch (err) {
      notifyError(doing, err, { source: "sandbox-drawer" });
    } finally {
      this.busy = false;
    }
  }

  private snapshot(name: string): void {
    void this.act(`Could not snapshot ${name}`, async () => ({
      tone: "success",
      title: `Snapshot ${shortId((await snapshotCreate(name)).id)} created`,
      detail: "See the Snapshots tab.",
      source: "sandbox-drawer"
    }));
  }

  private fork(name: string): void {
    void this.act(`Could not fork ${name}`, async () => ({
      tone: "success",
      title: `Forked into ${await sandboxFork(name)}`,
      detail: "The fork is stopped.",
      source: "sandbox-drawer"
    }));
  }

  private renderMenu(row: SandboxRow) {
    if (!this.menuOpen) return nothing;
    return html`<div class="menu" role="menu">
      ${row.state === "running"
        ? html`<button
            role="menuitem"
            @click=${() => {
              this.menuOpen = false;
              this.emit("stop");
            }}
          >
            Stop
          </button>`
        : nothing}
      <button role="menuitem" @click=${() => this.close()}>Close details</button>
    </div>`;
  }

  private renderOverview(row: SandboxRow) {
    const m = this.metrics;
    const live = row.state === "running";
    const snapshots = this.has("snapshots");
    return html`
      <div class="cards">
        <div class="card"><div class="l">CPU</div><div class="v">${live && m ? `${Math.round(m.cpu_pct)}%` : "—"}</div></div>
        <div class="card"><div class="l">Memory</div><div class="v">${live && m ? bytes(m.mem_bytes) : "—"}</div></div>
        <div class="card"><div class="l">Disk</div><div class="v">${m ? bytes(m.disk_bytes) : "—"}</div></div>
      </div>
      <div class="kv">${this.facts(row).map(([k, v]) => html`<span>${k}</span><span>${v}</span>`)}</div>
      ${this.has("logs")
        ? html`<div>
            <h4>Recent logs</h4>
            <div class="logs">${this.recent === null
                ? html`<span class="muted">Loading…</span>`
                : this.recent.length === 0
                  ? html`<span class="muted">No log lines yet.</span>`
                  : this.recent.map(formatLogLine).join("\n")}</div>
          </div>`
        : nothing}
      <div class="actions">
        ${snapshots
          ? html`<button class="btn" ?disabled=${this.busy} title="Snapshot ${row.name} now" @click=${() => this.snapshot(row.name)}>Snapshot</button>
              <button class="btn" ?disabled=${this.busy} title="Snapshot ${row.name} and fork it into a new sandbox" @click=${() => this.fork(row.name)}>Fork</button>`
          : nothing}
        ${primaryActions(row, this.capabilities).map(
          (a) => html`<button
            class="btn ${a.action === "kill" || a.action === "remove" ? "danger" : ""}"
            ?disabled=${a.disabled !== null}
            title=${a.disabled ?? `${a.label} ${row.name}`}
            @click=${() => a.action !== "open" && this.emit(a.action)}
          >
            ${a.label}
          </button>`
        )}
      </div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
    `;
  }

  private renderTab(row: SandboxRow) {
    switch (this.tab) {
      case "overview":
        return this.renderOverview(row);
      case "logs":
        return html`<nsb-drawer-logs .sandbox=${row.name} .tail=${this.logTail}></nsb-drawer-logs>`;
      case "files":
        return html`<nsb-drawer-files .sandbox=${row.name} .capabilities=${this.capabilities}></nsb-drawer-files>`;
      case "snapshots":
        return html`<nsb-drawer-snapshots .sandbox=${row.name} .state=${row.state} .now=${this.now}></nsb-drawer-snapshots>`;
      case "env":
        return html`<nsb-drawer-env .sandbox=${row.name}></nsb-drawer-env>`;
      case "skills":
        return html`<nsb-sandbox-skills variant="drawer" .sandbox=${row.name} .status=${row.state}></nsb-sandbox-skills>`;
      case "mcp":
        return html`<nsb-sandbox-mcp variant="drawer" .sandbox=${row.name} .status=${row.state}></nsb-sandbox-mcp>`;
    }
  }

  render() {
    const row = this.row;
    if (!row) return nothing;
    const subtitle = [row.agent, row.model, row.branch, row.project].filter((v): v is string => !!v);
    const live = row.state === "running";
    return html`
      <div class="dh">
        <div class="t">
          <span class="dot ${dotClass(row.state)}"></span>
          <h3>${row.name}</h3>
          <span class="r">
            <button
              class="btn primary"
              ?disabled=${!live}
              title=${live ? "Open a terminal in this sandbox" : "The sandbox is not running"}
              @click=${() => this.openTerminal(row.name)}
            >
              Open terminal
            </button>
            <span class="more">
              <button class="btn" aria-label="More actions" title="More actions" aria-haspopup="menu" @click=${() => (this.menuOpen = !this.menuOpen)}>${barIcon("more")}</button>
              ${this.renderMenu(row)}
            </span>
          </span>
        </div>
        <div class="sub">${subtitle.length > 0 ? subtitle.join(" · ") : row.image}</div>
      </div>
      <div class="dtabs" role="tablist">
        ${visibleTabs(this.capabilities).map(
          (t) => html`<button role="tab" class=${t.key === this.tab ? "on" : ""} aria-selected=${t.key === this.tab} @click=${() => (this.tab = t.key)}>
            ${t.label}
          </button>`
        )}
      </div>
      <div class="dbody">${this.renderTab(row)}</div>
    `;
  }
}

customElements.define("nsb-sandbox-drawer", NsbSandboxDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-drawer": NsbSandboxDrawer;
  }
}
