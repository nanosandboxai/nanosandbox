import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { bytes, duration } from "../format";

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

/** Tooltips of sketch controls whose behaviour a later task delivers. */
export const DRAWER_SOON = {
  tabs: "Logs, Files, Snapshots and Env arrive in Task 10",
  snapshot: "Snapshots arrive in Task 10",
  fork: "Forking from a snapshot arrives in Task 10",
  logs: "Log streaming arrives with the Logs tab (Task 10)."
} as const;

/** The detail tabs (sketch `.dtabs`); only Overview exists before Task 10. */
export const DRAWER_TABS = ["Overview", "Logs", "Files", "Snapshots", "Env"] as const;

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
 * The state's main actions, as the sketch lays them out (row: `▸ ⏸ ✕` for a
 * running sandbox, `↻ ✕` for a stopped one; the drawer: Pause/Kill). An action
 * the runtime lacks is shown disabled with the reason; Stop lives in the
 * drawer's ⋯ menu.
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

/** The glyph a table row shows for an action (sketch `.rowact`). */
export const ACTION_GLYPH: Record<SandboxAction | "open", string> = {
  open: "▸",
  stop: "■",
  pause: "⏸",
  resume: "▶",
  restart: "↻",
  kill: "✕",
  remove: "✕"
};

/**
 * The 420 px sandbox detail drawer (sketch screen 2 `.drawer`): header with
 * Open terminal and a ⋯ menu (Stop, Close), the tabs (Overview; the rest
 * arrive in Task 10), metric cards, facts, recent logs and the actions.
 * Fires `nsb-action`, `nsb-open-terminal` and `nsb-close`.
 */
export class NsbSandboxDrawer extends LitElement {
  static properties = {
    row: { attribute: false },
    metrics: { attribute: false },
    capabilities: { attribute: false },
    now: { type: Number },
    menuOpen: { state: true }
  };

  menuOpen = false;
  row: SandboxRow | null = null;
  metrics: MetricsEvent | null = null;
  capabilities: string[] = [];
  now = Date.now();

  static styles = css`
    ${boxSizing}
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
    .dtabs span {
      padding-bottom: 8px;
    }
    .dtabs span.on {
      color: var(--text);
      border-bottom: 2px solid var(--accent);
    }
    .dtabs span[aria-disabled="true"] {
      cursor: default;
    }
    .dbody {
      padding: 14px 16px;
      display: flex;
      flex-direction: column;
      gap: 14px;
      overflow: auto;
      min-height: 0;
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
    .kv {
      display: grid;
      grid-template-columns: auto 1fr;
      gap: 3px 10px;
      font-size: 12px;
    }
    .kv span:nth-child(odd) {
      color: var(--text-muted);
    }
    .kv span:nth-child(even) {
      overflow-wrap: anywhere;
    }
    .mono {
      font: 11.5px var(--mono);
      color: var(--text-subtle);
    }
    h4 {
      margin: 0 0 6px;
      font-size: 11px;
      color: var(--text-muted);
      text-transform: uppercase;
      letter-spacing: 0.06em;
      font-weight: 600;
    }
    .logs {
      font: 11.5px/1.6 var(--mono);
      background: var(--bg-term);
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 8px 10px;
      color: var(--text-muted);
      white-space: pre-wrap;
      overflow: hidden;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: var(--bg-elevated);
      color: var(--text);
      border-radius: 6px;
      padding: 5px 10px;
      font: 500 12px var(--sans);
      cursor: pointer;
      white-space: nowrap;
    }
    .btn.primary {
      background: var(--accent);
      border-color: var(--accent);
      color: #1a0a0c;
    }
    .btn.danger {
      color: var(--err);
    }
    .btn:disabled {
      opacity: 0.5;
      cursor: default;
    }
    /* Shown as the sketch draws it; inert until the task named in its title. */
    .btn.soon:disabled {
      opacity: 1;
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

  render() {
    const row = this.row;
    if (!row) return nothing;
    const m = this.metrics;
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
              <button class="btn" aria-label="More actions" aria-haspopup="menu" @click=${() => (this.menuOpen = !this.menuOpen)}>⋯</button>
              ${this.renderMenu(row)}
            </span>
          </span>
        </div>
        <div class="sub">${subtitle.length > 0 ? subtitle.join(" · ") : row.image}</div>
      </div>
      <div class="dtabs" role="tablist">
        ${DRAWER_TABS.map((t, i) =>
          i === 0
            ? html`<span class="on" role="tab" aria-selected="true">${t}</span>`
            : html`<span role="tab" aria-selected="false" aria-disabled="true" title=${DRAWER_SOON.tabs}>${t}</span>`
        )}
      </div>
      <div class="dbody">
        <div class="cards">
          <div class="card"><div class="l">CPU</div><div class="v">${live && m ? `${Math.round(m.cpu_pct)}%` : "—"}</div></div>
          <div class="card"><div class="l">Memory</div><div class="v">${live && m ? bytes(m.mem_bytes) : "—"}</div></div>
          <div class="card"><div class="l">Disk</div><div class="v">${m ? bytes(m.disk_bytes) : "—"}</div></div>
        </div>
        <div class="kv">${this.facts(row).map(([k, v]) => html`<span>${k}</span><span>${v}</span>`)}</div>
        <div>
          <h4>Recent logs</h4>
          <div class="logs">${DRAWER_SOON.logs}</div>
        </div>
        <div class="actions">
          <button class="btn soon" disabled title=${DRAWER_SOON.snapshot}>Snapshot</button>
          <button class="btn soon" disabled title=${DRAWER_SOON.fork}>Fork</button>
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
      </div>
    `;
  }
}

customElements.define("nsb-sandbox-drawer", NsbSandboxDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-drawer": NsbSandboxDrawer;
  }
}
