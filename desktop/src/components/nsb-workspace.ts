import { LitElement, html, nothing } from "lit";
import { ProjectNames, projectName, projectOf, projectOfPlaceRow } from "../projects";
import { notify, notifyText, type NotifyOptions } from "../notices";
import { notifyError } from "../errors";
import { REMOVING_EVENT, type RemovingDetail } from "../quit-guard";
import { workspaceStyles } from "./nsb-workspace.styles";
import { repeat } from "lit/directives/repeat.js";
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { CommandOutcome } from "../ipc/bindings/CommandOutcome";
import type { Pane } from "../ipc/bindings/Pane";
import type { PaneKilled } from "../ipc/bindings/PaneKilled";
import type { Layout } from "../ipc/bindings/Layout";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { ProjectPill } from "../ipc/bindings/ProjectPill";
import type { RecentProject as RecentProjectEntry } from "../ipc/bindings/RecentProject";
import type { RuntimeStatus } from "../ipc/bindings/RuntimeStatus";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { WorkspaceSnapshot } from "../ipc/bindings/WorkspaceSnapshot";
import {
  addonAct,
  commandConfirm,
  commandRun,
  drawerWidthGet,
  drawerWidthSet,
  layoutSet,
  onWorkspace,
  paneFocus,
  paneHide,
  paneKill,
  paneZoom,
  toApiError,
  workspaceSnapshot,
  sandboxAction
} from "../ipc/client";
import { gridLayout } from "../grid";
import { isMac } from "../keymap";
import { endsWith, restartConfirm, snapshotLost } from "../sandboxes";
import { settings } from "../settings";
import type { AppAction } from "../palette";
import {
  DRAWER_WIDTH,
  EMPTY_SNAPSHOT,
  activeTab,
  adjacentTab,
  clampDrawer,
  currentPane,
  drawerBounds,
  gridDims,
  projectView,
  shownPanes,
  visiblePanes,
  workspaceKey
} from "../workspace";
import { isTheme, themeSet } from "../theme";
import type { NsbPane, PaneActionDetail } from "./nsb-pane";
import type { RecentProject } from "./nsb-first-run";
import type { ViewKey } from "./nsb-rail";
import type { PanelActionDetail, ShowDetail } from "./nsb-ws-drawer";
import type { PanelConversationDetail } from "./nsb-sandbox-sessions";
import type { RecreatedDetail } from "./nsb-panel-env";
import type { BarAction } from "./nsb-ws-bar";
import type { TabAction, TabItem } from "./nsb-ws-tabs";
import type { AddOnAct } from "../ipc/bindings/AddOnAct";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import { conversationQuestion, placeRows, removeQuestion, restartQuestion, stopQuestion, type PlaceActDetail, type PlaceChange, type PlaceConversationDetail, type PlaceDiffDetail, type PlaceOpenDetail, type PlaceRow, type PlaceView } from "../places";
import type { NsbPlacePane, PlacePaneAction } from "./nsb-place-pane";
import "./nsb-place-pane";
import "./nsb-place-panel";
import { asksHome, createFailed, failureCause, newCreateFailures, showsPaused, stateHeadline } from "../panes";
import "./nsb-pane";
import "./nsb-ws-tabs";
import "./nsb-first-run";
import "./nsb-ws-bar";
import type { TypePathsDetail } from "./nsb-sandbox-artifacts";
import "./nsb-ws-drawer";
import "./nsb-editor-view";
import { FILE_VIEW_MIN, fileName, savedWidth, type FileTarget } from "./nsb-editor-view";
import type { OpenFileDetail } from "./nsb-ws-drawer";
import type { ShareDetail } from "./nsb-commit-bar";
import "./nsb-cmd-output";
import "@nanosandbox/ui/splitter";
import type { NumberDetail } from "@nanosandbox/ui/slider";
import type { CmdConfirm, CmdResult } from "./nsb-cmd-output";
import { renderConfirmDialog, type Confirm } from "./confirm-dialog";

/** How long the panes wait for the saved panel width before laying out at the default (ms). */
export const DRAWER_WAIT_MS = 300;

export { EMPTY_SNAPSHOT, projectView, shownPanes, workspaceKey, type WorkspaceKey } from "../workspace";

/** Detail of `nsb-open-logs`: show `sandbox`'s Logs tab, starting with its last `tail` lines. */
export interface OpenLogsDetail {
  sandbox: string;
  tail: number;
}

/** Before the runtime answered (one array, so nothing draws again for it). */
const NO_CAPABILITIES: string[] = [];

/**
 * The bell card for a kill: "Killed" with the sandbox as its chip and what
 * happened to the project clone, in the app's words (the core's sentence
 * repeated the name and the hint on every kill).
 */
export function killedNotice(sandbox: string, res: PaneKilled): NotifyOptions {
  const t = res.teardown;
  switch (t.kind) {
    case "Done":
      return {
        tone: "success",
        title: "Killed",
        subject: sandbox,
        // Many refs: the first few, and all of them under Show details.
        detail: ["Work committed and fetched back to the project; clone removed.", ...t.notes.slice(0, 3).map((n) => `${n}.`), ...(t.notes.length > 3 ? [`And ${t.notes.length - 3} more (\`git for-each-ref refs/nanosb\` lists them).`] : [])].join(" "),
        raw: t.notes.length > 3 ? t.notes.join("\n") : undefined,
        source: "workspace"
      };
    case "Kept":
      return {
        tone: "success",
        title: "Killed",
        subject: sandbox,
        detail: `The project is not a git repository, so the copy the sandbox worked on was kept at ${t.clone}.`,
        source: "workspace"
      };
    case "Left":
      return {
        tone: "warning",
        title: "Killed, its work is only in the clone",
        subject: sandbox,
        detail: `The clone is at ${t.clone}. In the project folder, \`${t.cleanup}\` saves its work and removes it; nothing else does.`,
        source: "workspace"
      };
    case "Shared":
      return {
        tone: "success",
        title: "Killed, its clone stays",
        subject: sandbox,
        detail: t.why,
        source: "workspace"
      };
    case "NoClone":
      return {
        tone: "success",
        title: "Killed",
        subject: sandbox,
        detail: "No project clone on record, so teardown was skipped. `nanosb cleanup` reclaims leftover clones.",
        source: "workspace"
      };
    case "Failed":
      return {
        tone: "error",
        title: "Killed, but the project teardown failed",
        subject: sandbox,
        detail: "The clone was left in place.",
        raw: t.error,
        source: "workspace"
      };
  }
}

