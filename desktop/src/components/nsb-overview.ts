import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { sandboxAction } from "../ipc/client";
import { notifyError } from "../errors";
import { ago, bytes, duration } from "../format";
import { OPEN_BELL_EVENT, needsUser, noticeStore, type Notice, type NoticeStore } from "../notices";
import { active, inUse, needs, needsLine, statesLine, type Need } from "../overview";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import { placeRows, placesRunning } from "../places";
import { projectName, projectOf, projectRows, type Project } from "../projects";
import { blocked, restartConfirm } from "../sandboxes";
import { boxSizing, pageStyles } from "../styles/shared";
import { barIcon, barIconStyles } from "./icons";
import type { OpenTerminalDetail } from "./nsb-sandbox-drawer";
import type { ViewKey } from "./nsb-rail";
import "./nsb-agent-icon";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";

/** How many lines a list shows before "Show all". */
export const ROWS = 8;
const FEW = 5;

/**
 * The Overview page: what waits on the user (sandboxes that failed or take
 * too long, and the notices that ask for something), what the agents are
 * doing, and the latest notices, with totals over them. It shows this
 * computer's sandboxes, from the shell's list. Fires `nsb-navigate`,
 * `nsb-new-agent`, `nsb-open-sandbox` (detail: its name),
 * `nsb-open-terminal` and `nsb-visible-names` (the sandboxes whose use it shows).
 */
export class NsbOverview extends LitElement {
  static properties = {
    sandboxes: { attribute: false },
    projects: { attribute: false },
    places: { attribute: false },
    metrics: { attribute: false },
    capabilities: { attribute: false },
    notices: { state: true },
    restarting: { state: true }
  };

  sandboxes: SandboxRow[] = [];
  places: readonly AddOnPlace[] = [];
  /** The known projects, or null before they are read. */
  projects: Project[] | null = null;
  metrics: Record<string, MetricsEvent> = {};
  capabilities: string[] = [];
  /** The store it follows (the app's one by default). */
  store: NoticeStore = noticeStore;
  notices: Notice[] = [];
  /** The sandboxes whose Restart was pressed here and is not answered. */
  restarting: ReadonlySet<string> = new Set();

  private unsubscribe: (() => void) | null = null;
  private lastNames = "";
  private clock: ReturnType<typeof setInterval> | undefined;

