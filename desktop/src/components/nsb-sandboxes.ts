import { LitElement, css, html, nothing } from "lit";
import { sandboxAction, sandboxesPruneStopped, toApiError } from "../ipc/client";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { SandboxesPatch } from "../ipc/bindings/SandboxesPatch";
import { bytes, duration } from "../format";
import {
  FILTERS,
  applyPatch,
  filterRows,
  isStopped,
  runningCount,
  type SandboxFilter
} from "../sandboxes";
import { ACTION_LABEL, availableActions, dotClass, type SandboxActionDetail } from "./nsb-sandbox-drawer";
import "./nsb-sandbox-drawer";

interface Confirm {
  title: string;
  body: string;
  label: string;
  run: () => Promise<void>;
}

/** Actions that destroy state and need a confirmation first. */
export function needsConfirm(action: SandboxAction): boolean {
  return action === "kill" || action === "remove";
}

/**
 * Sandboxes table + detail drawer. Fires `nsb-visible-names` (detail: names
 * whose live metrics are wanted) whenever the visible running rows change.
 */
export class NsbSandboxes extends LitElement {
  static properties = {
    rows: { attribute: false },
    metrics: { attribute: false },
    capabilities: { attribute: false },
    filter: {},
    query: {},
    selected: {},
    now: { type: Number },
    confirm: { state: true },
    notice: { state: true }
  };

  rows: SandboxRow[] = [];
  metrics: Record<string, MetricsEvent> = {};
  capabilities: string[] = [];
  filter: SandboxFilter = "all";
  query = "";
  selected: string | null = null;
  now = Date.now();
  confirm: Confirm | null = null;
  notice: string | null = null;

  private lastNames = "";
  private tick: ReturnType<typeof setInterval> | null = null;

