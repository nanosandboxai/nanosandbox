import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { boxSizing } from "../styles/shared";
import { sandboxAction, sandboxStopAndRemove, sandboxesProjectWork, sandboxesPruneStopped } from "../ipc/client";
import { notify } from "../notices";
import { errorText, humanError, notifyError } from "../errors";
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
import {
  ACTION_ICON,
  ACTION_LABEL,
  dotClass,
  rowActions,
  type ActionButton,
  type NsbSandboxDrawer,
  type OpenTerminalDetail,
  type SandboxActionDetail
} from "./nsb-sandbox-drawer";
import "./nsb-sandbox-drawer";
import { onManifestDrop } from "./nsb-import-sheet";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { CONFIRM_IDLE, failedTitle, renderConfirmDialog, runStaying, type Confirm, type ConfirmRun } from "./confirm-dialog";
import { barIcon, barIconStyles, iconButtonStyles } from "./icons";
import { bulkNotice, count, keepShown, runBulk, shortList, type Noun } from "../bulk";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";

const SANDBOX: Noun = ["sandbox", "sandboxes"];

/**
 * Column widths (%) measured from the sketch's Sandboxes table (screen 2:
 * the 28 px bulk-delete checkbox column, then 133.7 / 155.1 / 84.2 / 69.2 /
 * 67.9 / 86.1 / 63.4 px), so every column starts where the sketch's does,
 * then 100 px for the row actions (three 28 px icon buttons, 2 px apart,
 * 4 + 8 px padding) — of 787.6 px.
 */
export const COLUMN_WIDTHS = [3.55, 16.97, 19.68, 10.69, 8.78, 8.62, 10.93, 8.05, 12.73] as const;

/**
 * {@link COLUMN_WIDTHS} with the drawer open (700 px table): Name takes
 * 1.7 % from Agent / image, so names like `opencode-91aa4e` stay whole.
 */
export const COLUMN_WIDTHS_DRAWER = [3.55, 18.7, 17.95, 10.69, 8.78, 8.62, 10.93, 8.05, 12.73] as const;

/** The table's natural width (px); narrower windows scroll it. */
export const TABLE_MIN_WIDTH = 788;

/**
 * The table's width (px) with the drawer open: the 700 px beside the 420 px
 * drawer at the default 1180 px window, so every row action stays in view.
 * Cells pad 8 px instead of 12 and the actions pack tighter (3 × 28 px + 2 ×
 * 2 px gap + 4 px = 92 px, inside the 13.17 % column).
 */
export const TABLE_MIN_WIDTH_DRAWER = 700;

/** CPU samples kept per sandbox for the table's sparkline. */
export const SPARK_SAMPLES = 5;