  static styles = css`
    ${boxSizing}
    ${pageStyles}
    ${barIconStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 14px;
      flex: 1;
      min-width: 0;
      min-height: 0;
      align-self: stretch;
      justify-self: stretch;
      overflow: auto;
      scrollbar-width: thin;
      container-type: inline-size;
    }
    .totals {
      flex: none;
      display: grid;
      grid-template-columns: repeat(3, minmax(0, 1fr));
      gap: 14px;
    }
    .total,
    .card {
      min-width: 0;
      border: 1px solid var(--border);
      border-radius: var(--radius-lg);
      background: var(--bg-surface);
    }
    .total {
      display: grid;
      gap: 4px;
      padding: 14px 18px;
      color: var(--text-muted);
      font: var(--fs-sm) var(--sans);
      text-align: left;
      cursor: pointer;
    }
    .total:hover {
      background: var(--wash);
    }
    .total:focus-visible,
    .name:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: 2px;
    }
    .total b {
      color: var(--text);
      font: 600 var(--fs-title)/1.2 var(--sans);
      font-variant-numeric: tabular-nums;
    }
    .total i {
      color: var(--text-muted);
      font: var(--fs-md) var(--sans);
    }
    .board {
      display: grid;
      grid-template-columns: minmax(0, 1.7fr) minmax(0, 1fr);
      align-items: start;
      gap: 14px;
    }
    .column {
      display: grid;
      gap: 14px;
      min-width: 0;
    }
    @container (max-width: 820px) {
      .board {
        grid-template-columns: minmax(0, 1fr);
      }
    }
    .card {
      padding: 14px 18px;
    }
    .card h3 {
      margin: 0 0 6px;
      font: 600 var(--fs-md) var(--sans);
      color: var(--text);
    }
    .ln {
      display: flex;
      align-items: center;
      gap: 12px;
      min-height: 50px;
      padding: 6px 0;
      border-top: 1px solid var(--border-subtle);
    }
    h3 + .ln {
      border-top: 0;
    }
    .what {
      flex: 1;
      min-width: 0;
      display: grid;
      gap: 2px;
    }
    .what b,
    .what small,
    .name {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .need .what b,
    .need .what small {
      white-space: normal;
      overflow-wrap: anywhere;
    }
    .what b,
    .name {
      color: var(--text);
      font: 500 var(--fs-md) var(--sans);
    }
    .name {
      justify-self: start;
      max-width: 100%;
      padding: 0;
      border: 0;
      background: transparent;
      cursor: pointer;
    }
    .name:hover {
      text-decoration: underline;
      text-underline-offset: 3px;
    }
    small,
    .use,
    .quiet {
      color: var(--text-muted);
      font: var(--fs-sm) var(--sans);
    }
    .use {
      flex: none;
      font-variant-numeric: tabular-nums;
      text-align: right;
    }
    svg.i.warning {
      color: var(--warn);
    }
    svg.i.error {
      color: var(--err);
    }
    svg.i.info {
      color: var(--text-muted);
    }
    svg.i.success {
      color: var(--ok);
    }
    .quiet {
      margin: 0;
      padding: 10px 0 4px;
    }
    .more {
      margin-top: 6px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.notices = this.store.items;
    this.unsubscribe = this.store.subscribe(() => (this.notices = this.store.items));
    // "5m ago" and the running times move on.
    this.clock = setInterval(() => this.requestUpdate(), 30_000);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unsubscribe?.();
    this.unsubscribe = null;
    clearInterval(this.clock);
    this.lastNames = "";
  }

  protected updated(): void {
    const names = active(this.sandboxes)
      .filter((r) => r.state === "running")
      .map((r) => r.name);
    const key = names.join("\n");
    if (key === this.lastNames) return;
    this.lastNames = key;
    this.fire<string[]>("nsb-visible-names", names);
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  /** Restart it here; one with something to lose is asked about where its details are. */
  private async restart(row: SandboxRow): Promise<void> {
    if (restartConfirm(row.name, row, async () => {}) !== null) {
      this.fire("nsb-open-sandbox", row.name);
      return;
    }
    this.restarting = new Set([...this.restarting, row.name]);
    try {
      await sandboxAction(row.name, "restart");
    } catch (err) {
      notifyError(`Could not restart ${row.name}`, err, { source: "overview" });
    } finally {
      this.restarting = new Set([...this.restarting].filter((n) => n !== row.name));
    }
  }

  private tile(label: string, value: unknown, unit: string, sub: string, to: ViewKey) {
    return html`<button class="total" @click=${() => this.fire<ViewKey>("nsb-navigate", to)}><span>${label}</span><b>${value}${unit ? html` <i>${unit}</i>` : nothing}</b><small>${sub}</small></button>`;
  }

  private renderNeed(n: Need) {
    const mark = n.kind === "notice" ? n.notice.tone : n.kind === "failed" ? "error" : "warning";
    return html`<div class="ln">
      ${barIcon(mark === "info" || mark === "success" ? "info" : "warn", `i ${mark}`)}
      <div class="what"><b>${n.title}</b>${n.text ? html`<small>${n.text}</small>` : nothing}</div>
      ${n.kind === "notice"
        ? html`${n.notice.action ? html`<nsb-button size="sm" @click=${() => n.notice.action?.run()}>${n.notice.action.label}</nsb-button>` : nothing}
            <nsb-icon-button label="Dismiss: ${n.title}" tip="Dismiss" @click=${() => this.store.dismiss(n.notice.id)}>${barIcon("x")}</nsb-icon-button>`
        : html`<nsb-button size="sm" label="Show ${n.row.name}" @click=${() => this.fire("nsb-open-sandbox", n.row.name)}>Show</nsb-button>
            ${n.kind === "failed" && this.capabilities.includes("restart")
              ? html`<nsb-button size="sm" variant="filled" label="Restart ${n.row.name}" ?loading=${this.restarting.has(n.row.name)} @click=${() => void this.restart(n.row)}>Restart</nsb-button>`
              : nothing}`}
    </div>`;
  }

  private renderActive(r: SandboxRow, now: number) {
    const m = this.metrics[r.name];
    const about = [projectOf(r) ? projectName(projectOf(r) ?? "") : null, r.branch, r.state === "running" ? null : r.state].filter(Boolean).join(" · ");
    const off = blocked("open", r);
    return html`<div class="ln">
      <nsb-agent-icon .agent=${r.agent}></nsb-agent-icon>
      <div class="what">
        <button class="name" title="Show ${r.name} in Sandboxes" @click=${() => this.fire("nsb-open-sandbox", r.name)}>${r.name}</button>
        <small title=${about || r.image}>${about || r.image}</small>
      </div>
      <span class="use">${m && r.state === "running" ? html`${Math.round(m.cpu_pct)}% CPU · ${bytes(m.mem_bytes)}<br />` : nothing}${r.started_at_ms ? `up ${duration(now - r.started_at_ms)}` : ""}</span>
      <nsb-icon-button label=${off ?? `Open terminal of ${r.name}`} tip=${off ? "" : "Open terminal"} ?disabled=${off !== null} @click=${() => this.fire<OpenTerminalDetail>("nsb-open-terminal", { name: r.name })}>${barIcon("term")}</nsb-icon-button>
    </div>`;
  }

  render() {
    const now = Date.now();
    const up = active(this.sandboxes);
    const need = needs(this.sandboxes, this.notices);
    const latest = this.notices.filter((n) => !needsUser(n));
    const use = inUse(up, this.metrics);
    const projects = projectRows(this.projects ?? [], this.sandboxes, placeRows(this.places));
    const busy = projects.filter((p) => up.some((r) => projectOf(r) === p.id) || placesRunning(p.boxes) > 0).length;
    return html`
      <div class="pagehead">
        <h2>Overview</h2>
        <span class="sub" role="status">${needsLine(need.length)}</span>
        <div class="r"><nsb-button variant="filled" @click=${() => this.fire("nsb-new-agent", {})}>${barIcon("plus")}Launch agent</nsb-button></div>
      </div>
      <section class="totals" aria-label="Totals">
        ${this.tile("Sandboxes up", up.length, `of ${this.sandboxes.length}`, statesLine(up), "sandboxes")}
        ${this.tile("In use", use.cpus, "vCPU", `${bytes(use.memory)} memory`, "sandboxes")}
        ${this.tile("Projects", projects.length, "", busy === 0 ? "none worked on now" : `${busy} worked on now`, "projects")}
      </section>
      <div class="board">
        <div class="column">
          ${need.length > 0 ? html`<section class="card need" aria-label="Needs you"><h3>Needs you</h3>${repeat(need, (n) => n.key, (n) => this.renderNeed(n))}</section>` : nothing}
          <section class="card" aria-label="What your agents are doing">
            <h3>What your agents are doing</h3>
            ${repeat(up.slice(0, ROWS), (r) => r.name, (r) => this.renderActive(r, now))}
            ${up.length > ROWS ? html`<nsb-button class="more" size="sm" @click=${() => this.fire<ViewKey>("nsb-navigate", "sandboxes")}>Show all ${up.length}</nsb-button>` : nothing}
            ${up.length === 0 ? html`<p class="quiet">Nothing is running. Start a sandbox and it appears here.</p>` : nothing}
          </section>
        </div>
        <section class="card" aria-label="Latest">
          <h3>Latest</h3>
          ${repeat(
            latest.slice(0, FEW),
            (n) => n.id,
            (n) => html`<div class="ln">${barIcon("info", `i ${n.tone}`)}<div class="what"><b title=${n.title}>${n.title}</b>${n.detail ? html`<small title=${n.detail}>${n.detail}</small>` : nothing}</div><small>${ago(n.at, now) ?? ""}</small></div>`
          )}
          ${latest.length > FEW ? html`<nsb-button class="more" size="sm" @click=${() => window.dispatchEvent(new CustomEvent(OPEN_BELL_EVENT))}>Show all ${latest.length}</nsb-button>` : nothing}
          ${latest.length === 0 ? html`<p class="quiet">Nothing has happened since the app started.</p>` : nothing}
        </section>
      </div>
    `;
  }
}

customElements.define("nsb-overview", NsbOverview);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-overview": NsbOverview;
  }
}
