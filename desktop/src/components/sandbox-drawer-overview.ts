import { LitElement, css, html, nothing } from "lit";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/card";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/skeleton";
import "@nanosandbox/ui/sparkline";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { busyReason } from "../sandboxes";
import { panelSections, worksWithGit } from "../changed-files";
import { PANEL_SECTIONS, inOrder } from "../panel-sections";
import { logsRecent, paneSessions, sandboxDetails, workspaceSnapshot } from "../ipc/client";
import { paneRepos } from "../ipc/branch";
import { sandboxEnvGet, storeList } from "../ipc/env";
import type { SandboxEnv } from "../ipc/bindings/SandboxEnv";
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
  span,
  whenText,
  type UsageSample
} from "../sandbox-drawer";
import { barIcon, barIconStyles, kitIcon } from "./icons";
import { entriesSection, entryRow, failedNote, panelSection, rowStyles } from "./panel-parts";
import type { EnvChangedDetail } from "./nsb-panel-env";
import type { OpenTerminalDetail } from "./nsb-sandbox-drawer";
import "./nsb-panel-details";
import "./nsb-panel-env";
import "./nsb-sandbox-artifacts";
import "./nsb-sandbox-mcp";
import "./nsb-sandbox-skills";

/** As many names as a section shows here. */
const WORK_SHOWN = 8;

type Names = { id: string; name: string }[] | null;
interface Work {
  sessions: Names;
  outputs: Names;
  changes: Names;
  /** It works with a Git repository. */
  git: boolean;
}