/**
 * The Workspace (sketch screens 1 Tabs and 1b Grid): toolbar, the panes as tabs (the TUI's
 * view and the default: a tab strip and the active pane full size) or as
 * the auto-tiling grid, the output of the slash commands run from the
 * palette, and the right drawer (`nsb-ws-drawer`, following the active
 * tab) behind an `nsb-splitter`: drag (or ←/→, Home/End) to resize it
 * within 260–560 px and at most half the Workspace, double-click for the
 * default 340; the width is saved in workspace.json (`drawer_width`) on
 * drag end or key (the half limit only clamps what shows: reaching it keeps
 * a wider saved width), read before the panes are first laid out, and the
 * terminals refit through their own
 * ResizeObserver (debounced, so at most once per frame while dragging). With no panes it shows the empty state (sketch screen 6,
 * `nsb-first-run`). Fires `nsb-navigate` (detail: ViewKey),
 * `nsb-focus-project` (detail: the focused pane's project path or null),
 * `nsb-open-logs` (`/logs`, detail: OpenLogsDetail) and
 * `nsb-projects-changed` (`/projects forget`, `/project <n|path>`); the
 * empty state's `nsb-new-agent` bubbles through.
 *
 * With a project selected in the title line (`project`), the grid, toolbar,
 * drawer and shortcuts show only that project's panes; the others stay
 * mounted (and running), just not placed.
 *
 * Panes are never re-parented and stay mounted while hidden, zoomed out, in
 * a tab that is not active, or while another view shows (the shell hides
 * this element with CSS), so their terminals keep running and switching
 * tabs never closes or reopens a session. Only a kill removes one.
 */
export class NsbWorkspace extends LitElement {
  /** Draws again when a project is renamed. */
  protected readonly names = new ProjectNames(this);

  static properties = {
    snapshot: { attribute: false },
    active: { type: Boolean },
    runtime: { attribute: false },
    recentProjects: { attribute: false },
    sandboxes: { attribute: false },
    places: { attribute: false },
    openPlaces: { state: true },
    placeOn: { state: true },
    placeZoom: { state: true },
    placeBusy: { state: true },
    placeDiff: { state: true },
    metrics: { attribute: false },
    project: { attribute: false },
    pill: { attribute: false },
    recentEntries: { attribute: false },
    drawer: { state: true },
    drawerWidth: { state: true },
    dragWidth: { state: true },
    drawerReady: { state: true },
    wsWidth: { state: true },
    file: { state: true },
    fileWidth: { state: true },
    fileAsking: { state: true },
    output: { state: true },
    confirmKill: { state: true },
    confirmEnd: { state: true },
    confirmCmd: { state: true },
    removingNow: { state: true }
  };

  snapshot: WorkspaceSnapshot = EMPTY_SNAPSHOT;
  /** Whether the Workspace view is the one showing (keyboard shortcuts). */
  active = true;
  drawer = true;
  /** The panel width the user chose (px, saved); shown clamped to the Workspace's current width. */
  drawerWidth: number = DRAWER_WIDTH.default;
  /** The width under a drag in progress (px), before it is saved; null when not dragging. */
  dragWidth: number | null = null;
  /**
   * Whether the saved width has been read (or failed to be): the panes are
   * laid out only then, so the first paint already has the saved width
   * instead of jumping from the default.
   */
  drawerReady = false;
  /** The splitter was moved: a late saved width no longer applies. */
  private drawerMoved = false;
  /** This element's width (px), for the half-the-Workspace limit; 0 until measured. */
  wsWidth = 0;
  /** The file the editor drawer shows beside the panel (sketch 3s / 3t), if any. */
  file: FileTarget | null = null;
  fileWidth = savedWidth();
  /** The editor drawer asks about its unsaved edits: shown also while another pane is focused. */
  fileAsking = false;
  output: CmdResult | null = null;
  /** `unsaved`: its work is not saved, and it asks whether to close the pane and keep the clone. */
  confirmKill: { id: number; label: string; unsaved?: string } | null = null;
  /** `/stop` or `/restart` of a sandbox whose files hang on its run. */
  confirmEnd: Confirm | null = null;
  /** A destructive command (`/discard`, `/apply --force`, `/destroy`, `/gc`) awaiting its confirm. */
  confirmCmd: CmdConfirm | null = null;
  /** The connected runtime, for the empty state's capability check. */
  runtime: RuntimeStatus | null = null;
  recentProjects: RecentProject[] = [];
  /** Every sandbox (from the shell), for the drawer's uptime. */
  sandboxes: SandboxRow[] = [];
  /** The add-on's places (from the shell). */
  places: AddOnPlace[] = [];
  /** Their sandboxes that have a pane, by row key, in the order they were opened. */
  openPlaces: string[] = [];
  /** The one the keyboard and the panel act on; null: a pane of this computer. */
  placeOn: string | null = null;
  placeZoom = false;
  /** What was asked of a place's sandbox, by row key, until its answer. */
  placeBusy: Record<string, AddOnAct> = {};
  /** The changed file of a place's sandbox (its row key) whose diff its pane shows. */
  placeDiff: { key: string; change: PlaceChange } | null = null;
  /** Latest live metrics by sandbox name (from the shell), for the panel's meters. */
  metrics: Record<string, MetricsEvent> = {};
  /** The title line's selected project path; null = all projects. */
  project: string | null = null;
  /** The selected project as the title line shows it, and `recent.json` for its menu. */
  pill: ProjectPill | null = null;
  recentEntries: RecentProjectEntry[] = [];

