import { LitElement, css, html, nothing } from "lit";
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

/** Which actions the drawer/table offer for a row, given helper capabilities. */
export function availableActions(row: SandboxRow, capabilities: readonly string[]): SandboxAction[] {
  const pause = capabilities.includes("pause");
  const restart = capabilities.includes("restart");
  switch (row.state) {
    case "running":
      return ["stop", ...(pause ? (["pause"] as const) : []), "kill"];
    case "starting":
      return ["kill"];
    case "paused":
      return [...(pause ? (["resume"] as const) : []), "kill"];
    case "stopped":
    case "error":
      return [...(restart ? (["restart"] as const) : []), "remove"];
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

/**
 * Overview tab of the detail drawer. Fires `nsb-action`, `nsb-open-terminal`
 * and `nsb-close`.
 */
export class NsbSandboxDrawer extends LitElement {
  static properties = {
    row: { attribute: false },
    metrics: { attribute: false },
    capabilities: { attribute: false },
    now: { type: Number }
  };

  row: SandboxRow | null = null;
  metrics: MetricsEvent | null = null;
  capabilities: string[] = [];
  now = Date.now();

  static styles = css`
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
      width: 8px;
      height: 8px;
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
    .dbody {
      padding: 14px 16px;
      display: flex;
      flex-direction: column;
      gap: 14px;
      overflow: auto;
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
      word-break: break-all;
    }
    .mono {
      font: 11.5px var(--mono);
    }
    .btn {
      border: 1px solid var(--border);
      background: transparent;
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
    .actions {
      display: flex;
      gap: 6px;
      flex-wrap: wrap;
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
            <button class="btn" aria-label="Close details" @click=${() => this.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }))}>✕</button>
          </span>
        </div>
        <div class="sub">${subtitle.length > 0 ? subtitle.join(" · ") : row.image}</div>
      </div>
      <div class="dtabs"><span class="on">Overview</span></div>
      <div class="dbody">
        <div class="cards">
          <div class="card"><div class="l">CPU</div><div class="v">${live && m ? `${Math.round(m.cpu_pct)}%` : "—"}</div></div>
          <div class="card"><div class="l">Memory</div><div class="v">${live && m ? bytes(m.mem_bytes) : "—"}</div></div>
          <div class="card"><div class="l">Disk</div><div class="v">${m ? bytes(m.disk_bytes) : "—"}</div></div>
        </div>
        <div class="kv">${this.facts(row).map(([k, v]) => html`<span>${k}</span><span class="mono">${v}</span>`)}</div>
        <div class="actions">
          ${availableActions(row, this.capabilities).map(
            (a) => html`<button class="btn ${a === "kill" || a === "remove" ? "danger" : ""}" @click=${() => this.emit(a)}>${ACTION_LABEL[a]}</button>`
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
