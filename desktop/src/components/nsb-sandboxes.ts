import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { repeat } from "lit/directives/repeat.js";
import { askUnsaved, whileRemoving } from "../quit-guard";
import "@nanosandbox/ui/text-field";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/splitter";
import type { NumberDetail } from "@nanosandbox/ui/slider";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { boxSizing } from "../styles/shared";
import {
  sandboxAction,
  sandboxSaveWork,
  sandboxStopAndRemove,
  sandboxesUnsavedFiles,
  sandboxSaveFiles,
  sandboxesDrawerWidthGet,
  sandboxesDrawerWidthSet,
  sandboxesProjectWork,
  sandboxesPruneStopped,
  toApiError
} from "../ipc/client";
import { SANDBOXES_DRAWER_WIDTH, SLOW, clampSandboxesDrawer, pushUsage, sandboxesDrawerBounds, savingWords, type UsageSample } from "../sandbox-drawer";
import { notify } from "../notices";
import { LOST_WITH_IT, lossText } from "../changed-files";
import type { UnsavedFiles } from "../ipc/bindings/UnsavedFiles";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { errorText, humanError, notifyError } from "../errors";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { SandboxesPatch } from "../ipc/bindings/SandboxesPatch";
import { bytes, cpuTitle, duration, memTitle } from "../format";
import {
  FILTERS,
  applyPatch,
  busyReason,
  filterRows,
  exitCode,
  isStopped,
  runningCount,
  type SandboxFilter, endsWith, restartConfirm, snapshotLost, snapshotsLost, snapshotted } from "../sandboxes";
