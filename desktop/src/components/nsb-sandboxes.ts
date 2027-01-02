import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { repeat } from "lit/directives/repeat.js";
import { askUnsaved, whileRemoving } from "../quit-guard";
import "@nanosandbox/ui/text-field";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/splitter";
import type { NumberDetail } from "@nanosandbox/ui/slider";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { boxSizing, pageStyles } from "../styles/shared";
import { Pager, pagerStyles } from "./pager";
import "@nanosandbox/ui/segmented";
import "./nsb-agent-icon";
import "./nsb-split-button";
import {
  addonAct,
  sandboxAction,
  sandboxStopAndRemove,
  sandboxesUnsavedFiles,
  sandboxesDrawerWidthGet,
  sandboxesDrawerWidthSet,
  sandboxesProjectWork
} from "../ipc/client";
import { SANDBOXES_DRAWER_WIDTH, SLOW, clampSandboxesDrawer, pushUsage, sandboxesDrawerBounds, savingWords, type UsageSample } from "../sandbox-drawer";
import { notify } from "../notices";
import { lossText } from "../changed-files";
import type { UnsavedFiles } from "../ipc/bindings/UnsavedFiles";
import { errorText, humanError, notifyError } from "../errors";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { SandboxesPatch } from "../ipc/bindings/SandboxesPatch";
import type { AddOnAct } from "../ipc/bindings/AddOnAct";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import { OPEN_PLACE_EVENT, PLACE_ACT, actFailed, filterPlaceRows, placeDeletable, placeEnded, placeEnds, placeLabel, placeLine, placeLosses, placeRows, placesRunning, removeQuestion, rowActs, stopQuestion, viewOf, type OpenPlaceDetail, type PlaceRow } from "../places";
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
import { askDelete, type DeleteHost } from "./delete-sandbox";
import { barIcon, barIconStyles, iconButtonStyles } from "./icons";
import { bulkNotice, count, keepShown, runBulk, shortList, type BulkTarget, type Noun } from "../bulk";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";

const SANDBOX: Noun = ["sandbox", "sandboxes"];
const STOPPED: Noun = ["stopped sandbox", "stopped sandboxes"];
/** What a question calls the sandboxes of this computer, beside those of a place. */
const HERE = "On this computer";
/** Why one that had stopped when it was asked is left alone. */
const RESTARTED = "started again";
/** The robot before a name (24 px) and the gap to it. */
const NAME_ICON = 36;

/**
 * The table's columns in %: tick box, Name, Agent / image, State, CPU, Mem,
 * Ports, Uptime and the row actions.
 */
export const COLUMN_WIDTHS = [3.5, 21, 17.5, 11.5, 8.5, 8.5, 10.5, 7.5, 11.5] as const;

/** The Agent / image column's least width (px) when Name takes room from it. */
export const AGENT_MIN_WIDTH = 72;

