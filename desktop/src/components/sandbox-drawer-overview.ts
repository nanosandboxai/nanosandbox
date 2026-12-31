import { LitElement, css, html, nothing } from "lit";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/card";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/skeleton";
import "@nanosandbox/ui/sparkline";
import "@nanosandbox/ui/tooltip";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { projectName, projectOf, repositoriesOf } from "../projects";
import { boxSizing } from "../styles/shared";
import { logsRecent, sandboxDetails } from "../ipc/client";
import type { LastRun } from "../ipc/bindings/LastRun";
import type { LogLineDto } from "../ipc/bindings/LogLineDto";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxDetails } from "../ipc/bindings/SandboxDetails";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { bytes } from "../format";
import { size } from "../drawer";
import {
  RECENT_LINES,
  RECENT_REFRESH_MS,
  SKELETON_AFTER_MS,
  recentLine,
  resourcesText,
  span,
  tilde,
  whenText,
  type UsageSample
} from "../sandbox-drawer";
import { barIcon, barIconStyles, kitIcon } from "./icons";

const SOURCE = "sandbox-drawer";

/**
 * The Sandboxes drawer's Overview (sketch 2c / 2c′ / 2c‴): live usage with
 * sparklines while running, a Last run card when stopped, the details list
 * (Image, Project with click-to-copy, Resources, Ports, folded Labels) and
 * the last {@link RECENT_LINES} log lines (re-read every 5 s while it runs;
 * from the log file when no supervisor answers), with Open Logs tab under
 * them. Fires `nsb-open-logs` (bubbling, composed) for that button.
 */
export class NsbSandboxOverview extends LitElement {
  static properties = {
    row: { attribute: false },
    metrics: { attribute: false },
    usage: { attribute: false },
    now: { type: Number },
    logsTab: { type: Boolean },
    lastRun: { attribute: false },
    details: { state: true },
    recent: { state: true },
    recentError: { state: true },
    fromFile: { state: true },
    slow: { state: true }
  };

  row: SandboxRow | null = null;
  metrics: MetricsEvent | null = null;
  /** The last 2 min of usage samples (kept by the page). */
  usage: UsageSample[] = [];
  now = Date.now();
  /** The Logs tab is shown (Open Logs tab is offered). */
  logsTab = true;
  /** The last run (read by the drawer, which shows it in its status line too). */
  lastRun: LastRun | null = null;
  details: SandboxDetails | null = null;
  /** Recent lines (null until the first read answers). */
  recent: LogLineDto[] | null = null;
  /** Why the last read failed (its raw reason, the tooltip); null when it worked. */
  recentError: string | null = null;
  /** The lines came from the log file (no supervisor answered): no source column. */
  fromFile = false;
  /** The first read takes longer than {@link SKELETON_AFTER_MS}. */
  slow = false;