import {
  ACTION_DOING,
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
/** Remove refused for what the sandbox's own disk may have (Windows). */
const ON_ITS_DISK = ["UnsavedWork", "UnsavedWorkStuck", "SavedWork"] as const;
type OnItsDisk = (typeof ON_ITS_DISK)[number];
const onItsDisk = (code: string): code is OnItsDisk => ON_ITS_DISK.some((c) => c === code);

/**
 * Column widths (%) measured from the sketch's Sandboxes table (screen 2:
 * the 28 px bulk-delete checkbox column, then 133.7 / 155.1 / 84.2 / 69.2 /
 * 67.9 / 86.1 / 63.4 px), so every column starts where the sketch's does,
 * then 100 px for the row actions (three 28 px icon buttons, 2 px apart,
 * 4 + 8 px padding) — of 787.6 px.
 */
export const COLUMN_WIDTHS = [3.55, 16.97, 19.68, 10.69, 8.78, 8.62, 10.93, 8.05, 12.73] as const;

/**
 * {@link COLUMN_WIDTHS} with the drawer open (672 px table, cells padded
 * 6 px): 24 / 128 / 120 / 74 / 60 / 58 / 76 / 40 / 92 px, so Name
 * (`opencode-91aa4e`) and Agent / image (`claude · opus-4`) stay whole, as
 * the sketch shows; the row actions' 92 px come from Uptime (its `14m` needs
 * 40) and the tighter padding.
 */
export const COLUMN_WIDTHS_DRAWER = [3.57, 19.05, 17.86, 11.01, 8.93, 8.63, 11.31, 5.95, 13.69] as const;

/** The Agent / image column's least width (px) when Name takes room from it. */
export const AGENT_MIN_WIDTH = 72;

/**
 * `widths` (%) with the Name column (index 1) at least `need` px of a
 * `table` px wide table, the room taken from Agent / image (index 2), which
 * cuts a long value anyway, down to {@link AGENT_MIN_WIDTH}. The sketch's
 * widths hold a name on macOS; another OS's rendering of Inter (Linux: no
 * subpixel positioning, about 7 % wider) or a longer generated name
 * (`<agent>-<8 hex>`) needs more, and a name says which sandbox a row is.
 */
export function fitName(widths: readonly number[], table: number, need: number): number[] {
  const out = [...widths];
  if (!(table > 0) || out.length < 3) return out;
  const name = (out[1] * table) / 100;
  const agent = (out[2] * table) / 100;
  const extra = Math.min(need - name, agent - AGENT_MIN_WIDTH);
  if (!(extra > 0.5)) return out;
  const pct = (extra / table) * 100;
  out[1] += pct;
  out[2] -= pct;
  return out;
}

/** The table's natural width (px); narrower windows scroll it. */
export const TABLE_MIN_WIDTH = 788;

/**
 * The table's width (px) with the drawer open: it fits beside the drawer at
 * its default 440 px and its 8 px splitter in the default 1180 px window
 * (680 px there, less the wrap's 8 px padding), so every row action stays
 * in view; a wider drawer scrolls the table. Cells pad 6 px instead of 12
 * and the actions pack tighter (3 × 28 px + 2 × 2 px gap + 4 px = 92 px,
 * inside the 13.69 % column).
 */
export const TABLE_MIN_WIDTH_DRAWER = 672;

/** Wait after the last splitter move before saving the width (ms). */
export const WIDTH_SAVE_MS = 300;

/** CPU samples kept per sandbox for the table's sparkline. */
export const SPARK_SAMPLES = 5;

/** Sparkline bar height (px, 2–14) for a CPU percentage; 40 % and up is full. */
export function sparkHeight(pct: number): number {
  return 2 + Math.round(12 * Math.min(1, Math.max(0, pct) / 40));
}

/** An action from its click to the core's answer, and the row's state when it was clicked. */
export interface Inflight {
  action: SandboxAction;
  state: SandboxRow["state"] | null;
}

/** States whose State cell shows a spinner with these words (the pressed button has none to show it). */
const SPINNING: Partial<Record<SandboxRow["state"], string>> = {
  starting: "Starting",
  stopping: "Stopping",
  restarting: "Restarting",
  removing: "Removing"
};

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
    usage: { state: true },
    drawerWidth: { state: true },
    dragWidth: { state: true },
    pageWidth: { state: true },
    importPath: { state: true },
    inflight: { state: true },
    saving: { state: true },
    nameFit: { state: true }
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
  /**
   * Row actions just asked for, by sandbox name: only from the click until
   * the core's state for it arrives (a row in another state) or the action
   * is answered. What shows after that is the row's state, never a guess.
   */
  inflight: Record<string, Inflight> = {};
  /** Sandboxes whose Save and remove runs: their row says "Saving its work". */
  saving: Set<string> = new Set();
  /** A row action (or the drawer's) had the focus when this update began. */
  private held: { name: string; action: string | null; at: number } | null = null;
  /** The confirm's dialog is up, or on its way out: the page behind it can't have the focus. */
  private confirmUp = false;
  /** What {@link focusAfterConfirm} waits with for the dialog's end. */
  private refocus: { name: string; drawer: boolean; at: number } | null = null;
  /** The last SPARK_SAMPLES CPU readings per sandbox (from `metrics` updates). */
  cpuHistory: Record<string, number[]> = {};
  /** The last 2 min of usage per sandbox (the drawer's sparklines), from the same `metrics`. */
  usage: Record<string, UsageSample[]> = {};
  /** The drawer's saved width (workspace.json `sandboxes_drawer_width`). */
  drawerWidth: number = SANDBOXES_DRAWER_WIDTH.default;
  /** The width while the splitter is dragged (not saved yet). */
  dragWidth: number | null = null;
  /** This page's width (the drawer is at most half of it). */
  pageWidth = 0;
  private widthMoved = false;
  /** Each row's start time when the samples were last pruned. */
  private startedSeen = new Map<string, number | null>();
  private widthSave: ReturnType<typeof setTimeout> | null = null;
  private resize: ResizeObserver | null = null;
  /** What the Name column needs (the longest shown name, padded) in a table that wide, px; measured after each render. */
  nameFit: { need: number; table: number } = { need: 0, table: 0 };
  private measuring: number | null = null;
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
      grid-template-columns: minmax(0, 1fr) 8px var(--drawer-w, 440px);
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
      padding-left: 6px;
      padding-right: 6px;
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
    void this.loadDrawerWidth();
    if (typeof ResizeObserver !== "undefined") {
      this.resize = new ResizeObserver((entries) => (this.pageWidth = Math.round(entries[0]?.contentRect.width ?? 0)));
      this.resize.observe(this);
    }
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
    this.confirmUp = false;
    this.refocus = null;
    if (this.tick) clearInterval(this.tick);
    this.tick = null;
    this.unlistenDrop?.();
    this.unlistenDrop = null;
    this.resize?.disconnect();
    this.resize = null;
    if (this.measuring !== null) cancelAnimationFrame(this.measuring);
    this.measuring = null;
    this.flushWidth();
  }

  /** The saved drawer width; the default stays if it cannot be read (or the splitter moved meanwhile). */
  private async loadDrawerWidth(): Promise<void> {
    try {
      const width = await sandboxesDrawerWidthGet();
      if (!this.widthMoved) this.drawerWidth = width;
    } catch (err) {
      console.warn(`nanosb: could not read the Sandboxes drawer width: ${errorText(err)}`);
    }
  }

  /** Keep the drawer at `width` and save it a moment later (one write per burst of keys). */
  private setDrawerWidth(width: number): void {
    this.widthMoved = true;
    this.dragWidth = null;
    this.drawerWidth = width;
    if (this.widthSave) clearTimeout(this.widthSave);
    this.widthSave = setTimeout(() => this.flushWidth(), WIDTH_SAVE_MS);
  }

  private flushWidth(): void {
    if (!this.widthSave) return;
    clearTimeout(this.widthSave);
    this.widthSave = null;
    sandboxesDrawerWidthSet(this.drawerWidth).catch((err: unknown) => notifyError("Could not save the drawer width", err, { source: "sandboxes" }));
  }

  /** The splitter on the drawer's left edge (reverse: moving it left widens the drawer). */
  private renderSplitter(width: number) {
    const { min, max } = sandboxesDrawerBounds(this.pageWidth);
    return html`<nsb-splitter
      reverse
      label="Resize details"
      title="Drag to resize · double-click to reset"
      .value=${width}
      .min=${min}
      .max=${max}
      @input=${(e: CustomEvent<NumberDetail>) => (this.dragWidth = e.detail.value)}
      @change=${(e: CustomEvent<NumberDetail>) => this.setDrawerWidth(e.detail.value)}
      @reset=${() => this.setDrawerWidth(SANDBOXES_DRAWER_WIDTH.default)}
    ></nsb-splitter>`;
  }

  /** Close the drawer and put focus back on its table row. */
  private async closeDrawer(): Promise<void> {
    const name = this.selected;
    this.selected = null;
    await this.updateComplete;
    if (name) [...this.renderRoot.querySelectorAll<HTMLElement>("tbody tr")].find((tr) => tr.dataset.name === name)?.focus();
  }

  /** Apply a backend patch to the rows (the shell does the same to its copy). */
  applyPatch(patch: Pick<SandboxesPatch, "upserted" | "removed">): void {
    this.rows = applyPatch(this.rows, patch);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    // A removed or filtered-out row is no longer selected (never deleted unseen).
    // Nor is one the app acts on (stopping, being removed): it can't be deleted now.
    if (changed.has("rows") || changed.has("filter") || changed.has("query") || changed.has("picked")) {
      this.picked = keepShown(this.picked, this.pickable.map((r) => r.name));
    }
    if (changed.has("rows")) {
      this.pruneSamples();
      this.answered();
    }
    if (this.confirm) this.confirmUp = true;
    const act = this.focusedAction();
    const tr = act?.closest<HTMLElement>("tr") ?? this.focusedIn();
    const name = tr instanceof HTMLTableRowElement ? tr.dataset.name : undefined;
    this.held = tr instanceof HTMLTableRowElement && name ? { name, action: act ? (act.dataset.action ?? "") : null, at: this.rowEls().indexOf(tr) } : null;
    if (!changed.has("metrics")) return;
    const before = changed.get("metrics") as Record<string, MetricsEvent> | undefined;
    const next = { ...this.cpuHistory };
    const usage = { ...this.usage };
    const t = Date.now();
    for (const [name, m] of Object.entries(this.metrics)) {
      if (before?.[name] === m) continue;
      next[name] = [...(next[name] ?? []), m.cpu_pct].slice(-SPARK_SAMPLES);
      usage[name] = pushUsage(usage[name] ?? [], m, t);
    }
    this.cpuHistory = next;
    this.usage = usage;
  }

  /**
   * Drop the usage samples of sandboxes no longer listed, and of one that
   * started again (a new start time, or starting): its sparklines begin anew.
   */
  private pruneSamples(): void {
    const keep = (name: string): boolean => {
      const row = this.rows.find((r) => r.name === name);
      return !!row && row.state !== "starting" && row.started_at_ms === (this.startedSeen.get(name) ?? row.started_at_ms);
    };
    const drop = (map: Record<string, unknown>) => Object.keys(map).some((n) => !keep(n));
    if (drop(this.usage) || drop(this.cpuHistory)) {
      this.usage = Object.fromEntries(Object.entries(this.usage).filter(([n]) => keep(n)));
      this.cpuHistory = Object.fromEntries(Object.entries(this.cpuHistory).filter(([n]) => keep(n)));
    }
    this.startedSeen = new Map(this.rows.map((r) => [r.name, r.started_at_ms]));
  }

  get visibleRows(): SandboxRow[] {
    return filterRows(this.rows, this.filter, this.query);
  }

  /** The shown rows that can be ticked for delete: not those the app acts on. */
  private get pickable(): SandboxRow[] {
    return this.visibleRows.filter((r) => busyReason(r) === null);
  }

  /** The core's state for an action arrived: the row shows that now. */
  private answered(): void {
    const left = Object.entries(this.inflight).filter(([name, f]) => this.rows.find((r) => r.name === name)?.state === f.state);
    if (left.length < Object.keys(this.inflight).length) this.inflight = Object.fromEntries(left);
  }

  /** What of this view has the keyboard focus. */
  private focusedIn(): Element | null {
    return this.shadowRoot?.activeElement ?? null;
  }

  /** The row action with the keyboard focus, if any. */
  private focusedAction(): HTMLButtonElement | null {
    return this.focusedIn()?.closest<HTMLButtonElement>(".rowact button") ?? null;
  }

  private rowEls(): HTMLElement[] {
    return [...this.renderRoot.querySelectorAll<HTMLElement>("tbody tr[data-name]")];
  }

  /** The row of `name`; when that is gone, the one now at its place (`at`). */
  private rowEl(name: string, at = 0): HTMLElement | undefined {
    const rows = this.rowEls();
    return rows.find((tr) => tr.dataset.name === name) ?? rows[Math.min(Math.max(at, 0), rows.length - 1)];
  }

  /** The focused row, or its action, went away, off, or became another one: the row, or the one now at its place, keeps the focus. */
  private keepFocus(): void {
    const held = this.held;
    this.held = null;
    if (!held) return;
    const at = this.focusedAction();
    if (held.action !== null && at && !at.disabled && at.dataset.action === held.action) return;
    const row = this.rowEl(held.name, held.at);
    if (row && row !== this.focusedIn()) row.focus();
  }

  /** A confirm closed and its opener is gone or off: the row (or the drawer's ×) takes the focus; a removed row's, the one now at its place (`at`). */
  private focusAfterConfirm(name: string, drawer: boolean, at = 0): void {
    this.refocus = { name, drawer, at };
    // Else once the dialog is gone, however long that takes: until then the focus is in it.
    if (!this.confirmUp) void this.updateComplete.then(() => this.moveFocusOn());
  }

  /** The dialog is gone and gave the focus back to its opener, if that is there still. */
  private confirmLeft(): void {
    this.confirmUp = this.confirm !== null;
    if (!this.confirmUp) this.moveFocusOn();
  }

  /** See {@link focusAfterConfirm}. An opener that goes later is {@link keepFocus}'s. */
  private moveFocusOn(): void {
    const to = this.refocus;
    this.refocus = null;
    // (In the closed dialog it is as good as nowhere.)
    const lost = !document.activeElement || document.activeElement === document.body || this.focusedIn()?.closest("nsb-dialog.confirm");
    if (!to || !this.isConnected || !lost) return;
    const d = to.drawer ? this.renderRoot.querySelector<NsbSandboxDrawer>("nsb-sandbox-drawer") : null;
    if (d) d.focusClose();
    else this.rowEl(to.name, to.at)?.focus();
  }

  protected updated(): void {
    this.keepFocus();
    // After the frame, not inside this update (a change here would ask for another at once).
    if (this.measuring === null) {
      this.measuring = requestAnimationFrame(() => {
        this.measuring = null;
        this.measureNames();
      });
    }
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

  /** Note what the Name column needs: its longest name as drawn, its padding and 1 px. */
  private measureNames(): void {
    const table = this.renderRoot.querySelector<HTMLElement>("table");
    if (!table) return;
    let need = 0;
    for (const b of this.renderRoot.querySelectorAll<HTMLElement>("tbody td:nth-child(2) > b")) {
      const td = b.parentElement as HTMLElement;
      const css = getComputedStyle(td);
      const range = document.createRange();
      range.selectNodeContents(b);
      need = Math.max(need, range.getBoundingClientRect().width + parseFloat(css.paddingLeft) + parseFloat(css.paddingRight) + 1);
    }
    const width = table.getBoundingClientRect().width;
    if (Math.abs(need - this.nameFit.need) > 0.5 || Math.abs(width - this.nameFit.table) > 0.5) this.nameFit = { need, table: width };
  }

  /** Show `action`'s spinner on `name` from now until its row's state says it, or `fn` settles. */
  private async track<T>(name: string, action: SandboxAction, fn: () => Promise<T>): Promise<T> {
    const mine: Inflight = { action, state: this.rows.find((r) => r.name === name)?.state ?? null };
    this.inflight = { ...this.inflight, [name]: mine };
    try {
      return await fn();
    } finally {
      if (this.inflight[name] === mine) {
        const { [name]: _done, ...rest } = this.inflight;
        this.inflight = rest;
      }
    }
  }

  /** Ask for confirmation when the action is destructive, else run it (`drawer`: asked for in the drawer). */
  requestAction(name: string, action: SandboxAction, drawer = false): void {
    if (this.inflight[name]) return;
    const row = this.rows.find((r) => r.name === name);
    if (action === "restart" || action === "stop") {
      const ask = restartConfirm(name, row, () => {
        this.focusAfterConfirm(name, drawer);
        return this.track(name, action, () => sandboxAction(name, action));
      });
      if (ask) {
        this.confirm = action === "restart" ? ask : { ...ask, title: `Stop ${name}?`, body: `The sandbox shuts down.${snapshotLost(row)}`, label: "Stop" };
        return;
      }
    }
    if (!needsConfirm(action)) {
      void this.run(`Could not ${ACTION_LABEL[action].toLowerCase()} ${name}`, () => this.track(name, action, () => sandboxAction(name, action)));
      return;
    }
    if (action === "remove") {
      void this.askRemove(name, drawer);
      return;
    }
    this.confirm = {
      title: `${ACTION_LABEL[action]} ${name}?`,
      body: `The sandbox is stopped immediately without a graceful shutdown.${snapshotLost(row)}`,
      ends: endsWith(row),
      label: ACTION_LABEL[action],
      run: () => {
        this.focusAfterConfirm(name, drawer);
        return this.track(name, action, () => sandboxAction(name, action));
      }
    };
  }

  /**
   * Confirm a remove (sketch 2c″): "It is removed with its state.", "It is
   * stopped first." and "Stop and remove" for a running one, "Project work
   * is saved to its branch first." when it has some. The core stops and
   * waits for a sandbox that is not stopped (its row may be stale), saves
   * its project work, then removes it: the dialog stays busy meanwhile and
   * keeps a refusal.
   */
  private async askRemove(name: string, drawer: boolean): Promise<void> {
    // A file of it open with unsaved edits: Save / Discard / Cancel first.
    if (!(await askUnsaved([name]))) return;
    const row = this.rows.find((r) => r.name === name);
    const running = !!row && !isStopped(row);
    // If the core cannot tell, say so anyway (the save runs whenever there is a clone).
    const [work, lost] = await Promise.all([
      sandboxesProjectWork([name]).catch((): string[] => [name]),
      sandboxesUnsavedFiles([name]).catch((): UnsavedFiles[] => [])
    ]);
    const files = lost.find((u) => u.sandbox === name) ?? null;
    if (files && !files.unknown) {
      this.confirm = { ...this.saveAndRemove(name, drawer, running, files), ends: endsWith(row) };
      return;
    }
    this.confirm = {
      title: `Remove ${name}?`,
      body: [
        "It is removed with its state.",
        ...(running ? [`It is stopped first.${snapshotLost(row)}`] : []),
        ...(work.includes(name) ? ["Project work is saved to its branch first."] : []),
        "This cannot be undone.",
        ...(files?.unknown ? [LOST_WITH_IT] : [])
      ].join(" "),
      ends: endsWith(row),
      label: running ? "Stop and remove" : "Remove",
      stay: true,
      run: async (progress) => {
        progress?.(running ? "Stopping…" : "Removing…");
        const at = this.visibleRows.findIndex((r) => r.name === name);
        try {
          await this.track(name, "remove", () => whileRemoving(name, () => sandboxStopAndRemove(name)));
        } catch (err) {
          const e = toApiError(err);
          if (onItsDisk(e.code)) this.confirm = this.loseWork(name, drawer, e.message, e.code);
          else if (e.code === "SaveFailed") this.confirm = this.keepClone(name, drawer, e.message);
          else throw err;
        } finally {
          this.focusAfterConfirm(name, drawer, at);
        }
      }
    };
  }

  /**
   * A sandbox with no project whose files are only in it (sketch 3n): Save
   * and remove (the folder dialog, every group copied, then the removal;
   * nothing is removed unless every file was saved), or Remove without
   * saving.
   */
  private saveAndRemove(name: string, drawer: boolean, running: boolean, files: UnsavedFiles): Confirm {
    const remove = async () => {
      const at = this.visibleRows.findIndex((r) => r.name === name);
      try {
        await this.track(name, "remove", () => whileRemoving(name, () => sandboxStopAndRemove(name)));
      } finally {
        this.focusAfterConfirm(name, drawer, at);
      }
    };
    const one = files.groups.length === 1;
    return {
      title: `Remove ${name}?`,
      body: `${running ? "It is stopped first and removed" : "It is removed"} with its state. This cannot be undone. ${lossText(files)} ${one ? "is" : "are"} only in this sandbox and would be deleted.`,
      label: "Save and remove",
      stay: true,
      alt: { label: "Remove without saving", run: remove },
      run: async (progress) => {
        const dest = await openDialog({ directory: true, multiple: false, title: `Save the files of ${name} to a folder` });
        if (dest === null || Array.isArray(dest)) throw { code: "Cancelled", message: "No folder was chosen: nothing was removed." };
        for (const g of files.groups) {
          progress?.(`Saving ${g.name}…`);
          const res = await sandboxSaveFiles(name, g.group, dest);
          if (res.differs.length > 0) throw { code: "Conflict", message: `${res.dest} has other copies of ${res.differs.length} ${res.differs.length === 1 ? "file" : "files"}: choose another folder. Nothing was removed.` };
          if (res.skipped.length > 0) throw { code: "Conflict", message: `Not every file was saved (${res.skipped.map((x) => x.path).join(", ")}). Nothing was removed.` };
        }
        progress?.(running ? "Stopping…" : "Removing…");
        await remove();
        notify({ tone: "success", title: `Saved and removed ${name}`, detail: `Its files are in ${dest}.`, source: "sandboxes" });
      }
    };
  }

  /**
   * Its work is on its own disk alone (Windows, `why`): Save and remove (start
   * it without its workload, stop it, which saves, and remove it only if all
   * of it was saved; else this again with what is still missing), or remove
   * it and lose that work. `UnsavedWorkStuck` (what is missing must be fixed in
   * the sandbox, or it does not start) offers only the latter, and so does
   * `SavedWork`: all was saved that a save brings, which is not all there may be.
   */
  private loseWork(name: string, drawer: boolean, why: string, code: OnItsDisk): Confirm {
    const canSave = code === "UnsavedWork";
    const saved = code === "SavedWork";
    const saveAndRemove = async (): Promise<void> => {
      this.saving = new Set([...this.saving, name]);
      try {
        await this.track(name, "restart", () => sandboxSaveWork(name));
        await this.track(name, "remove", () => whileRemoving(name, () => sandboxStopAndRemove(name)));
      } catch (err) {
        const e = toApiError(err);
        if (!onItsDisk(e.code)) throw err;
        this.confirm = this.loseWork(name, drawer, e.message, e.code);
      } finally {
        this.saving = new Set([...this.saving].filter((n) => n !== name));
      }
    };
    return {
      title: saved ? `Remove ${name} and its disk?` : `${name}'s work is only on its disk`,
      body: canSave ? `${why} Save and remove starts it without its workload, stops it to save its work, then removes it.` : why,
      label: saved ? "Remove anyway" : "Remove and lose its work",
      stay: true,
      alt: canSave ? { label: "Save and remove", plain: true, run: saveAndRemove } : undefined,
      run: async (progress) => {
        progress?.("Removing…");
        const at = this.visibleRows.findIndex((r) => r.name === name);
        await this.track(name, "remove", () => whileRemoving(name, () => sandboxStopAndRemove(name, true)));
        this.focusAfterConfirm(name, drawer, at);
      }
    };
  }

  /** Its project work can't be saved (`why`): go on, and leave the clone where it is? */
  private keepClone(name: string, drawer: boolean, why: string): Confirm {
    return {
      title: `Could not save ${name}'s work`,
      body: why,
      label: "Remove, keep the clone",
      stay: true,
      run: async (progress) => {
        progress?.("Removing…");
        const at = this.visibleRows.findIndex((r) => r.name === name);
        await this.track(name, "remove", () => whileRemoving(name, () => sandboxStopAndRemove(name, true)));
        this.focusAfterConfirm(name, drawer, at);
      }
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
    if (!(await askUnsaved(names))) return;
    const running = rows.filter((r) => !isStopped(r)).map((r) => r.name);
    const one = rows.length === 1;
    const stops =
      running.length === 0
        ? ""
        : ` ${shortList(running)} ${running.length === 1 ? "is running: it is" : "are running: they are"} stopped first.${snapshotsLost(rows)}`;
    // A pane's clone or one the sandbox's config names is committed and
    // fetched back before removal. If the core cannot tell, say so anyway
    // (the save runs whenever there is a clone).
    const [withWork, lost] = await Promise.all([
      sandboxesProjectWork(names).catch((): string[] => names),
      sandboxesUnsavedFiles(names).catch((): UnsavedFiles[] => [])
    ]);
    const saves = withWork.length > 0 ? " Project work is saved to its branch first." : "";
    const loses = lost.length > 0 ? ` Files only in ${lost.length === 1 ? "this sandbox" : "these sandboxes"} would be deleted: ${lost.map((u) => `${u.sandbox}: ${lossText(u)}`).join("; ")}.` : "";
    this.confirm = {
      title: `Delete ${count(rows.length, SANDBOX)}?`,
      body: `${shortList(names)} ${one ? "is" : "are"} removed with ${one ? "its" : "their"} state.${stops}${saves} This cannot be undone.${loses}`,
      ends: endsWith(...rows),
      label: running.length > 0 ? "Stop and delete" : "Delete",
      // Busy with its progress until every row was tried.
      stay: true,
      run: async (progress) => {
        this.picked = [];
        // The core stops and waits for a running one, saves its project
        // work, and only then removes it (never a bare remove).
        const report = await runBulk(
          rows.map((r) => {
            // Asked for elsewhere while the dialog was open.
            const now = this.rows.find((x) => x.name === r.name);
            return { label: r.name, item: r, skip: now ? (busyReason(now)?.slice(r.name.length + 1) ?? null) : null };
          }),
          (r) => whileRemoving(r.name, () => sandboxStopAndRemove(r.name)),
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
      // The run may have asked something else ({@link keepClone}).
      if ((await runStaying(c, (s) => (this.confirmRun = s))) && this.confirm === c) this.confirm = null;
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
    return html`<td title=${cpuTitle(m)}>
      <span class="spark" aria-hidden="true">${samples.map((p) => html`<i style="height:${sparkHeight(p)}px"></i>`)}</span
      >${Math.round(m.cpu_pct)}%
    </td>`;
  }

  private renderRow(row: SandboxRow) {
    const m = this.metrics[row.name];
    const live = row.state === "running";
    const agent = row.agent ? [row.agent, row.model].filter(Boolean).join(" · ") : row.image;
    const code = exitCode(row);
    const status = isStopped(row) && code !== null ? `${row.state === "stopped" ? "exited" : row.state} ${code}` : snapshotted(row) ? "snapshotting" : row.state;
    const spinning = this.saving.has(row.name) && !isStopped(row) ? "Saving its work" : SPINNING[row.state];
    const asked = this.inflight[row.name]?.action;
    const uptime = (live || row.state === "starting" || row.state === "paused" || row.state === "pausing" || row.state === "resuming" || snapshotted(row)) && row.started_at_ms !== null ? duration(this.now - row.started_at_ms) : "—";
    const picked = this.picked.includes(row.name);
    return html`<tr
      class="pickable ${row.name === this.selected ? "sel" : ""} ${picked ? "picked" : ""}"
      tabindex="0"
      data-name=${row.name}
      @click=${() => (this.selected = row.name)}
      @keydown=${(e: KeyboardEvent) => {
        if (e.key === "Escape" && this.selected !== null && e.target === e.currentTarget) {
          e.preventDefault();
          void this.closeDrawer();
          return;
        }
        if (busyReason(row) === null) rowKeydown(e, row.name, this.picked, this.setPicked);
      }}
    >
      <td class="pk">${renderRowBox(row.name, row.name, this.picked, this.setPicked, busyReason(row))}</td>
      <td><b>${row.name}</b></td>
      <td><span class="mono">${agent}</span></td>
      <td>${spinning
        ? html`<span class="st" role="status" title=${row.saving_bytes !== null ? savingWords(row.saving_bytes) : row.overdue ? `${spinning} is ${SLOW}` : nothing}><nsb-progress circular plain size="12" aria-hidden="true"></nsb-progress>${spinning}</span>`
        : html`<span class="st"><span class="dot ${dotClass(row.state)}"></span>${status}</span>`}</td>
      ${this.renderCpu(row, m)}
      <td class=${live && m ? "" : "muted"} title=${live && m ? memTitle(m) : nothing}>${live && m ? bytes(m.mem_bytes) : "—"}</td>
      ${row.ports.length > 0 ? html`<td><span class="mono">${row.ports.join(", ")}</span></td>` : html`<td class="muted">—</td>`}
      <td class=${uptime === "—" ? "muted" : ""}>${uptime}</td>
      <td class="acts" @click=${(e: Event) => e.stopPropagation()}>
        <span class="rowact">
          ${repeat(rowActions(row, this.capabilities), (a) => a.action, (a) => {
            const busy = a.busy === true || (asked !== undefined && asked === a.action);
            const label = busy ? `${ACTION_DOING[a.action as SandboxAction]} ${row.name}` : `${a.label} ${row.name}`;
            return html`<button
              class="ib"
              data-action=${a.action}
              aria-label=${label}
              aria-busy=${busy ? "true" : nothing}
              title=${busy ? label : (a.disabled ?? (asked ? `${ACTION_DOING[asked]} ${row.name}` : label))}
              ?disabled=${a.disabled !== null || asked !== undefined}
              @click=${() => this.rowAction(row, a)}
            >
              ${busy ? html`<nsb-progress circular plain size="14" aria-hidden="true"></nsb-progress>` : barIcon(ACTION_ICON[a.action])}
            </button>`;
          })}
        </span>
      </td>
    </tr>`;
  }

  private renderConfirm() {
    return renderConfirmDialog(
      this,
      this.confirm,
      (ok, value) => {
        const alt = this.confirm?.alt;
        if (ok) void this.confirmed();
        else {
          this.confirm = null;
          this.confirmRun = CONFIRM_IDLE;
          if (value === "alt" && alt) void this.run(`Could not ${alt.label.toLowerCase()}`, alt.run);
        }
      },
      this.confirmRun,
      () => this.confirmLeft()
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
    const ids = this.pickable.map((r) => r.name);
    const selected = this.rows.find((r) => r.name === this.selected) ?? null;
    const stopped = this.rows.filter(isStopped).length;
    const drawerW = clampSandboxesDrawer(this.dragWidth ?? this.drawerWidth, this.pageWidth);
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
      <div class="split ${selected ? "open" : ""}" style=${selected ? `--drawer-w:${drawerW}px` : ""}>
        <div class="tablewrap">
          ${rows.length === 0
            ? html`<div class="empty">${this.rows.length === 0 ? "No sandboxes yet." : "No sandboxes match this filter."}</div>`
            : html`<table @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
                <colgroup>${fitName(selected ? COLUMN_WIDTHS_DRAWER : COLUMN_WIDTHS, this.nameFit.table, this.nameFit.need).map((w) => html`<col style="width:${w}%" />`)}</colgroup>
                <thead><tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "sandboxes")}</th><th>Name</th><th>Agent / image</th><th>State</th><th>CPU</th><th>Mem</th><th>Ports</th><th>Uptime</th><th></th></tr></thead>
                <tbody>${rows.map((r) => this.renderRow(r))}</tbody>
              </table>`}
        </div>
        ${selected ? this.renderSplitter(drawerW) : nothing}
        ${selected
          ? html`<nsb-sandbox-drawer
              .row=${selected}
              .metrics=${this.metrics[selected.name] ?? null}
              .usage=${this.usage[selected.name] ?? []}
              .capabilities=${this.capabilities}
              .now=${this.now}
              .inflight=${this.inflight[selected.name]?.action ?? null}
              @nsb-action=${(e: CustomEvent<SandboxActionDetail>) => this.requestAction(e.detail.name, e.detail.action, true)}
              @nsb-close=${() => void this.closeDrawer()}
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