/**
 * `widths` (%) with the Name column (index 1) at least `need` px of a
 * `table` px wide table, the room taken from Agent / image (index 2), which
 * cuts a long value anyway, down to {@link AGENT_MIN_WIDTH}. The sketch's
 * widths hold a name on macOS; another OS's text rendering (Linux: no
 * subpixel positioning, a little wider) or a longer generated name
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
  removing: "Deleting"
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
    places: { attribute: false },
    placeBusy: { state: true },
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
  /** The add-on's places: their sandboxes follow this computer's. */
  places: AddOnPlace[] = [];
  /** What was asked of a place's sandbox, by row key, until its answer. */
  placeBusy: Record<string, AddOnAct> = {};
  metrics: Record<string, MetricsEvent> = {};
  capabilities: string[] = [];
  filter: SandboxFilter = "all";
  query = "";
  selected: string | null = null;
  now = Date.now();
  confirm: Confirm | null = null;
  /** What is ticked for bulk delete (shown rows only): names here, and the keys of rows in places. */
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

  private readonly pages = new Pager(this, "sandboxes");

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    ${iconButtonStyles}
    ${bulkStyles}
    ${pageStyles}
    ${pagerStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 14px;
      min-height: 0;
      min-width: 0;
      flex: 1;
      align-self: stretch;
      justify-self: stretch;
      position: relative;
    }
    .filters nsb-text-field {
      --nsb-control-width: 280px;
      width: 280px;
    }
    .filters nsb-text-field::part(field) {
      background: var(--bg-surface);
    }
    .panel table {
      min-width: ${TABLE_MIN_WIDTH}px;
    }
    /* The row actions: icon buttons, so less padding keeps the row height. */
    .panel td.acts {
      padding: 4px 14px 4px 4px;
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
    td b {
      display: block;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .nm {
      display: flex;
      align-items: center;
      gap: 12px;
      min-width: 0;
    }
    .nm nsb-agent-icon {
      --agent-icon: 24px;
    }
    .nm > span {
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .place {
      flex: none;
      padding: 1px 7px;
      border-radius: var(--radius-full);
      background: var(--bg-app);
      font-size: var(--fs-xs);
      color: var(--text-subtle);
    }
    tr.away {
      cursor: default;
    }
    .line {
      display: block;
      overflow: hidden;
      text-overflow: ellipsis;
      font-size: var(--fs-xs);
      color: var(--text-muted);
    }
    .mono {
      font: var(--fs-xs) var(--mono);
      color: var(--text-subtle);
    }
    .muted {
      color: var(--text-muted);
    }
    .st {
      display: inline-flex;
      align-items: center;
      gap: 7px;
      padding: 4px 10px;
      border-radius: var(--radius-full);
      background: var(--bg-app);
      font-size: var(--fs-xs);
      font-weight: 600;
      color: var(--text-subtle);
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
      justify-content: flex-end;
    }
    /* The drawer lies over the page: a floating card at the window's right side. */
    .veil {
      position: fixed;
      inset: 34px 0 0 0;
      z-index: 19;
      background: var(--scrim);
    }
    .over {
      position: fixed;
      inset: 34px 14px 14px auto;
      z-index: 20;
      width: var(--drawer-w, 480px);
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: minmax(0, 1fr);
    }
    .over nsb-splitter {
      --border: transparent;
      position: absolute;
      inset: 0 auto 0 -8px;
      z-index: 1;
    }
    .over nsb-sandbox-drawer {
      border: 1px solid var(--border);
      border-radius: var(--radius-lg);
      box-shadow: var(--shadow-3);
      overflow: hidden;
      animation: drawer-in var(--motion-base) var(--ease-decelerate);
    }
    @keyframes drawer-in {
      from {
        transform: translateX(40px);
        opacity: 0;
      }
    }
    @media (prefers-reduced-motion: reduce) {
      .over nsb-sandbox-drawer {
        animation: none;
      }
    }
    .scrim.import {
      position: fixed;
      inset: 34px 0 0 0;
      display: flex;
      justify-content: center;
      align-items: flex-start;
      padding-top: 70px;
      overflow: auto;
      z-index: 30;
      background: var(--scrim);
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
    if (["rows", "places", "placeBusy", "filter", "query", "picked"].some((k) => changed.has(k))) {
      this.picked = keepShown(this.picked, [...this.pickable.map((r) => r.name), ...this.pickableAway.map((r) => r.key)]);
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

  /** The same of the places' sandboxes: those the add-on can delete now. */
  private get pickableAway(): PlaceRow[] {
    return filterPlaceRows(placeRows(this.places), this.filter, this.query).filter((r) => this.awayOff(r) === null);
  }

  /** Why a place's sandbox can't be deleted now; null: it can. */
  private awayOff(row: PlaceRow): string | null {
    const asked = this.placeBusy[row.key];
    if (asked) return `${PLACE_ACT[asked].doing} ${row.box.name}`;
    return placeDeletable(row) ? null : `${row.box.name} can't be deleted now`;
  }

  /** What a bulk delete does with each of `rows`: one that went or is being deleted meanwhile is left alone. */
  private awayTargets(rows: readonly PlaceRow[]): BulkTarget<PlaceRow>[] {
    const now = placeRows(this.places);
    return rows.map((r) => {
      const is = now.find((x) => x.key === r.key);
      const asked = this.placeBusy[r.key];
      return { label: placeLabel(r), item: r, skip: !is ? "already gone" : asked ? PLACE_ACT[asked].doing.toLowerCase() : placeEnded(r) && !placeEnded(is) ? RESTARTED : null };
    });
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
    for (const b of this.renderRoot.querySelectorAll<HTMLElement>("tbody .nm b")) {
      const td = b.closest("td") as HTMLElement;
      const css = getComputedStyle(td);
      const range = document.createRange();
      range.selectNodeContents(b);
      const place = b.closest(".nm")?.querySelector(".place")?.getBoundingClientRect().width;
      need = Math.max(need, (place ? place + 16 : 0) + range.getBoundingClientRect().width + parseFloat(css.paddingLeft) + parseFloat(css.paddingRight) + NAME_ICON + 1);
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
      void askDelete(this.deleteHost(drawer), name);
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

  /** What the delete flow asks and shows here (`drawer`: asked for in the drawer). */
  private deleteHost(drawer: boolean): DeleteHost {
    return {
      row: (name) => this.rows.find((r) => r.name === name) ?? null,
      ask: (c) => (this.confirm = c),
      track: (name, action, fn) => {
        const at = this.visibleRows.findIndex((r) => r.name === name);
        return this.track(name, action, fn).finally(() => action === "remove" && this.focusAfterConfirm(name, drawer, at));
      },
      saving: (name, on) => (this.saving = new Set(on ? [...this.saving, name] : [...this.saving].filter((n) => n !== name))),
      source: "sandboxes"
    };
  }

  /** Confirm, then remove every stopped/error sandbox, here and in the places. */
  requestPrune(): Promise<void> {
    return this.askDelete(this.endedHere, this.endedAway, STOPPED);
  }

  /** The sandboxes of this computer that "Delete stopped" takes. */
  private get endedHere(): SandboxRow[] {
    return this.rows.filter((r) => isStopped(r) && busyReason(r) === null);
  }

  /** The places' sandboxes that "Delete stopped" takes. */
  private get endedAway(): PlaceRow[] {
    return placeRows(this.places).filter((r) => placeEnded(r) && this.awayOff(r) === null);
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /**
   * Confirm, then remove every ticked sandbox (running ones are stopped
   * first, as the confirm says) and report the result in one notification.
   */
  requestBulkDelete(): Promise<void> {
    return this.askDelete(
      this.visibleRows.filter((r) => this.picked.includes(r.name)),
      this.pickableAway.filter((r) => this.picked.includes(r.key)),
      SANDBOX
    );
  }

  /** The question and the delete for `rows` here and `away` in the places, which lose different things. */
  private async askDelete(rows: readonly SandboxRow[], away: readonly PlaceRow[], noun: Noun): Promise<void> {
    const total = rows.length + away.length;
    if (total === 0) return;
    const names = rows.map((r) => r.name);
    if (rows.length > 0 && !(await askUnsaved(names))) return;
    const running = rows.filter((r) => !isStopped(r)).map((r) => r.name);
    const one = rows.length === 1;
    const stops =
      running.length === 0
        ? ""
        : ` ${shortList(running)} ${running.length === 1 ? "is running: it is" : "are running: they are"} stopped first.${snapshotsLost(rows)}`;
    // A pane's clone or one the sandbox's config names is committed and
    // fetched back before removal. If the core cannot tell, say so anyway
    // (the save runs whenever there is a clone).
    const [withWork, lost] =
      rows.length === 0
        ? [[], []]
        : await Promise.all([
            sandboxesProjectWork(names).catch((): string[] => names),
            sandboxesUnsavedFiles(names).catch((): UnsavedFiles[] => [])
          ]);
    const saves = withWork.length > 0 ? " Project work is saved to its branch first." : "";
    const loses = lost.length > 0 ? ` Files only in ${lost.length === 1 ? "this sandbox" : "these sandboxes"} would be deleted: ${lost.map((u) => `${u.sandbox}: ${lossText(u)}`).join("; ")}.` : "";
    const here = `${shortList(names)} ${one ? "is" : "are"} removed with ${one ? "its" : "their"} state.${stops}${saves}`;
    const stopsAny = running.length > 0 || away.some((r) => !placeEnded(r));
    this.confirm = {
      title: `Delete ${count(total, noun)}?`,
      ...(away.length === 0
        ? { body: `${here} This cannot be undone.${loses}` }
        : { parts: [...(rows.length > 0 ? [{ title: HERE, text: `${here}${loses}` }] : []), ...placeLosses(away)], body: "This cannot be undone." }),
      ends: endsWith(...rows),
      label: stopsAny ? "Stop and delete" : "Delete",
      // Busy with its progress until every row was tried.
      stay: true,
      run: async (progress) => {
        const taken = [...names, ...away.map((r) => r.key)];
        this.picked = this.picked.filter((id) => !taken.includes(id));
        // The core stops and waits for a running one, saves its project
        // work, and only then removes it (never a bare remove).
        const report = await runBulk<SandboxRow | PlaceRow>(
          [
            ...rows.map((r) => {
              // Asked for elsewhere while the dialog was open.
              const now = this.rows.find((x) => x.name === r.name);
              const busy = now ? (busyReason(now)?.slice(r.name.length + 1) ?? null) : null;
              return { label: r.name, item: r, skip: busy ?? (now && isStopped(r) && !isStopped(now) ? RESTARTED : null) };
            }),
            ...this.awayTargets(away)
          ],
          (r) => ("box" in r ? this.askPlace(r, "remove") : whileRemoving(r.name, () => sandboxStopAndRemove(r.name))),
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
      <td><span class="nm"><nsb-agent-icon .agent=${row.agent}></nsb-agent-icon><span><b>${row.name}</b></span></span></td>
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

  /** Ask the add-on to do `act`; its row shows it until the answer. */
  private async askPlace({ place, box, key }: PlaceRow, act: AddOnAct): Promise<void> {
    this.placeBusy = { ...this.placeBusy, [key]: act };
    try {
      await addonAct(place.id, box.id, act);
    } finally {
      const { [key]: _done, ...rest } = this.placeBusy;
      this.placeBusy = rest;
    }
  }

  /** Ask the add-on; a stop or a remove only after the app's own confirm. A remove's keeps a refusal. */
  private requestPlace(row: PlaceRow, act: AddOnAct): void {
    const { box, key } = row;
    if (this.placeBusy[key]) return;
    const view = viewOf(act);
    if (view) {
      this.dispatchEvent(new CustomEvent<OpenPlaceDetail>(OPEN_PLACE_EVENT, { detail: { key, view }, bubbles: true, composed: true }));
      return;
    }
    const ask = (): Promise<void> => this.askPlace(row, act);
    if (act !== "remove") {
      const run = (): Promise<void> => this.run(actFailed(act, box.name), ask);
      if (act === "stop") this.confirm = { ...stopQuestion(row), run };
      else void run();
      return;
    }
    this.confirm = {
      ...removeQuestion(row),
      stay: true,
      run: async (progress) => {
        progress?.("Removing…");
        const at = this.rowEls().findIndex((tr) => tr.dataset.name === key);
        try {
          await ask();
        } finally {
          this.focusAfterConfirm(key, false, at);
        }
      }
    };
  }

  private renderPlaceRow(row: PlaceRow) {
    const { place, box, key } = row;
    const asked = this.placeBusy[key];
    const spinning = SPINNING[box.state];
    const line = placeLine(row);
    const uptime = box.started_ms !== null && (box.state === "running" || box.state === "starting") ? duration(this.now - box.started_ms) : "—";
    const off = this.awayOff(row);
    return html`<tr
      class="away pickable ${this.picked.includes(key) ? "picked" : ""}"
      tabindex="0"
      data-name=${key}
      @keydown=${(e: KeyboardEvent) => off === null && rowKeydown(e, key, this.picked, this.setPicked)}
    >
      <td class="pk">${renderRowBox(key, placeLabel(row), this.picked, this.setPicked, off)}</td>
      <td><span class="nm"><nsb-agent-icon .agent=${box.agent}></nsb-agent-icon><span><b>${box.name}</b></span><span class="place">${place.name}</span></span></td>
      <td>
        <span class="mono">${[box.agent, box.project, box.branch].filter(Boolean).join(" · ") || "—"}</span>
        ${line ? html`<span class="line" title=${line}>${line}</span>` : nothing}
      </td>
      <td>${spinning
        ? html`<span class="st" role="status"><nsb-progress circular plain size="12" aria-hidden="true"></nsb-progress>${spinning}</span>`
        : html`<span class="st"><span class="dot ${dotClass(box.state)}"></span>${box.state}</span>`}</td>
      <td class="muted">—</td>
      <td class="muted">—</td>
      <td class="muted">—</td>
      <td class=${uptime === "—" ? "muted" : ""} title=${placeEnds(row, this.now) ?? nothing}>${uptime}</td>
      <td class="acts">
        <span class="rowact">
          ${repeat(rowActs(row), (act) => act, (act) => {
            const { label, doing, icon } = PLACE_ACT[act];
            const busy = asked === act;
            const name = `${busy ? doing : label} ${box.name}`;
            return html`<button
              class="ib"
              data-action=${act}
              aria-label=${name}
              aria-busy=${busy ? "true" : nothing}
              title=${asked ? `${PLACE_ACT[asked].doing} ${box.name}` : name}
              ?disabled=${asked !== undefined}
              @click=${() => this.requestPlace(row, act)}
            >
              ${busy ? html`<nsb-progress circular plain size="14" aria-hidden="true"></nsb-progress>` : barIcon(icon)}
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
    const away = placeRows(this.places);
    const rows = [...this.visibleRows, ...filterPlaceRows(away, this.filter, this.query)];
    const total = this.rows.length + away.length;
    const shown = this.pages.rows(rows);
    const ids = shown.flatMap((r) => ("box" in r ? (this.awayOff(r) === null ? [r.key] : []) : busyReason(r) === null ? [r.name] : []));
    const selected = this.rows.find((r) => r.name === this.selected) ?? null;
    const stopped = this.endedHere.length + this.endedAway.length;
    const drawerW = clampSandboxesDrawer(this.dragWidth ?? this.drawerWidth, this.pageWidth);
    return html`
      <div class="pagehead">
        <h2>Sandboxes</h2>
        <span class="sub">${total} total · ${runningCount(this.rows) + placesRunning(away)} running</span>
        <div class="r">
          ${renderSelectBar(this.picked.length, () => void this.requestBulkDelete(), () => (this.picked = []))}
          <nsb-button class="prune" ?disabled=${stopped === 0} @click=${() => this.requestPrune()}>Delete stopped</nsb-button>
          <nsb-split-button></nsb-split-button>
        </div>
      </div>
      <div class="filters">
        <!-- free text: a filter matches any typed text -->
        <nsb-text-field
          type="search"
          label="Filter sandboxes"
          placeholder="Filter by name, agent, label…"
          .value=${live(this.query)}
          @input=${(e: CustomEvent<ValueDetail>) => {
            this.query = e.detail.value;
            this.pages.reset();
          }}
        ></nsb-text-field>
        <nsb-segmented
          fit
          class="states"
          label="State filter"
          .value=${this.filter}
          .options=${FILTERS.map((f) => ({ value: f.key, label: f.label }))}
          @change=${(e: CustomEvent<ValueDetail>) => {
            this.filter = e.detail.value as SandboxFilter;
            this.pages.reset();
          }}
        ></nsb-segmented>
      </div>
      <section class="panel">
        <div class="tablewrap">
          ${rows.length === 0
            ? html`<div class="blank">
                <nsb-agent-icon></nsb-agent-icon>
                <p>${total === 0 ? "No sandboxes yet." : "No sandboxes match this filter."}</p>
              </div>`
            : html`<table @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
                <colgroup class="pick">${fitName(COLUMN_WIDTHS, this.nameFit.table, this.nameFit.need).map((w) => html`<col style="width:${w}%" />`)}</colgroup>
                <thead><tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "sandboxes")}</th><th>Name</th><th>Agent / image</th><th>State</th><th>CPU</th><th>Mem</th><th>Ports</th><th>Uptime</th><th></th></tr></thead>
                <tbody>${shown.map((r) => ("box" in r ? this.renderPlaceRow(r) : this.renderRow(r)))}</tbody>
              </table>`}
        </div>
        ${this.pages.render()}
      </section>
      ${selected
        ? html`<div class="veil" @click=${() => void this.closeDrawer()}></div>
            <div class="over" style=${`--drawer-w:${drawerW}px`}>
              ${this.renderSplitter(drawerW)}
              <nsb-sandbox-drawer
              .row=${selected}
              .metrics=${this.metrics[selected.name] ?? null}
              .usage=${this.usage[selected.name] ?? []}
              .capabilities=${this.capabilities}
              .now=${this.now}
              .inflight=${this.inflight[selected.name]?.action ?? null}
              @nsb-action=${(e: CustomEvent<SandboxActionDetail>) => this.requestAction(e.detail.name, e.detail.action, true)}
              @nsb-close=${() => void this.closeDrawer()}
              @nsb-confirm=${(e: CustomEvent<Confirm>) => (this.confirm = e.detail)}
            ></nsb-sandbox-drawer>
            </div>`
        : nothing}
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