  /** Sandboxes the app is removing now (`quit-guard.ts` `whileRemoving`), before their rows say so. */
  removingNow: ReadonlySet<string> = new Set();
  private readonly onRemoving = (e: Event) => {
    const { name, removing } = (e as CustomEvent<RemovingDetail>).detail;
    const next = new Set(this.removingNow);
    if (removing) next.add(name);
    else next.delete(name);
    this.removingNow = next;
  };
  private unlisten: UnlistenFn | null = null;
  private reportedProject: string | null | undefined = undefined;
  private reportedPanel: string | null | undefined = undefined;
  /** A pane whose terminal should get keyboard focus as soon as it shows (tab switch, ⌘1–9). */
  private pendingFocus: number | null = null;
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);
  private sizeObserver: ResizeObserver | null = null;

  static styles = workspaceStyles;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey, true);
    window.addEventListener(REMOVING_EVENT, this.onRemoving);
    this.sizeObserver = new ResizeObserver(() => (this.wsWidth = this.getBoundingClientRect().width));
    this.sizeObserver.observe(this);
    void this.subscribe();
    void this.loadDrawerWidth();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey, true);
    window.removeEventListener(REMOVING_EVENT, this.onRemoving);
    this.sizeObserver?.disconnect();
    this.sizeObserver = null;
    this.unlisten?.();
    this.unlisten = null;
  }

  private async subscribe(): Promise<void> {
    const unlisten = await onWorkspace((snap) => this.applySnapshot(snap));
    if (!this.isConnected) {
      unlisten();
      return;
    }
    this.unlisten = unlisten;
    try {
      this.snapshot = await workspaceSnapshot();
    } catch (err) {
      notifyError("Could not load the workspace", err, { source: "workspace" });
    }
  }

  /**
   * A pushed snapshot. A create that failed since the last one is
   * notified once, in plain words with its fix ("Could not start
   * claude-4ed436ca"); the pane keeps the failed step and the cause. One
   * that met a home in use is a question, not a failure.
   */
  applySnapshot(snap: WorkspaceSnapshot): void {
    for (const pane of newCreateFailures(this.snapshot.panes, snap.panes)) {
      if (asksHome(pane)) {
        notify({ tone: "warning", title: `${pane.sandbox} is waiting for your choice`, detail: `${stateHeadline(pane)}. Its pane asks how to go on.`, source: "workspace" });
        continue;
      }
      notifyError(`Could not start ${pane.sandbox}`, { code: "Internal", message: failureCause(pane) }, { source: "workspace" });
    }
    const { focused, panes } = this.snapshot;
    const had = (id: number | null) => panes.some((p) => p.id === id);
    // Another pane was opened or chosen, such as from the Sandboxes list. (Not
    // when the last one went, and the focus fell to the next.)
    if (snap.focused !== focused && snap.focused !== null && (!had(snap.focused) || snap.panes.some((p) => p.id === focused))) this.leavePlace();
    this.snapshot = snap;
    this.dropGoneFile();
  }

  /**
   * The editor drawer's pane is gone (killed or removed elsewhere): it
   * closes, and unsaved edits in it are said to be lost (the app's own kill
   * and remove ask first, {@link askKill}, {@link askUnsaved}: their edits
   * are saved or discarded by then).
   */
  private dropGoneFile(): void {
    const f = this.file;
    if (!f || this.snapshot.panes.some((p) => p.id === f.paneId)) return;
    const editor = this.renderRoot.querySelector("nsb-editor-view");
    if (editor?.dirty) notify({ tone: "warning", title: `Unsaved changes to ${fileName(f.path)} were discarded`, detail: "Its sandbox's pane was closed.", source: "workspace" });
    this.file = null;
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    this.flushFocus();
    if (!["snapshot", "project", "drawer", "places", "openPlaces", "placeOn"].some((p) => changed.has(p))) return;
    const pane = this.focusedPane();
    const away = this.currentPlace();
    const project = away ? (projectOfPlaceRow(away)?.id ?? null) : pane ? projectOf({ ...pane, name: pane.sandbox }) : null;
    if (project !== this.reportedProject) {
      this.reportedProject = project;
      this.dispatchEvent(new CustomEvent<string | null>("nsb-focus-project", { detail: project, bubbles: true, composed: true }));
    }
    // The sandbox whose live metrics the panel's meters want (none while it is closed).
    // A failed create has no sandbox to measure.
    const focused = this.focusedPane();
    const panel = this.drawer && focused && !createFailed(focused) ? focused.sandbox : null;
    if (panel !== this.reportedPanel) {
      this.reportedPanel = panel;
      this.dispatchEvent(new CustomEvent<string | null>("nsb-panel-sandbox", { detail: panel, bubbles: true, composed: true }));
    }
  }

  private pane(id: number): NsbPane | null {
    return this.renderRoot.querySelector<NsbPane>(`nsb-pane[data-id="${id}"]`);
  }

  /** The snapshot as the selected project shows it. */
  private view(): WorkspaceSnapshot {
    return projectView(this.snapshot, this.project);
  }

  /** The pane the keyboard and drawer act on: the active tab, or the grid's focused pane. */
  private focusedPane(): Pane | null {
    return this.currentPlace() ? null : this.localPane();
  }

  /** The same among this computer's panes, also while a place's is focused. */
  private localPane(): Pane | null {
    const view = this.view();
    const id = currentPane(view);
    return id === null ? null : (view.panes.find((p) => p.id === id) ?? null);
  }

  // ── the add-on's places ─────────────────────────────────────────────────

  /** Those of them that the selected project shows. */
  private placePanes(): PlaceRow[] {
    const open = this.allPlacePanes();
    return this.project === null ? open : open.filter((r) => projectOfPlaceRow(r)?.id === this.project);
  }

  /** The open sandboxes that their place still lists. */
  private allPlacePanes(): PlaceRow[] {
    if (this.openPlaces.length === 0) return [];
    const rows = new Map(placeRows(this.places).map((r) => [r.key, r]));
    return this.openPlaces.flatMap((key) => rows.get(key) ?? []);
  }

  /** The one the keyboard acts on, if it is a place's and not this computer's. */
  private currentPlace(): PlaceRow | null {
    const rows = this.placePanes();
    const on = rows.find((r) => r.key === this.placeOn);
    return on ?? (visiblePanes(this.view()).length === 0 ? (rows[0] ?? null) : null);
  }

  private placePane(key: string): NsbPlacePane | null {
    return [...this.renderRoot.querySelectorAll("nsb-place-pane")].find((p) => p.row?.key === key) ?? null;
  }

  /** The file of a place's sandbox whose diff shows, while the place offers it. */
  private changeOf({ key, box }: PlaceRow): PlaceChange | null {
    return this.placeDiff?.key === key && box.can.includes("changes") ? this.placeDiff.change : null;
  }

  private showPlaceDiff({ row, change, refocus }: PlaceDiffDetail): void {
    const was = this.placeDiff?.key === row.key ? this.placeDiff.change : null;
    this.placeDiff = change && { key: row.key, change };
    if (refocus && was) void this.updateComplete.then(() => this.renderRoot.querySelector("nsb-place-panel")?.focusFile(was));
  }

  /** Show a sandbox of a place, with the keyboard in its terminal. */
  async openPlace(key: string, view: PlaceView | null = null): Promise<void> {
    if (!this.openPlaces.includes(key)) this.openPlaces = [...this.openPlaces, key];
    this.placeOn = key;
    await this.updateComplete;
    const pane = this.placePane(key);
    if (view) pane?.show(view);
    pane?.focusTerminal();
  }

  /** This computer's pane is the one to act on again. */
  leavePlace(): void {
    this.placeOn = null;
    this.placeZoom = false;
  }

  private closePlace(key: string): void {
    const at = this.openPlaces.indexOf(key);
    const current = this.currentPlace()?.key === key;
    this.openPlaces = this.openPlaces.filter((k) => k !== key);
    if (this.placeDiff?.key === key) this.placeDiff = null;
    if (!current) return;
    this.leavePlace();
    this.placeOn = this.openPlaces[at] ?? this.openPlaces[at - 1] ?? null;
  }

  private zoomPlace(): void {
    const zoomed = this.view().zoomed;
    if (zoomed !== null) paneZoom(zoomed).catch((err: unknown) => this.report("Could not end the zoom", err));
    this.placeZoom = zoomed === null && !this.placeZoom;
  }

  private onPlacePane({ key, action }: PlacePaneAction): void {
    if (action === "close") this.closePlace(key);
    else {
      this.placeOn = key;
      if (action === "zoom") this.zoomPlace();
    }
  }

  /** Asks the add-on; what ends something only after the app's own confirm. */
  private actPlace(asked: PlaceActDetail): void {
    if (this.placeBusy[asked.row.key]) return;
    const run = (): Promise<void> => this.runPlace(asked);
    const question = { stop: stopQuestion, restart: restartQuestion, remove: removeQuestion }[asked.act as string];
    if (question) this.confirmEnd = { ...question(asked.row), run };
    else void run();
  }

  /** The panel shows something in the pane. */
  private async lookPlace({ row, view, file }: PlaceOpenDetail): Promise<void> {
    await this.openPlace(row.key, view);
    await this.placePane(row.key)?.look(view, file);
  }

  /** Another conversation: the agent that runs is ended, so it is asked first. */
  private conversePlace({ row, session }: PlaceConversationDetail): void {
    this.confirmEnd = {
      ...conversationQuestion(row, session),
      run: async () => {
        await this.openPlace(row.key);
        await this.placePane(row.key)?.converse(session?.id ?? null);
      }
    };
  }

  private async runPlace({ row, act }: PlaceActDetail): Promise<void> {
    const { key, place, box } = row;
    if (this.placeBusy[key]) return;
    this.placeBusy = { ...this.placeBusy, [key]: act };
    try {
      await addonAct(place.id, box.id, act);
    } catch (err) {
      this.report(act === "extend" ? `Could not add time to ${box.name}` : act === "page" ? `Could not open the page of ${box.name}` : `Could not ${act} ${box.name}`, err);
    } finally {
      const { [key]: _done, ...rest } = this.placeBusy;
      this.placeBusy = rest;
    }
  }

  private show(text: string, error = false): void {
    this.output = { kind: "text", text, error };
  }

  /** A failed action: a notification titled `doing` ("Could not hide the pane"). */
  private report(doing: string, err: unknown): void {
    notifyError(doing, err, { source: "workspace" });
  }

  // ── keyboard ────────────────────────────────────────────────────────────

  private handleKey(e: KeyboardEvent): void {
    if (!this.active) return;
    const key = workspaceKey(e, isMac(), settings().shortcuts);
    // ⌘K opens the palette: the shell handles it in every view.
    if (!key || key.kind === "palette") return;
    e.preventDefault();
    e.stopPropagation();
    const view = this.view();
    const away = this.currentPlace();
    // (Never this computer's pane behind it.)
    const focused = away ? null : currentPane(view);
    switch (key.kind) {
      case "focus": {
        // The empty state's "Browse sandboxes ⌘2".
        if (view.panes.length === 0 && !away && key.index === 1) {
          this.navigate("sandboxes");
          return;
        }
        const panes = visiblePanes(view);
        const pane = panes[key.index];
        const row = this.placePanes()[key.index - panes.length];
        if (pane) void this.focusPane(pane.id, true);
        else if (row) void this.openPlace(row.key);
        return;
      }
      case "tab":
        this.cycleTab(key.step);
        return;
      case "zoom":
        if (away) this.zoomPlace();
        if (focused !== null) paneZoom(focused).catch((err: unknown) => this.report("Could not zoom the pane", err));
        return;
      case "hide":
        if (away) this.closePlace(away.key);
        if (focused !== null) paneHide(focused).catch((err: unknown) => this.report("Could not hide the pane", err));
        return;
      case "kill":
        if (focused !== null) void this.askKill(focused);
        return;
    }
  }

  private navigate(view: ViewKey): void {
    this.dispatchEvent(new CustomEvent<ViewKey>("nsb-navigate", { detail: view, bubbles: true, composed: true }));
  }

  /** Activate the next (1) or previous (-1) tab, wrapping (Ctrl+Tab, the TUI's Tab). */
  cycleTab(step: 1 | -1): void {
    const rows = this.placePanes();
    if (rows.length > 0) {
      const view = this.view();
      const all: (number | string)[] = [...visiblePanes(view).map((p) => p.id), ...rows.map((r) => r.key)];
      const at = all.indexOf(this.currentPlace()?.key ?? currentPane(view) ?? "");
      const next = all[at < 0 ? (step === 1 ? 0 : all.length - 1) : (at + step + all.length) % all.length];
      if (typeof next === "string") void this.openPlace(next);
      else void this.focusPane(next, true);
      return;
    }
    const id = adjacentTab(this.view(), step);
    if (id !== null) void this.focusPane(id, true);
  }

  /** A palette app action on the Workspace (Next tab, Layout: Grid, …). */
  runAction(action: Exclude<AppAction, "newSandbox" | "importSandbox">): void {
    if (action === "nextTab" || action === "prevTab") this.cycleTab(action === "nextTab" ? 1 : -1);
    else void this.setLayout(action === "layoutTabs" ? "tabs" : "grid");
  }

  /** Show tabs or the grid; picking a layout also ends a zoom (the toolbar's Tabs | Grid). */
  async setLayout(layout: Layout): Promise<void> {
    const zoomed = this.view().zoomed;
    this.placeZoom = false;
    try {
      if (zoomed !== null) await paneZoom(zoomed);
      if (this.snapshot.layout !== layout) await layoutSet(layout);
    } catch (err) {
      this.report("Could not change the layout", err);
    }
  }

  private async focusPane(id: number, terminal: boolean): Promise<void> {
    this.leavePlace();
    if (terminal) this.pendingFocus = id;
    try {
      await paneFocus(id);
    } catch (err) {
      if (this.pendingFocus === id) this.pendingFocus = null;
      this.report("Could not focus the pane", err);
      return;
    }
    this.flushFocus();
  }

  /**
   * Give the pending pane's terminal keyboard focus once it shows. In Tabs
   * the pane stays `hidden` (display: none, where focus is a no-op) until
   * the snapshot making it active arrives, which may be before or after
   * `pane_focus` returns: whichever comes last focuses it. A pane that is
   * gone drops the request.
   */
  private flushFocus(): void {
    const id = this.pendingFocus;
    if (id === null) return;
    if (!this.snapshot.panes.some((p) => p.id === id)) {
      this.pendingFocus = null;
      return;
    }
    const pane = this.pane(id);
    if (!pane || pane.hasAttribute("hidden")) return;
    this.pendingFocus = null;
    pane.focusTerminal();
  }

  // ── pane actions ────────────────────────────────────────────────────────

  private onPaneAction(d: PaneActionDetail): void {
    switch (d.action) {
      case "focus":
        void this.focusPane(d.id, false);
        return;
      case "zoom":
        paneZoom(d.id).catch((err: unknown) => this.report("Could not zoom the pane", err));
        return;
      case "hide":
        paneHide(d.id).catch((err: unknown) => this.report("Could not hide the pane", err));
        return;
      case "kill":
        void this.askKill(d.id);
        return;
    }
  }

  private onBar(a: BarAction): void {
    switch (a.kind) {
      case "layout":
        void this.setLayout(a.layout);
        return;
      case "drawer":
        this.drawer = !this.drawer;
        return;
      case "show":
        void this.focusPane(a.id, true);
        return;
    }
  }

  /**
   * Ask before killing a pane. Unsaved edits in the editor drawer for that
   * pane are asked about first (Save / Discard / Cancel); Cancel keeps the
   * pane.
   */
  private async askKill(id: number, label?: string): Promise<boolean> {
    const editor = this.file?.paneId === id ? this.renderRoot.querySelector("nsb-editor-view") : null;
    if (editor?.dirty) {
      this.fileAsking = true;
      await this.updateComplete;
      const ok = await editor.requestClose();
      this.fileAsking = false;
      if (!ok) return false;
    }
    const pane = this.snapshot.panes.find((p) => p.id === id);
    this.confirmKill = { id, label: label ?? pane?.display_name ?? pane?.agent ?? pane?.sandbox ?? String(id) };
    return true;
  }

  /**
   * Unsaved edits in the editor drawer, when its file is of one of
   * `sandboxes` (`null`: of any), asked about first (Save / Discard /
   * Cancel; the drawer is shown while it asks); whether to go on. Asked by
   * the app's own remove and by closing or quitting the app
   * (`quit-guard.ts`).
   */
  async askUnsaved(sandboxes: readonly string[] | null): Promise<boolean> {
    if (!this.hasUnsaved(sandboxes)) return true;
    const editor = this.renderRoot.querySelector("nsb-editor-view");
    if (!editor) return true;
    this.fileAsking = true;
    await this.updateComplete;
    try {
      return await editor.requestClose();
    } finally {
      this.fileAsking = false;
    }
  }

  /** The name of the editor drawer's file, when it has unsaved edits. */
  unsavedName(): string | null {
    return this.file && this.renderRoot.querySelector("nsb-editor-view")?.dirty ? fileName(this.file.path) : null;
  }

  /**
   * Save or discard the editor drawer's unsaved edits (asked from another
   * view); whether that went. A save that did not go (the file changed
   * since it opened: the drawer's Reload / Overwrite; or an error, already
   * said) leaves the drawer shown with its file's pane focused, so the
   * shell can show the Workspace and what stopped it is in view.
   */
  async settleUnsaved(answer: "save" | "discard"): Promise<boolean> {
    const editor = this.renderRoot.querySelector("nsb-editor-view");
    if (!editor?.dirty) return true;
    if (answer === "discard") {
      editor.discard();
      return true;
    }
    if (await editor.save()) return true;
    const id = this.file?.paneId;
    this.drawer = true;
    if (id !== undefined && this.focusedPane()?.id !== id) await this.focusPane(id, false);
    return false;
  }

  /** The editor drawer has unsaved edits to a file of one of `sandboxes` (`null`: of any). */
  hasUnsaved(sandboxes: readonly string[] | null): boolean {
    const f = this.file;
    if (!f || !this.renderRoot.querySelector("nsb-editor-view")?.dirty) return false;
    const sandbox = this.snapshot.panes.find((p) => p.id === f.paneId)?.sandbox;
    return sandboxes === null || (sandbox !== undefined && sandboxes.includes(sandbox));
  }

  private async kill(id: number, label: string, keepClone = false): Promise<void> {
    this.confirmKill = null;
    // Its edits were saved or discarded when the kill was asked for.
    if (this.file?.paneId === id) this.file = null;
    try {
      const sandbox = this.snapshot.panes.find((p) => p.id === id)?.sandbox;
      const res = await paneKill(id, keepClone);
      if (sandbox) notify(killedNotice(sandbox, res));
      else notifyText(res.message, res.teardown.kind === "Failed" ? "error" : "success");
    } catch (err) {
      const e = toApiError(err);
      // (Gone meanwhile: the user kept its clone while it was saved.)
      const there = this.snapshot.panes.some((p) => p.id === id);
      if (e.code === "SaveFailed" && there) this.confirmKill = { id, label, unsaved: e.message };
      else if (e.code === "SaveFailed") return;
      else this.report("Could not kill the pane", err);
    }
  }

  /** `/stop` or `/restart` of `sandbox`, whose files (`ends`) hang on its run: asked first. */
  private askEnd(sandbox: string, action: SandboxAction, ends: string): void {
    const run = async (): Promise<void> => {
      try {
        await sandboxAction(sandbox, action);
        notify({ tone: "info", title: `${action === "restart" ? "Restarting" : "Stopping"} ${sandbox}`, source: "workspace" });
      } catch (err) {
        this.report(`Could not ${action} ${sandbox}`, err);
      }
    };
    const row = { state: this.sandboxes.find((r) => r.name === sandbox)?.state ?? "running", ends_with_run: ends };
    const restart = restartConfirm(sandbox, row, run);
    this.confirmEnd = action === "restart" ? restart : { title: `Stop ${sandbox}?`, body: `The sandbox shuts down.${snapshotLost(row)}`, label: "Stop", ends: [ends], run };
  }

  // ── commands ────────────────────────────────────────────────────────────

  /** Run a palette line (a slash command) through `command_run` and act on the outcome. */
  async run(line: string): Promise<void> {
    // Commands act on this computer's panes: the one they mean is shown.
    this.leavePlace();
    let outcome: CommandOutcome;
    try {
      outcome = await commandRun(line);
    } catch (err) {
      this.report(`Could not run ${line.split(/\s/)[0] ?? line}`, err);
      return;
    }
    await this.apply(outcome);
  }

  private async apply(o: CommandOutcome): Promise<void> {
    switch (o.kind) {
      case "Message":
        this.show(o.text);
        return;
      case "Workspace":
        this.output = null;
        return;
      case "ConfirmKill":
        if ((await this.askKill(o.pane_id, o.label)) && o.keep_clone && this.confirmKill) {
          this.confirmKill = { ...this.confirmKill, unsaved: "The sandbox is stopped and its pane removed. Its work is not saved to the project: it stays in its clone only." };
        }
        return;
      case "EndsWithRun":
        this.askEnd(o.sandbox, o.action, o.ends);
        return;
      case "Copy":
        try {
          await this.pane(o.pane_id)?.copy();
          notify({ tone: "success", title: "Copied the pane's output to the clipboard", source: "workspace" });
        } catch (err) {
          this.report("Could not copy the pane's output", err);
        }
        return;
      case "Reconnect":
        await this.pane(o.pane_id)?.reconnect();
        return;
      case "Theme":
        if (isTheme(o.theme)) {
          themeSet(o.theme);
          notify({ tone: "success", title: `Theme: ${o.theme}`, source: "workspace" });
        }
        return;
      case "ToggleDrawer":
        this.drawer = !this.drawer;
        return;
      case "ClearHistory":
        // The Workspace has no command line, so there is no history to forget.
        notify({ tone: "info", title: "No command history to clear", detail: "Commands run from the palette are not kept.", source: "workspace" });
        return;
      case "Input":
        this.pane(o.pane_id)?.sendText(o.text);
        return;
      case "Invalid":
        notifyText(o.message, "error");
        return;
      case "Unsupported":
        notify({ tone: "warning", title: "Not available in the desktop app", detail: o.reason, source: "workspace" });
        return;
      case "Table":
        this.output = { kind: "table", title: o.title, columns: o.columns, rows: o.rows, note: o.note };
        return;
      case "Details":
        this.output = { kind: "details", title: o.title, fields: o.fields, body: o.body };
        return;
      case "Confirm":
        this.confirmCmd = { action: o.action, title: o.title, body: o.body, items: o.items, confirm: o.confirm };
        return;
      case "OpenLogs":
        this.output = null;
        this.dispatchEvent(
          new CustomEvent<OpenLogsDetail>("nsb-open-logs", { detail: { sandbox: o.sandbox, tail: o.tail }, bubbles: true, composed: true })
        );
        return;
      case "ProjectsChanged":
        this.show(o.text);
        this.dispatchEvent(new CustomEvent("nsb-projects-changed", { bubbles: true, composed: true }));
        return;
    }
  }

  /** The user agreed to a destructive command: run it and show what happened. */
  private async confirmed(c: CmdConfirm): Promise<void> {
    this.confirmCmd = null;
    try {
      await this.apply(await commandConfirm(c.action));
    } catch (err) {
      this.report(`Could not ${c.confirm.charAt(0).toLowerCase()}${c.confirm.slice(1)}`, err);
    }
  }

  // ── drawer ──────────────────────────────────────────────────────────────

  /**
   * The saved panel width (workspace.json); the default stays if it cannot
   * be read. A read slower than {@link DRAWER_WAIT_MS} lays the panes out at
   * the default first and applies the saved width when it arrives (unless
   * the splitter was moved meanwhile).
   */
  private async loadDrawerWidth(): Promise<void> {
    const timer = setTimeout(() => (this.drawerReady = true), DRAWER_WAIT_MS);
    try {
      const width = await drawerWidthGet();
      if (!this.drawerMoved) this.drawerWidth = width;
    } catch (err) {
      console.warn(`nanosb: could not read the panel width: ${toApiError(err).message}`);
    } finally {
      clearTimeout(timer);
      this.drawerReady = true;
    }
  }

  /** Keep the panel at `width` and save it (the core clamps and writes workspace.json debounced). */
  private saveDrawerWidth(width: number): void {
    this.drawerMoved = true;
    this.dragWidth = null;
    this.drawerWidth = width;
    drawerWidthSet(width).catch((err: unknown) => this.report("Could not save the panel width", err));
  }

  /**
   * A drag or key moved the splitter to `value`. At the half-the-Workspace
   * limit of a narrow window (End, or a drag to the end) the user asked for
   * the widest panel, so a wider saved width is kept: the limit is a display
   * clamp, never the preference.
   */
  private onSplitterChange(value: number): void {
    const { max } = drawerBounds(this.wsWidth);
    const atHalfLimit = max < DRAWER_WIDTH.max && value >= max;
    this.saveDrawerWidth(atHalfLimit ? Math.max(this.drawerWidth, value) : value);
  }

  /** The splitter between the panes and the panel; moving it left widens the panel. */
  private renderSplitter(width: number) {
    const { min, max } = drawerBounds(this.wsWidth);
    return html`<nsb-splitter
      reverse
      label="Resize the sandbox panel"
      title="Drag to resize · double-click to reset"
      .value=${width}
      .min=${min}
      .max=${max}
      @input=${(e: CustomEvent<NumberDetail>) => (this.dragWidth = e.detail.value)}
      @change=${(e: CustomEvent<NumberDetail>) => this.onSplitterChange(e.detail.value)}
      @reset=${() => this.saveDrawerWidth(DRAWER_WIDTH.default)}
    ></nsb-splitter>`;
  }

  private onPanelAction(d: PanelActionDetail): void {
    if (d.action === "kill") void this.askKill(d.id);
    else void this.pane(d.id)?.start();
  }

  private renderDrawer(width: number) {
    if (!this.drawer) return nothing;
    const away = this.currentPlace();
    // Under a place's panel it stays, hidden, with what was staged in it.
    const pane = this.localPane();
    return html`${away ? html`<nsb-place-panel
          .row=${away}
          .busy=${this.placeBusy[away.key] ?? null}
          .width=${width}
          .active=${this.active}
          .change=${this.changeOf(away)}
          @nsb-place-open=${(e: CustomEvent<PlaceOpenDetail>) => void this.lookPlace(e.detail)}
          @nsb-place-conversation=${(e: CustomEvent<PlaceConversationDetail>) => this.conversePlace(e.detail)}
        ></nsb-place-panel>` : nothing}
    <nsb-ws-drawer
      ?hidden=${away !== null}
      .pane=${pane}
      .row=${pane ? (this.sandboxes.find((r) => r.name === pane.sandbox) ?? null) : null}
      .metrics=${pane ? (this.metrics[pane.sandbox] ?? null) : null}
      .capabilities=${this.runtime?.capabilities ?? []}
      .width=${width}
      .active=${this.active && !away}
      @nsb-show=${(e: CustomEvent<ShowDetail>) => this.show(e.detail.text, e.detail.error)}
      @nsb-panel-action=${(e: CustomEvent<PanelActionDetail>) => this.onPanelAction(e.detail)}
      @nsb-panel-conversation=${(e: CustomEvent<PanelConversationDetail>) => void this.panelConversation(e.detail)}
      @nsb-recreated=${(e: CustomEvent<RecreatedDetail>) => void this.focusPane(e.detail.paneId, false)}
      @nsb-open-file=${(e: CustomEvent<OpenFileDetail>) => void this.openFile(e.detail)}
      @nsb-type-paths=${(e: CustomEvent<TypePathsDetail>) => (e.detail.typed = pane !== null && (this.pane(pane.id)?.typePaths(e.detail.paths) ?? false))}
      .openFile=${this.file && this.file.paneId === pane?.id ? this.file : null}
    ></nsb-ws-drawer>`;
  }

  /**
   * A file of the panel or of the Changes screen: opened in the editor
   * drawer, or closed by a second click on it. A file with unsaved edits
   * asks first (Save / Discard / Cancel).
   */
  private async openFile(d: OpenFileDetail): Promise<void> {
    const pane = this.focusedPane();
    if (!pane) return;
    const f = this.file;
    const same = f && f.paneId === pane.id && f.repo === d.repo && f.path === d.path && f.reference === d.reference;
    const editor = this.renderRoot.querySelector("nsb-editor-view");
    if (f && editor) {
      this.fileAsking = true;
      await this.updateComplete;
      const ok = await editor.requestClose();
      this.fileAsking = false;
      if (!ok) return;
    }
    this.file = same ? null : { paneId: pane.id, ...d };
  }

  /**
   * The editor drawer lies over the panes and keeps them their size; on a
   * window too narrow for both it covers the panel. While another pane is
   * focused (or the panel is closed) it is hidden, not removed: its unsaved
   * edits stay.
   */
  private renderFile(drawerW: number) {
    const f = this.file;
    if (!f) return nothing;
    const pane = this.focusedPane();
    const shown = (this.drawer && pane?.id === f.paneId) || this.fileAsking;
    const panes = Math.max(0, this.wsWidth - drawerW - 8);
    const cover = panes < FILE_VIEW_MIN;
    const width = cover ? drawerW : Math.min(this.fileWidth, panes);
    const sandbox = this.snapshot.panes.find((p) => p.id === f.paneId)?.sandbox;
    const removing =
      sandbox !== undefined &&
      (this.removingNow.has(sandbox) || this.sandboxes.some((r) => r.name === sandbox && r.state === "removing"));
    return html`<nsb-editor-view
      class="file ${cover ? "cover" : ""}"
      style=${cover ? `right: 0; width: ${drawerW}px` : `right: ${drawerW + 8}px; width: ${width}px`}
      .target=${f}
      ?removing=${removing}
      .width=${this.fileWidth}
      .max=${panes}
      ?cover=${cover}
      ?hidden=${!shown}
      @nsb-editor-width=${(e: CustomEvent<number>) => (this.fileWidth = e.detail)}
      @nsb-editor-close=${(e: CustomEvent<{ refocus: boolean }>) => this.closeFile(e.detail.refocus)}
      @nsb-share=${(e: CustomEvent<ShareDetail>) => this.renderRoot.querySelector("nsb-ws-drawer")?.share(e.detail.repo, e.detail.value)}
    ></nsb-editor-view>`;
  }

  /** Close the editor drawer; `refocus`: the focus goes back to its row (it was in the view). */
  private closeFile(refocus: boolean): void {
    const f = this.file;
    this.file = null;
    if (!f || !refocus) return;
    void this.updateComplete.then(() => {
      const drawer = this.renderRoot.querySelector("nsb-ws-drawer");
      drawer?.focusFile(f.repo, f.path);
    });
  }

  /** The panel's Sessions Attach: the pane switches to that conversation (it must be rendered to). */
  private async panelConversation(d: PanelConversationDetail): Promise<void> {
    const pane = this.pane(d.paneId);
    if (!pane) {
      notifyError("Could not open the conversation", { code: "NotFound", message: "Its pane isn't shown in the Workspace. Show the pane and try again." }, { source: "workspace" });
      return;
    }
    await pane.switchConversation(d.sessionId);
  }

  // ── render ──────────────────────────────────────────────────────────────

  private onTab(a: TabAction): void {
    if (a.kind === "select") void this.focusPane(a.id, true);
    else if (a.kind === "place") void this.openPlace(a.key);
    else if (a.kind === "leave") this.closePlace(a.key);
    else if (a.kind === "hide") paneHide(a.id).catch((err: unknown) => this.report("Could not hide the pane", err));
  }

  /** The tab strip (Tabs layout): one tab per visible pane, numbered by its index among all panes. */
  private renderTabs() {
    const view = this.view();
    if (view.layout !== "tabs") return nothing;
    const all = this.snapshot.panes;
    const away = this.currentPlace();
    const tabs: TabItem[] = visiblePanes(view).map((pane) => ({
      pane,
      index: all.findIndex((p) => p.id === pane.id),
      paused: showsPaused(pane, this.sandboxes.find((r) => r.name === pane.sandbox) ?? null)
    }));
    return html`<nsb-ws-tabs
      .tabs=${tabs}
      .active=${away ? null : activeTab(view)}
      .places=${this.placePanes()}
      .activePlace=${away?.key ?? null}
      @nsb-tab=${(e: CustomEvent<TabAction>) => this.onTab(e.detail)}></nsb-ws-tabs>`;
  }

  private renderGrid() {
    const snap = this.snapshot;
    const view = this.view();
    const rows = this.placePanes();
    const away = this.currentPlace();
    const current = away ? null : currentPane(view);
    const tabs = view.layout === "tabs";
    const alone = away !== null && (tabs || this.placeZoom || view.zoomed !== null);
    const shown = alone ? [] : shownPanes(view);
    const shownRows = alone ? [away] : tabs || view.zoomed !== null ? [] : rows;
    const count = shown.length + shownRows.length;
    const { rows: down, cols } = shownRows.length > 0 ? gridDims(count) : view;
    const layout = gridLayout(count, down, cols);
    const place = new Map<number | string, (typeof layout.cells)[number]>([...shown.map((p) => p.id), ...shownRows.map((r) => r.key)].map((id, i) => [id, layout.cells[i]]));
    const styleOf = (id: number | string) => {
      const cell = place.get(id);
      return cell ? `grid-row: ${cell.row}; grid-column: ${cell.col} / span ${cell.span};` : "";
    };
    const gridStyle = `grid-template-columns: repeat(${layout.tracks}, minmax(0, 1fr)); grid-template-rows: repeat(${layout.rows}, minmax(0, 1fr));`;
    return html`<div class="grid" style=${gridStyle} @nsb-pane-action=${(e: CustomEvent<PaneActionDetail>) => this.onPaneAction(e.detail)}>
      ${repeat(
        snap.panes,
        (p) => p.id,
        (p) => {
          return html`<nsb-pane
            data-id=${p.id}
            .pane=${p}
            .capabilities=${this.runtime?.capabilities ?? NO_CAPABILITIES}
            .row=${this.sandboxes.find((r) => r.name === p.sandbox) ?? null}
            ?homePane=${snap.panes.some((o) => o.sandbox === asksHome(p)?.by)}
            ?focused=${p.id === current}
            ?zoomed=${p.id === view.zoomed}
            ?tabbed=${tabs}
            ?hidden=${!place.has(p.id)}
            style=${styleOf(p.id)}
          ></nsb-pane>`;
        }
      )}
      ${repeat(
        // (One of another project is only hidden: its terminal goes on.)
        this.allPlacePanes(),
        (r) => r.key,
        (r) => html`<nsb-place-pane
          .row=${r}
          .busy=${this.placeBusy[r.key] ?? null}
          .change=${this.changeOf(r)}
          ?active=${this.active}
          ?focused=${r.key === away?.key}
          ?zoomed=${alone && !tabs}
          ?tabbed=${tabs}
          ?hidden=${!place.has(r.key)}
          style=${styleOf(r.key)}
          @nsb-place-pane-action=${(e: CustomEvent<PlacePaneAction>) => this.onPlacePane(e.detail)}
        ></nsb-place-pane>`
      )}
      ${view.panes.length === 0 && rows.length === 0
        ? html`<p class="none">No panes in ${projectName(this.project ?? "")}. Choose All projects in the title line to see all ${snap.panes.length + this.allPlacePanes().length}.</p>`
        : nothing}
    </div>`;
  }

  private rowOf(id: number): SandboxRow | undefined {
    const sandbox = this.snapshot.panes.find((p) => p.id === id)?.sandbox;
    return this.sandboxes.find((r) => r.name === sandbox);
  }

  private renderConfirm() {
    const c = this.confirmKill;
    const ask: Confirm | null = this.confirmEnd ?? (c?.unsaved
      ? {
          title: `Close ${c.label} without saving its work?`,
          body: c.unsaved,
          ends: endsWith(this.rowOf(c.id)),
          label: "Close pane",
          run: () => this.kill(c.id, c.label, true)
        }
      : c
      ? {
          title: `Kill ${c.label}?`,
          body: `The sandbox is stopped and its pane removed. Work in its project clone is committed and fetched back to the project before the clone is deleted.${snapshotLost(this.rowOf(c.id))}`,
          ends: endsWith(this.rowOf(c.id)),
          label: "Kill",
          run: () => this.kill(c.id, c.label)
        }
      : null);
    return renderConfirmDialog(this, ask, (ok) => {
      const end = this.confirmEnd;
      this.confirmEnd = null;
      if (ok && ask) void ask.run();
      else if (!end) this.confirmKill = null;
    });
  }

  private renderOutput() {
    if (!this.output) return nothing;
    return html`<nsb-cmd-output class="out" .result=${this.output} @nsb-dismiss=${() => (this.output = null)}></nsb-cmd-output>`;
  }

  private renderCmdConfirm() {
    const c = this.confirmCmd;
    return html`<nsb-cmd-confirm
      .confirm=${c}
      @nsb-cancel=${() => (this.confirmCmd = null)}
      @nsb-confirm=${() => c && void this.confirmed(c)}
    ></nsb-cmd-confirm>`;
  }

  private renderBar() {
    return html`<nsb-ws-bar
      .snapshot=${this.view()}
      .drawer=${this.drawer}
      ?empty=${this.snapshot.panes.length === 0 && this.allPlacePanes().length === 0}
      .pill=${this.pill}
      .recent=${this.recentEntries}
      .sandboxes=${this.sandboxes}
      .places=${this.places}
      @nsb-bar=${(e: CustomEvent<BarAction>) => this.onBar(e.detail)}
    ></nsb-ws-bar>`;
  }

  render() {
    if (this.snapshot.panes.length === 0 && this.allPlacePanes().length === 0) {
      // The empty state fills the view under the title line (no layouts or panel).
      return html`${this.renderBar()}
        <nsb-first-run .recent=${this.recentProjects}></nsb-first-run>
        ${this.renderOutput()} ${this.renderCmdConfirm()}`;
    }
    // Until the saved width is known nothing is laid out (one IPC round trip),
    // so the panel never paints at the default and then jumps.
    if (!this.drawerReady) return nothing;
    const drawerW = clampDrawer(this.dragWidth ?? this.drawerWidth, this.wsWidth);
    return html`
      ${this.renderBar()}
      <div class="ws ${this.drawer ? "" : "nodrawer"}" @nsb-place-act=${(e: CustomEvent<PlaceActDetail>) => this.actPlace(e.detail)} @nsb-place-diff=${(e: CustomEvent<PlaceDiffDetail>) => this.showPlaceDiff(e.detail)} style=${`--drawer-w: ${drawerW}px`}>
        <div class="col ${this.view().layout === "tabs" ? "tabbed" : ""}">
          ${this.renderTabs()} ${this.renderGrid()} ${this.renderOutput()}
        </div>
        ${this.drawer ? this.renderSplitter(drawerW) : nothing} ${this.renderDrawer(drawerW)} ${this.renderFile(drawerW)}
      </div>
      ${this.renderConfirm()} ${this.renderCmdConfirm()}
    `;
  }
}

customElements.define("nsb-workspace", NsbWorkspace);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-workspace": NsbWorkspace;
  }
}