  static styles = css`
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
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
      gap: 8px;
    }
    .filters {
      display: flex;
      gap: 8px;
      padding: 0 16px 10px;
      align-items: center;
    }
    input {
      border: 1px solid var(--border);
      background: var(--bg-input);
      border-radius: 6px;
      padding: 5px 10px;
      color: var(--text);
      font: 12px var(--sans);
      min-width: 220px;
    }
    input:focus-visible {
      outline: 1px solid var(--border-focus);
    }
    .seg {
      display: flex;
      border: 1px solid var(--border);
      border-radius: 6px;
      overflow: hidden;
    }
    .seg button {
      padding: 4px 10px;
      font: 12px var(--sans);
      color: var(--text-muted);
      background: transparent;
      border: 0;
      cursor: pointer;
    }
    .seg button.on {
      background: var(--bg-elevated);
      color: var(--text);
    }
    .split {
      flex: 1;
      display: grid;
      grid-template-columns: 1fr;
      min-height: 0;
    }
    .split.open {
      grid-template-columns: 1fr 420px;
    }
    .tablewrap {
      overflow: auto;
      padding: 0 4px;
      min-width: 0;
    }
    table {
      width: 100%;
      border-collapse: collapse;
      font-size: 12.5px;
    }
    th {
      text-align: left;
      font-weight: 500;
      color: var(--text-muted);
      font-size: 11.5px;
      padding: 7px 12px;
      border-bottom: 1px solid var(--border);
    }
    td {
      padding: 9px 12px;
      border-bottom: 1px solid var(--border-subtle);
      white-space: nowrap;
    }
    tbody tr {
      cursor: pointer;
    }
    tbody tr:hover td {
      background: rgba(255, 255, 255, 0.02);
    }
    tr.sel td {
      background: rgba(var(--accent-rgb), 0.06);
    }
    .mono {
      font: 11.5px var(--mono);
      color: var(--text-subtle);
    }
    .muted {
      color: var(--text-muted);
    }
    .st {
      display: inline-flex;
      align-items: center;
      gap: 6px;
    }
    .dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: var(--ok);
      display: inline-block;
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
    .rowact {
      display: flex;
      gap: 8px;
      justify-content: flex-end;
    }
    .rowact button,
    .btn {
      border: 1px solid var(--border);
      background: transparent;
      color: var(--text);
      border-radius: 6px;
      padding: 3px 8px;
      font: 500 11.5px var(--sans);
      cursor: pointer;
    }
    .btn {
      padding: 5px 10px;
      font-size: 12px;
    }
    .rowact button.danger,
    .btn.danger {
      color: var(--err);
    }
    .btn:disabled {
      opacity: 0.5;
      cursor: default;
    }
    .empty {
      padding: 40px 16px;
      text-align: center;
      color: var(--text-muted);
      font-size: 12.5px;
    }
    .notice {
      margin: 0 16px 10px;
      padding: 6px 10px;
      border-radius: 6px;
      font-size: 12px;
      background: rgba(241, 76, 76, 0.1);
      color: var(--err);
    }
    .scrim {
      position: absolute;
      inset: 0;
      background: var(--scrim);
      display: flex;
      justify-content: center;
      align-items: flex-start;
      padding-top: 90px;
      z-index: 5;
    }
    .dialog {
      width: 380px;
      background: var(--bg-surface);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 16px 18px;
      box-shadow: 0 24px 60px rgba(0, 0, 0, 0.6);
    }
    .dialog h3 {
      margin: 0 0 6px;
      font-size: 15px;
    }
    .dialog p {
      margin: 0 0 14px;
      color: var(--text-subtle);
      font-size: 12.5px;
    }
    .dialog .row {
      display: flex;
      justify-content: flex-end;
      gap: 8px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.tick = setInterval(() => (this.now = Date.now()), 5000);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    if (this.tick) clearInterval(this.tick);
    this.tick = null;
  }

  /** Apply a backend patch to the rows (the shell does the same to its copy). */
  applyPatch(patch: SandboxesPatch): void {
    this.rows = applyPatch(this.rows, patch);
  }

  get visibleRows(): SandboxRow[] {
    return filterRows(this.rows, this.filter, this.query);
  }

  protected updated(): void {
    const names = [
      ...new Set([
        ...this.visibleRows.filter((r) => r.state === "running").map((r) => r.name),
        ...(this.selected ? [this.selected] : [])
      ])
    ];
    const key = names.join("\n");
    if (key !== this.lastNames) {
      this.lastNames = key;
      this.dispatchEvent(new CustomEvent<string[]>("nsb-visible-names", { detail: names, bubbles: true, composed: true }));
    }
  }

  /** Ask for confirmation when the action is destructive, else run it. */
  requestAction(name: string, action: SandboxAction): void {
    if (!needsConfirm(action)) {
      void this.run(() => sandboxAction(name, action));
      return;
    }
    this.confirm = {
      title: `${ACTION_LABEL[action]} ${name}?`,
      body:
        action === "remove"
          ? "The sandbox and its state are deleted. This cannot be undone."
          : "The sandbox is stopped immediately without a graceful shutdown.",
      label: ACTION_LABEL[action],
      run: () => sandboxAction(name, action)
    };
  }

  /** Confirm, then remove every stopped/error sandbox. */
  requestPrune(): void {
    const n = this.rows.filter(isStopped).length;
    if (n === 0) return;
    this.confirm = {
      title: "Prune stopped sandboxes?",
      body: `${n} stopped ${n === 1 ? "sandbox is" : "sandboxes are"} removed. This cannot be undone.`,
      label: "Prune",
      run: async () => {
        const report = await sandboxesPruneStopped();
        if (report.failed.length > 0) {
          const detail = report.failed.map((f) => `${f.name} (${f.error.message})`).join("; ");
          throw { code: "Internal", message: `Removed ${report.removed.length}, failed ${report.failed.length}: ${detail}` };
        }
      }
    };
  }

  private async run(fn: () => Promise<void>): Promise<void> {
    this.notice = null;
    try {
      await fn();
    } catch (err) {
      this.notice = toApiError(err).message;
    }
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (c) await this.run(c.run);
  }

  private renderRow(row: SandboxRow) {
    const m = this.metrics[row.name];
    const live = row.state === "running";
    const agent = row.agent ? [row.agent, row.model].filter(Boolean).join(" · ") : row.image;
    const status = isStopped(row) && row.exit_code !== null ? `${row.state} ${row.exit_code}` : row.state;
    const uptime = (live || row.state === "starting") && row.started_at_ms !== null ? duration(this.now - row.started_at_ms) : "—";
    return html`<tr class=${row.name === this.selected ? "sel" : ""} @click=${() => (this.selected = row.name)}>
      <td><b>${row.name}</b></td>
      <td><span class="mono">${agent}</span></td>
      <td><span class="st"><span class="dot ${dotClass(row.state)}"></span>${status}</span></td>
      <td class=${live && m ? "" : "muted"}>${live && m ? `${Math.round(m.cpu_pct)}%` : "—"}</td>
      <td class=${live && m ? "" : "muted"}>${live && m ? bytes(m.mem_bytes) : "—"}</td>
      <td class=${row.ports.length > 0 ? "" : "muted"}><span class="mono">${row.ports.length > 0 ? row.ports.join(", ") : "—"}</span></td>
      <td>${uptime}</td>
      <td @click=${(e: Event) => e.stopPropagation()}>
        <span class="rowact">
          ${availableActions(row, this.capabilities).map(
            (a) => html`<button class=${a === "kill" || a === "remove" ? "danger" : ""} title="${ACTION_LABEL[a]} ${row.name}" @click=${() => this.requestAction(row.name, a)}>${ACTION_LABEL[a]}</button>`
          )}
        </span>
      </td>
    </tr>`;
  }

  private renderConfirm() {
    const c = this.confirm;
    if (!c) return nothing;
    return html`<div class="scrim" @click=${() => (this.confirm = null)}>
      <div class="dialog" role="alertdialog" aria-label=${c.title} @click=${(e: Event) => e.stopPropagation()}>
        <h3>${c.title}</h3>
        <p>${c.body}</p>
        <div class="row">
          <button class="btn" @click=${() => (this.confirm = null)}>Cancel</button>
          <button class="btn danger" @click=${() => void this.confirmed()}>${c.label}</button>
        </div>
      </div>
    </div>`;
  }

  render() {
    const rows = this.visibleRows;
    const selected = this.rows.find((r) => r.name === this.selected) ?? null;
    const stopped = this.rows.filter(isStopped).length;
    return html`
      <div class="pagehead">
        <h2>Sandboxes</h2>
        <span class="sub">${this.rows.length} total · ${runningCount(this.rows)} running</span>
        <div class="r">
          <button class="btn" ?disabled=${stopped === 0} @click=${() => this.requestPrune()}>Prune stopped</button>
        </div>
      </div>
      <div class="filters">
        <input
          type="search"
          placeholder="Filter by name, agent, label…"
          aria-label="Filter sandboxes"
          .value=${this.query}
          @input=${(e: Event) => (this.query = (e.target as HTMLInputElement).value)}
        />
        <div class="seg" role="group" aria-label="State filter">
          ${FILTERS.map(
            (f) => html`<button class=${f.key === this.filter ? "on" : ""} aria-pressed=${f.key === this.filter} @click=${() => (this.filter = f.key)}>${f.label}</button>`
          )}
        </div>
      </div>
      ${this.notice ? html`<div class="notice" role="alert">${this.notice}</div>` : nothing}
      <div class="split ${selected ? "open" : ""}">
        <div class="tablewrap">
          ${rows.length === 0
            ? html`<div class="empty">${this.rows.length === 0 ? "No sandboxes yet." : "No sandboxes match this filter."}</div>`
            : html`<table>
                <thead><tr><th>Name</th><th>Agent / image</th><th>State</th><th>CPU</th><th>Mem</th><th>Ports</th><th>Uptime</th><th></th></tr></thead>
                <tbody>${rows.map((r) => this.renderRow(r))}</tbody>
              </table>`}
        </div>
        ${selected
          ? html`<nsb-sandbox-drawer
              .row=${selected}
              .metrics=${this.metrics[selected.name] ?? null}
              .capabilities=${this.capabilities}
              .now=${this.now}
              @nsb-action=${(e: CustomEvent<SandboxActionDetail>) => this.requestAction(e.detail.name, e.detail.action)}
              @nsb-close=${() => (this.selected = null)}
            ></nsb-sandbox-drawer>`
          : nothing}
      </div>
      ${this.renderConfirm()}
    `;
  }
}

customElements.define("nsb-sandboxes", NsbSandboxes);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandboxes": NsbSandboxes;
  }
}