  /** The sandbox (and state) the facts were read for. */
  private loadedFor = "";
  private timer: ReturnType<typeof setInterval> | null = null;
  /** Reads under way are for this generation (a newer one drops older answers). */
  private gen = 0;

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 10px;
      min-width: 0;
      font-size: var(--fs-sm);
      color: var(--text-subtle);
    }
    .cap {
      font-size: var(--fs-micro);
      color: var(--text-muted);
      font-weight: 600;
    }
    .box {
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
      background: var(--bg-elevated);
    }
    .mx {
      display: grid;
      grid-template-columns: repeat(3, minmax(0, 1fr));
    }
    .mx > div {
      padding: 8px 10px 6px;
      min-width: 0;
    }
    .mx > div + div {
      border-left: 1px solid var(--border-subtle);
    }
    .k {
      font-size: var(--fs-xs);
      color: var(--text-muted);
    }
    .v {
      font-size: var(--fs-md);
      font-weight: 600;
      white-space: nowrap;
      color: var(--text);
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .v small {
      font-weight: 400;
      font-size: var(--fs-xs);
      color: var(--text-muted);
    }
    nsb-sparkline {
      margin-top: 4px;
    }
    .lr {
      padding: 8px 12px 9px;
    }
    .lr .g {
      display: grid;
      grid-template-columns: repeat(3, minmax(0, 1fr));
      gap: 10px;
      margin-top: 6px;
    }
    .why {
      display: flex;
      gap: 8px;
      align-items: flex-start;
      margin-top: 10px;
      padding-top: 9px;
      border-top: 1px solid var(--border-subtle);
      line-height: 17px;
      overflow-wrap: anywhere;
    }
    .why .i {
      color: var(--err);
      flex: none;
      margin-top: 1px;
    }
    .why.plain .i {
      color: var(--text-muted);
    }
    dl {
      display: grid;
      grid-template-columns: 76px minmax(0, 1fr);
      gap: 5px 10px;
      align-items: baseline;
      margin: 0;
    }
    dt {
      margin: 0;
    }
    dd {
      margin: 0;
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    dd.proj {
      overflow: visible;
    }
    .mono {
      font: var(--fs-xs) var(--mono);
    }
    .cpy {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      max-width: 100%;
      margin-left: -4px;
      padding: 0 4px;
      border: 0;
      border-radius: var(--radius-xs);
      background: transparent;
      color: inherit;
      cursor: pointer;
    }
    .cpy .mono {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      min-width: 0;
    }
    .cpy .i {
      opacity: 0;
      flex: none;
    }
    .cpy:hover,
    .cpy:focus-visible {
      background: var(--bg-elevated);
      outline: none;
    }
    .cpy:hover .i,
    .cpy:focus-visible .i {
      opacity: 1;
    }
    nsb-tooltip.cpt {
      display: block;
      max-width: 100%;
    }
    .pl2 {
      display: flex;
      align-items: center;
      gap: 6px;
      margin-top: 4px;
      min-width: 0;
    }
    .pl2 .m {
      color: var(--text-muted);
    }
    .pl2 .mono {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .labels {
      display: grid;
      grid-template-columns: auto minmax(0, 1fr);
      gap: 3px 10px;
      font: var(--fs-xs) var(--mono);
    }
    .labels span:nth-child(odd) {
      color: var(--text-muted);
    }
    .labels span:nth-child(even) {
      overflow-wrap: anywhere;
    }
    .lgh {
      display: flex;
      align-items: center;
      gap: 8px;
    }
    .lgh .m {
      margin-left: auto;
      font: var(--fs-xs) var(--mono);
      color: var(--text-muted);
    }
    .logs {
      margin-top: 6px;
      font: var(--fs-xs)/1.55 var(--mono);
      background: var(--bg-term);
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
      padding: 8px 10px;
      color: var(--text-subtle);
      white-space: pre;
      overflow: hidden;
    }
    .logs .lt {
      color: var(--text-muted);
    }
    .logs.none {
      white-space: normal;
      font: var(--fs-sm) var(--sans);
      color: var(--text-muted);
      display: flex;
      align-items: center;
      gap: 6px;
      min-height: 30px;
    }
    .logs.none nsb-button {
      margin-left: auto;
    }
    .logs nsb-skeleton {
      display: block;
      height: 9px;
      margin: 4px 0;
    }
    .golog {
      margin: 2px 0 0 -6px;
      align-self: flex-start;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.timer = setInterval(() => {
      if (this.row?.state === "running") void this.loadRecent(this.gen);
    }, RECENT_REFRESH_MS);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    // Coming back reads everything again.
    this.loadedFor = "";
  }

  protected willUpdate(): void {
    const row = this.row;
    if (!row) return;
    const key = `${row.name}\n${row.state}`;
    if (key === this.loadedFor) return;
    const sameName = this.loadedFor.split("\n")[0] === row.name;
    this.loadedFor = key;
    const gen = ++this.gen;
    if (!sameName) {
      this.details = null;
      this.recent = null;
      this.recentError = null;
      this.slow = false;
      void this.loadDetails(row.name, gen);
    }
    void this.loadRecent(gen);
  }

  private async loadDetails(name: string, gen: number): Promise<void> {
    try {
      const d = await sandboxDetails(name);
      if (gen <= this.gen && this.row?.name === name) this.details = d;
    } catch (err) {
      console.warn(`nanosb: could not read the details of ${name}: ${errorText(err)}`);
    }
  }

  /** Read the tail again (Try again, the 5 s refresh, a new sandbox or state). */
  async loadRecent(gen = this.gen): Promise<void> {
    const name = this.row?.name;
    if (!name) return;
    const first = this.recent === null;
    const skeleton = first ? setTimeout(() => (this.slow = true), SKELETON_AFTER_MS) : null;
    try {
      const { lines, source } = await logsRecent(name, RECENT_LINES);
      if (gen !== this.gen || this.row?.name !== name) return;
      this.recent = lines;
      this.fromFile = source === "file";
      this.recentError = null;
    } catch (err) {
      if (gen !== this.gen || this.row?.name !== name) return;
      this.recent = [];
      this.recentError = errorText(err);
    } finally {
      if (skeleton) clearTimeout(skeleton);
      this.slow = false;
    }
  }

  private async copyPath(path: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(path);
      notify({ tone: "success", title: "Path copied", source: SOURCE });
    } catch (err) {
      notifyError("Could not copy the path", err, { source: SOURCE });
    }
  }

  private renderUsage(row: SandboxRow) {
    const m = this.metrics;
    const cpus = this.details?.cpus ?? null;
    const total = m && m.mem_total_bytes > 0 ? m.mem_total_bytes : this.details?.memory_mb ? this.details.memory_mb * 1024 ** 2 : null;
    const cell = (k: string, value: unknown, values: number[], max: number | undefined) => html`<div>
      <div class="k">${k}</div>
      <div class="v">${value}</div>
      <nsb-sparkline aria-hidden="true" .values=${values} .max=${max} label="${k}, last 2 minutes"></nsb-sparkline>
    </div>`;
    const u = this.usage;
    return html`<div class="box mx" role="group" aria-label="Live usage of ${row.name}">
      ${cell("CPU", m ? html`${Math.round(m.cpu_pct)}%${cpus !== null ? html` <small>of ${cpus} vCPU</small>` : nothing}` : "—", u.map((s) => s.cpu), 100)}
      ${cell("Memory", m ? html`${bytes(m.mem_bytes)}${total !== null ? html` <small>/ ${size(total)}</small>` : nothing}` : "—", u.map((s) => s.mem), total ?? undefined)}
      ${cell("Disk", m ? bytes(m.disk_bytes) : "—", u.map((s) => s.disk), undefined)}
    </div>`;
  }

  private renderLastRun() {
    const r = this.lastRun;
    if (!r) return nothing;
    const ran = r.started_ms !== null && r.stopped_ms !== null && r.stopped_ms >= r.started_ms ? span(r.stopped_ms - r.started_ms) : "—";
    return html`<section class="box lr" aria-label="Last run">
      <div class="cap">Last run</div>
      <div class="g">
        <div><div class="k">Ran for</div><div class="v">${ran}</div></div>
        <div><div class="k">Stopped</div><div class="v">${r.stopped_ms !== null ? whenText(r.stopped_ms, this.now) : "—"}</div></div>
        <div><div class="k">Exit code</div><div class="v">${r.exit_code ?? "—"}</div></div>
      </div>
      ${r.reason ? html`<div class="why ${r.failed ? "" : "plain"}">${barIcon(r.failed ? "warn" : "info")}<span>${r.reason}</span></div>` : nothing}
    </section>`;
  }

  /** The project's name, then the folders it works in, or the one it was cloned from. */
  private renderProject(row: SandboxRow) {
    const project = projectOf(row);
    const folders = row.folders.length > 0 ? row.folders : row.project ? [row.project] : [];
    const workdir = this.details?.workdir ?? null;
    const several = repositoriesOf(row);
    if (several.length > 0)
      return html`${project ? html`<dt class="cap">Project</dt><dd>${projectName(project)}</dd>` : nothing}
        <dt class="cap">Repositories</dt>
        <dd class="proj">
          ${several.map((name) => html`<div>${name}</div>`)}
          ${row.branch ? html`<div class="pl2"><nsb-chip tone="info" title=${row.branch}>⎇ ${row.branch}</nsb-chip></div>` : nothing}
        </dd>`;
    return html`${project ? html`<dt class="cap">Project</dt><dd>${projectName(project)}</dd>` : nothing}
      ${folders.length > 0
        ? html`<dt class="cap">${folders.length > 1 ? "Folders" : "Folder"}</dt>
            <dd class="proj">
              ${folders.map(
                (path) => html`<nsb-tooltip class="cpt" text="${path} · Click to copy" wrap>
                  <button class="cpy" aria-label="Copy ${path}" @click=${() => void this.copyPath(path)}>
                    <span class="mono">${tilde(path, this.details?.home ?? null)}</span>${barIcon("copy")}
                  </button>
                </nsb-tooltip>`
              )}
              ${row.branch || workdir
                ? html`<div class="pl2">
                    ${row.branch ? html`<nsb-chip tone="info" title=${row.branch}>⎇ ${row.branch}</nsb-chip>` : nothing}
                    ${workdir ? html`<span class="m">mounted at</span><span class="mono" title=${workdir}>${workdir}</span>` : nothing}
                  </div>`
                : nothing}
            </dd>`
        : nothing}`;
  }

  private renderDetails(row: SandboxRow) {
    const ports = this.details && this.details.ports.length > 0 ? this.details.ports : row.ports;
    const labels = Object.entries(row.labels);
    return html`<dl aria-label="Details">
        <dt class="cap">Image</dt>
        <dd class="mono" title=${row.image}>${row.image}</dd>
        ${this.renderProject(row)}
        <dt class="cap">Resources</dt>
        <dd>${resourcesText(this.details) ?? "—"}</dd>
        <dt class="cap">Ports</dt>
        <dd title=${ports.join(", ")}>${ports.length > 0 ? ports.join(", ") : "None published"}</dd>
      </dl>
      ${labels.length > 0
        ? html`<nsb-disclosure heading="Labels" .count=${labels.length} .open=${false} persist="sandboxes.labels">
            <div class="labels">${labels.map(([k, v]) => html`<span>${k}</span><span>${v}</span>`)}</div>
          </nsb-disclosure>`
        : nothing}`;
  }

  private renderLogLines(lines: LogLineDto[]) {
    return lines.map((l, i) => {
      const p = recentLine(l);
      // A file line's source is always "system": its text names the part that wrote it.
      const source = this.fromFile ? "" : `${p.source.padEnd(6)}  `;
      return html`${i > 0 ? "\n" : ""}${p.time !== null ? html`<span class="lt">${p.time}</span>  ` : nothing}${source}${p.data}`;
    });
  }

  private renderRecent() {
    let box;
    if (this.recentError !== null) {
      box = html`<div class="logs none" title=${this.recentError}>
        Couldn't read the log.<nsb-button variant="text" size="sm" @click=${() => void this.loadRecent()}>Try again</nsb-button>
      </div>`;
    } else if (this.recent === null) {
      box = html`<div class="logs" aria-busy="true">${this.slow ? [60, 85, 45, 70].map((w) => html`<nsb-skeleton style="width:${w}%"></nsb-skeleton>`) : html`&nbsp;`}</div>`;
    } else if (this.recent.length === 0) {
      box = html`<div class="logs none">No output yet</div>`;
    } else {
      box = html`<div class="logs">${this.renderLogLines(this.recent)}</div>`;
    }
    return html`<section aria-label="Recent logs">
      <div class="lgh"><span class="cap">Recent logs</span>${this.recent && this.recent.length > 0 && this.recentError === null ? html`<span class="m">last ${RECENT_LINES} lines</span>` : nothing}</div>
      ${box}
      ${this.logsTab
        ? html`<nsb-button
            class="golog"
            variant="text"
            size="sm"
            @click=${() => this.dispatchEvent(new CustomEvent("nsb-open-logs", { bubbles: true, composed: true }))}
            >Open Logs tab${kitIcon("chevRight")}</nsb-button
          >`
        : nothing}
    </section>`;
  }

  render() {
    const row = this.row;
    if (!row) return nothing;
    return html`
      ${row.state === "running" ? this.renderUsage(row) : nothing}
      ${row.state === "stopped" || row.state === "error" ? this.renderLastRun() : nothing}
      ${this.renderDetails(row)}
      ${this.renderRecent()}
    `;
  }
}

customElements.define("nsb-sandbox-overview", NsbSandboxOverview);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-overview": NsbSandboxOverview;
  }
}