/**
 * The Sandboxes drawer's Overview (sketch 2c / 2c′ / 2c‴): live usage with
 * sparklines while running, a Last run card when stopped, the same sections as
 * the Workspace's panel (`panel-sections.json`), and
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
    slow: { state: true },
    openOff: { attribute: false },
    filesOff: { attribute: false },
    env: { state: true },
    envError: { state: true },
    store: { state: true },
    choosing: { state: true },
    work: { state: true }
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
  /** Why it can't be opened in the Workspace, or why its files can't be reached. */
  openOff: string | null = null;
  filesOff: string | null = null;
  env: SandboxEnv | null = null;
  envError: string | null = null;
  /** Where secret values go. */
  store = "encrypted secret store";
  /** The Secrets & variables sheet is open. */
  choosing = false;
  /** Names of its sessions and files (null for what could not be read); null without a pane, undefined until read. */
  work: Work | null | undefined = undefined;

  /** The sandbox (and state) the facts were read for. */
  private loadedFor = "";
  private timer: ReturnType<typeof setInterval> | null = null;
  /** Reads under way are for this generation (a newer one drops older answers). */
  private gen = 0;

  static styles = [rowStyles, css`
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
    .sections {
      display: flex;
      flex-direction: column;
      gap: 2px;
      min-width: 0;
    }
    .note {
      margin: 0;
      font-size: var(--fs-sm);
      color: var(--text-muted);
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
  `];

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
      this.env = null;
      this.envError = null;
      this.work = undefined;
      this.choosing = false;
      void this.loadDetails(row.name, gen);
      void this.loadEnv();
    }
    void this.loadWork();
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

  /** The Secrets and Variables it uses. */
  async loadEnv(): Promise<void> {
    const name = this.row?.name;
    if (!name) return;
    try {
      const [env, secrets] = await Promise.all([sandboxEnvGet(name), storeList("secret").catch(() => null)]);
      if (this.row?.name !== name) return;
      this.env = env;
      this.envError = null;
      if (secrets) this.store = secrets.store;
    } catch (err) {
      if (this.row?.name === name) this.envError = errorText(err);
    }
  }

  /** Its sessions, outputs and changed files: the app reads them by the sandbox's pane in the Workspace. */
  async loadWork(): Promise<void> {
    const name = this.row?.name;
    if (!name) return;
    const read = async <T>(what: string, ask: () => Promise<T>): Promise<T | null> => {
      try {
        return await ask();
      } catch (err) {
        console.info(`nanosb: ${what} of ${name} not read: ${errorText(err)}`);
        return null;
      }
    };
    const snap = await read("the pane", workspaceSnapshot);
    const pane = snap?.panes.find((p) => p.sandbox === name);
    if (this.row?.name !== name) return;
    if (!pane) {
      this.work = null;
      return;
    }
    const [sessions, groups] = await Promise.all([pane.agent ? read("sessions", () => paneSessions(pane.id)) : null, read("changed files", () => paneRepos(pane.id))]);
    if (this.row?.name !== name) return;
    const files = groups && panelSections(groups);
    this.work = {
      git: worksWithGit(groups, pane.branch),
      sessions: sessions && sessions.sessions.map((s) => ({ id: s.id, name: s.title })),
      outputs: files && files.outputs.map((f) => ({ id: `${f.repo}/${f.path}`, name: f.path })),
      changes: files && files.changes.flatMap((r) => r.files.map((f) => ({ id: `${r.repo}/${f.path}`, name: files.changes.length > 1 ? `${r.name}/${f.path}` : f.path })))
    };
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

  /** Something of the sandbox that is worked with in the Workspace: its names here, and the way there. */
  private workSection(key: "sessions" | "outputs" | "changes", names: { id: string; name: string }[] | null) {
    const w = this.work;
    const open = () => this.row && this.dispatchEvent(new CustomEvent<OpenTerminalDetail>("nsb-open-terminal", { detail: { name: this.row.name }, bubbles: true, composed: true }));
    const note = w === undefined
      ? html`<p class="note" role="status">Loading…</p>`
      : w === null
        ? html`<p class="note">Open it in the Workspace to see them.</p>`
        : names === null
          ? failedNote("Couldn't read them.", () => void this.loadWork())
          : null;
    const { name } = PANEL_SECTIONS[key];
    return panelSection(key, {
      count: names?.length ?? "",
      actions: html`<nsb-button class="go" slot="actions" size="sm" variant="ghost" label="Open ${name} in the Workspace" ?disabled=${this.openOff !== null} title=${this.openOff ?? nothing} @click=${open}>Open</nsb-button>`,
      note,
      rows: names && names.length > 0 ? html`<div class="rows">${names.slice(0, WORK_SHOWN).map((n) => entryRow({ ...n, about: n.name, state: null }))}</div>${names.length > WORK_SHOWN ? html`<p class="note">${names.length - WORK_SHOWN} more in the Workspace</p>` : nothing}` : null
    });
  }

  private renderSections(row: SandboxRow) {
    const acting = busyReason(row);
    const w = this.work;
    const entries = (kind: "secret" | "env") => entriesSection(kind, { env: this.env, error: this.envError, again: () => void this.loadEnv(), choose: () => (this.choosing = true) });
    return html`<div class="sections">${inOrder({
      details: () => html`<nsb-panel-details .sandbox=${row.name} .row=${row}></nsb-panel-details>`,
      sessions: () => (row.agent ? this.workSection("sessions", w?.sessions ?? null) : nothing),
      skills: () => html`<nsb-sandbox-skills .sandbox=${row.name} .status=${row.state} .ends=${row.ends_with_run} .acting=${acting}></nsb-sandbox-skills>`,
      mcp: () => html`<nsb-sandbox-mcp .sandbox=${row.name} .status=${row.state} .ends=${row.ends_with_run} .acting=${acting}></nsb-sandbox-mcp>`,
      secrets: () => entries("secret"),
      variables: () => entries("env"),
      artifacts: () => html`<nsb-sandbox-artifacts .sandbox=${row.name} .blocked=${this.filesOff}></nsb-sandbox-artifacts>`,
      outputs: () => this.workSection("outputs", w?.outputs ?? null),
      changes: () => ((w ? w.git : row.branch !== null) ? this.workSection("changes", w?.changes ?? null) : nothing)
    })}</div>
    <nsb-sheet class="env" heading="Secrets & variables" sub="${row.name} · saved changes apply when the sandbox is recreated" .open=${this.choosing} @close=${() => (this.choosing = false)}>
      ${this.choosing && this.env ? html`<nsb-panel-env .sandbox=${row.name} .env=${this.env} .store=${this.store} .acting=${acting} .row=${row} @nsb-env-changed=${(e: CustomEvent<EnvChangedDetail>) => (this.env = e.detail)}></nsb-panel-env>` : nothing}
    </nsb-sheet>`;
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
      ${this.renderSections(row)}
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