/** Sparkline bar height (px, 2–14) for a CPU percentage; 40 % and up is full. */
export function sparkHeight(pct: number): number {
  return 2 + Math.round(12 * Math.min(1, Math.max(0, pct) / 40));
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
    picked: { state: true },
    confirmRun: { state: true },
    cpuHistory: { state: true },
    importPath: { state: true }
  };

  rows: SandboxRow[] = [];
  metrics: Record<string, MetricsEvent> = {};
  capabilities: string[] = [];
  filter: SandboxFilter = "all";
  query = "";
  selected: string | null = null;
  now = Date.now();
  confirm: Confirm | null = null;
  /** Names ticked for bulk delete (shown rows only). */
  picked: string[] = [];
  /** A staying confirm's progress or error (bulk delete). */
  confirmRun: ConfirmRun = CONFIRM_IDLE;
  /** The last SPARK_SAMPLES CPU readings per sandbox (from `metrics` updates). */
  cpuHistory: Record<string, number[]> = {};
  /** The manifest the Import sheet shows, or null when it is closed. */
  importPath: string | null = null;
  private unlistenDrop: UnlistenFn | null = null;

  private lastNames = "";
  private tick: ReturnType<typeof setInterval> | null = null;

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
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
    .seg {
      display: flex;
      border: 1px solid var(--border);
      border-radius: 6px;
      overflow: hidden;
    }
    .seg button {
      padding: 4px 10px;
      font: 12px/1.45 var(--sans);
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
      min-height: 0;
    }
    table {
      width: 100%;
      min-width: ${TABLE_MIN_WIDTH}px;
      table-layout: fixed;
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
    /* The row actions: 28 px icon buttons, so less padding keeps the row height. */
    td.acts {
      padding: 4px 8px 4px 4px;
    }
    /* Drawer open: narrower, so every row action stays in view beside it. */
    .split.open table {
      min-width: ${TABLE_MIN_WIDTH_DRAWER}px;
    }
    .split.open th,
    .split.open td {
      padding-left: 8px;
      padding-right: 8px;
    }
    .split.open td.acts {
      padding: 4px 4px 4px 0;
    }
    .split.open .rowact {
      gap: 2px;
    }
    /* Fixed columns: a long name or image is cut, not spread over its neighbours. */
    td:nth-child(2),
    td:nth-child(3) {
      overflow: hidden;
      text-overflow: ellipsis;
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
    .spark {
      display: inline-flex;
      align-items: flex-end;
      gap: 1px;
      height: 14px;
      vertical-align: middle;
      margin-right: 6px;
    }
    .spark i {
      width: 2px;
      background: var(--text-muted);
      border-radius: 1px;
    }
    .rowact {
      color: var(--text-muted);
      display: flex;
      gap: 4px;
      justify-content: flex-end;
    }
    .rowact button {
      border: 0;
      padding: 0;
      background: transparent;
      color: inherit;
      font: 12.5px var(--sans);
      cursor: pointer;
    }
    .rowact button:hover:enabled {
      color: var(--text);
    }
    .rowact button:disabled {
      opacity: 0.5;
      cursor: default;
    }
    ${barIconStyles}
    ${iconButtonStyles}
    ${bulkStyles}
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
    .btn.ghost {
      background: transparent;
    }
    .btn.danger {
      color: var(--err);
    }
    .btn:disabled {
      opacity: 0.5;
      cursor: default;
    }
    /* Shown as the sketch draws it; inert until the task named in its title. */
    /* The New sandbox sheet's scrim (between the title bar and status bar). */
    .scrim.import {
      position: fixed;
      inset: 42px 0 24px 0;
      padding-top: 70px;
      overflow: auto;
      z-index: 30;
      backdrop-filter: blur(2px);
      -webkit-backdrop-filter: blur(2px);
    }
    .notice {
      padding: 6px 10px;
      border-radius: 6px;
      font-size: 12px;
      background: rgba(241, 76, 76, 0.1);
      color: var(--err);
      overflow-wrap: anywhere;
    }
    .empty {
      padding: 40px 16px;
      text-align: center;
      color: var(--text-muted);
      font-size: 12.5px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.tick = setInterval(() => (this.now = Date.now()), 5000);
    // A dropped sandbox.yml opens the Import sheet, unless the drawer is open
    // (its Files tab uploads dropped files).
    void onManifestDrop((path) => {
      if (this.selected === null) this.importPath = path;
    })
      .then((u) => (this.isConnected ? (this.unlistenDrop = u) : u()))
      .catch((err: unknown) => {
        const h = humanError(err, "Drag-and-drop unavailable");
        notify({ tone: "warning", title: h.title, detail: h.detail, raw: h.raw, source: "sandboxes" });
      });
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    if (this.tick) clearInterval(this.tick);
    this.tick = null;
    this.unlistenDrop?.();
    this.unlistenDrop = null;
  }

  /** Apply a backend patch to the rows (the shell does the same to its copy). */
  applyPatch(patch: SandboxesPatch): void {
    this.rows = applyPatch(this.rows, patch);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    // A removed or filtered-out row is no longer selected (never deleted unseen).
    if (changed.has("rows") || changed.has("filter") || changed.has("query") || changed.has("picked")) {
      this.picked = keepShown(this.picked, this.visibleRows.map((r) => r.name));
    }
    if (!changed.has("metrics")) return;
    const before = changed.get("metrics") as Record<string, MetricsEvent> | undefined;
    const next = { ...this.cpuHistory };
    for (const [name, m] of Object.entries(this.metrics)) {
      if (before?.[name] === m) continue;
      next[name] = [...(next[name] ?? []), m.cpu_pct].slice(-SPARK_SAMPLES);
    }
    this.cpuHistory = next;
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
      void this.run(`Could not ${ACTION_LABEL[action].toLowerCase()} ${name}`, () => sandboxAction(name, action));
      return;
    }
    if (action === "remove") {
      // The core stops and waits for a sandbox that is not stopped (its row
      // may be stale), saves its project work, then removes it: the dialog
      // stays busy meanwhile and keeps a refusal.
      const stopped = this.rows.find((r) => r.name === name);
      this.confirm = {
        title: `${ACTION_LABEL[action]} ${name}?`,
        body: "The sandbox and its state are deleted. This cannot be undone.",
        label: ACTION_LABEL[action],
        stay: true,
        run: async (progress) => {
          progress?.(stopped && !isStopped(stopped) ? "Stopping…" : "Removing…");
          await sandboxStopAndRemove(name);
        }
      };
      return;
    }
    this.confirm = {
      title: `${ACTION_LABEL[action]} ${name}?`,
      body: "The sandbox is stopped immediately without a graceful shutdown.",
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
          const detail = report.failed.map((f) => `${f.name} (${errorText(f.error)})`).join("; ");
          throw { code: "Internal", message: `Removed ${report.removed.length}, failed ${report.failed.length}: ${detail}` };
        }
      }
    };
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /**
   * Confirm, then remove every ticked sandbox (running ones are stopped
   * first, as the confirm says) and report the result in one notification.
   */
  async requestBulkDelete(): Promise<void> {
    const rows = this.visibleRows.filter((r) => this.picked.includes(r.name));
    if (rows.length === 0) return;
    const names = rows.map((r) => r.name);
    const running = rows.filter((r) => !isStopped(r)).map((r) => r.name);
    const one = rows.length === 1;
    const stops =
      running.length === 0
        ? ""
        : ` ${shortList(running)} ${running.length === 1 ? "is running: it is" : "are running: they are"} stopped first.`;
    // A pane's clone or one the sandbox's config names is committed and
    // fetched back before removal. If the core cannot tell, say so anyway
    // (the save runs whenever there is a clone).
    const withWork = await sandboxesProjectWork(names).catch((): string[] => names);
    const saves = withWork.length > 0 ? " Project work is saved to its branch first." : "";
    this.confirm = {
      title: `Delete ${count(rows.length, SANDBOX)}?`,
      body: `${shortList(names)} ${one ? "is" : "are"} removed with ${one ? "its" : "their"} state.${stops}${saves} This cannot be undone.`,
      label: running.length > 0 ? "Stop and delete" : "Delete",
      // Busy with its progress until every row was tried.
      stay: true,
      run: async (progress) => {
        this.picked = [];
        // The core stops and waits for a running one, saves its project
        // work, and only then removes it (never a bare remove).
        const report = await runBulk(
          rows.map((r) => ({ label: r.name, item: r, skip: null })),
          (r) => sandboxStopAndRemove(r.name),
          progress
        );
        notify(bulkNotice(report, SANDBOX, "sandboxes"));
      }
    };
  }

  /** Run an action; a failure is notified under `doing` ("Could not stop web"). */
  private async run(doing: string, fn: () => Promise<void>): Promise<void> {
    try {
      await fn();
    } catch (err) {
      notifyError(doing, err, { source: "sandboxes" });
    }
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    if (!c) return;
    if (c.stay) {
      if (this.confirmRun.busy !== null) return;
      if (await runStaying(c, (s) => (this.confirmRun = s))) this.confirm = null;
      return;
    }
    this.confirm = null;
    await this.run(failedTitle(c), c.run);
  }

  private rowAction(row: SandboxRow, a: ActionButton): void {
    if (a.action === "open") {
      this.dispatchEvent(
        new CustomEvent<OpenTerminalDetail>("nsb-open-terminal", { detail: { name: row.name }, bubbles: true, composed: true })
      );
    } else {
      this.requestAction(row.name, a.action);
    }
  }

  private renderCpu(row: SandboxRow, m: MetricsEvent | undefined) {
    if (row.state !== "running" || !m) return html`<td class="muted">—</td>`;
    const samples = this.cpuHistory[row.name] ?? [m.cpu_pct];
    return html`<td>
      <span class="spark" aria-hidden="true">${samples.map((p) => html`<i style="height:${sparkHeight(p)}px"></i>`)}</span
      >${Math.round(m.cpu_pct)}%
    </td>`;
  }

  private renderRow(row: SandboxRow) {
    const m = this.metrics[row.name];
    const live = row.state === "running";
    const agent = row.agent ? [row.agent, row.model].filter(Boolean).join(" · ") : row.image;
    const status = isStopped(row) && row.exit_code !== null ? `${row.state === "stopped" ? "exited" : row.state} ${row.exit_code}` : row.state;
    const uptime = (live || row.state === "starting") && row.started_at_ms !== null ? duration(this.now - row.started_at_ms) : "—";
    const picked = this.picked.includes(row.name);
    return html`<tr
      class="pickable ${row.name === this.selected ? "sel" : ""} ${picked ? "picked" : ""}"
      tabindex="0"
      @click=${() => (this.selected = row.name)}
      @keydown=${(e: KeyboardEvent) => rowKeydown(e, row.name, this.picked, this.setPicked)}
    >
      <td class="pk">${renderRowBox(row.name, row.name, this.picked, this.setPicked)}</td>
      <td><b>${row.name}</b></td>
      <td><span class="mono">${agent}</span></td>
      <td><span class="st"><span class="dot ${dotClass(row.state)}"></span>${status}</span></td>
      ${this.renderCpu(row, m)}
      <td class=${live && m ? "" : "muted"}>${live && m ? bytes(m.mem_bytes) : "—"}</td>
      ${row.ports.length > 0 ? html`<td><span class="mono">${row.ports.join(", ")}</span></td>` : html`<td class="muted">—</td>`}
      <td class=${uptime === "—" ? "muted" : ""}>${uptime}</td>
      <td class="acts" @click=${(e: Event) => e.stopPropagation()}>
        <span class="rowact">
          ${rowActions(row, this.capabilities).map(
            (a) => html`<button
              class="ib"
              aria-label="${a.label} ${row.name}"
              title=${a.disabled ?? `${a.label} ${row.name}`}
              ?disabled=${a.disabled !== null}
              @click=${() => this.rowAction(row, a)}
            >
              ${barIcon(ACTION_ICON[a.action])}
            </button>`
          )}
        </span>
      </td>
    </tr>`;
  }

  private renderConfirm() {
    return renderConfirmDialog(
      this,
      this.confirm,
      (ok) => {
        if (ok) void this.confirmed();
        else {
          this.confirm = null;
          this.confirmRun = CONFIRM_IDLE;
        }
      },
      this.confirmRun
    );
  }

  /** `/logs n`: select `name` and show its drawer's Logs tab with the last `tail` lines. */
  async openLogs(name: string, tail: number): Promise<void> {
    if (!this.rows.some((r) => r.name === name)) {
      notify({ tone: "warning", title: `No logs for ${name}`, detail: `${name} is not in the sandbox list, so its logs cannot be shown.`, source: "sandboxes" });
      return;
    }
    this.selected = name;
    await this.updateComplete;
    await this.renderRoot.querySelector<NsbSandboxDrawer>("nsb-sandbox-drawer")?.showLogs(tail);
  }

  render() {
    const rows = this.visibleRows;
    const ids = rows.map((r) => r.name);
    const selected = this.rows.find((r) => r.name === this.selected) ?? null;
    const stopped = this.rows.filter(isStopped).length;
    return html`
      <div class="pagehead">
        <h2>Sandboxes</h2>
        <span class="sub">${this.rows.length} total · ${runningCount(this.rows)} running</span>
        <div class="r">
          ${renderSelectBar(this.picked.length, () => void this.requestBulkDelete(), () => (this.picked = []))}
          <button class="btn" ?disabled=${stopped === 0} @click=${() => this.requestPrune()}>Prune stopped</button>
        </div>
      </div>
      <div class="filters">
        <!-- free text: a filter matches any typed text -->
        <nsb-text-field
          type="search"
          label="Filter sandboxes"
          placeholder="Filter by name, agent, label…"
          .value=${live(this.query)}
          @input=${(e: CustomEvent<ValueDetail>) => (this.query = e.detail.value)}
        ></nsb-text-field>
        <div class="seg" role="group" aria-label="State filter">
          ${FILTERS.map(
            (f) => html`<button class=${f.key === this.filter ? "on" : ""} aria-pressed=${f.key === this.filter} @click=${() => (this.filter = f.key)}>${f.label}</button>`
          )}
        </div>
      </div>
      <div class="split ${selected ? "open" : ""}">
        <div class="tablewrap">
          ${rows.length === 0
            ? html`<div class="empty">${this.rows.length === 0 ? "No sandboxes yet." : "No sandboxes match this filter."}</div>`
            : html`<table @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
                <colgroup>${(selected ? COLUMN_WIDTHS_DRAWER : COLUMN_WIDTHS).map((w) => html`<col style="width:${w}%" />`)}</colgroup>
                <thead><tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "sandboxes")}</th><th>Name</th><th>Agent / image</th><th>State</th><th>CPU</th><th>Mem</th><th>Ports</th><th>Uptime</th><th></th></tr></thead>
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
              @nsb-confirm=${(e: CustomEvent<Confirm>) => (this.confirm = e.detail)}
            ></nsb-sandbox-drawer>`
          : nothing}
      </div>
      ${this.renderConfirm()}
      ${this.importPath !== null
        ? html`<div class="scrim import" @click=${(e: Event) => e.target === e.currentTarget && (this.importPath = null)}>
            <nsb-import-sheet .path=${this.importPath} @nsb-close=${() => (this.importPath = null)}></nsb-import-sheet>
          </div>`
        : nothing}
    `;
  }
}

customElements.define("nsb-sandboxes", NsbSandboxes);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandboxes": NsbSandboxes;
  }
}
