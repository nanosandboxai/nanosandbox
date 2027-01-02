import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  appBootstrap,
  metricsSubscribe,
  onMetrics,
  onRuntime,
  onRuntimeState,
  onSandboxes,
  paneAttach,
  projectBranches,
  projectAdd,
  projectCurrent,
  placeProjectBack,
  placeProjectDelete,
  projectForget,
  projectSelect,
  projectsList,
  runtimeFiles,
  runtimeInfo,
  runtimeState,
  onStartup,
  sandboxesList,
  startupGet,
  startupRetry,
  toApiError,
  viewVisibility
} from "../ipc/client";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { RowFeed, isUp, runningCount, startingCount } from "../sandboxes";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { AppBootstrap } from "../ipc/bindings/AppBootstrap";
import type { RuntimeUpdate } from "../ipc/bindings/RuntimeUpdate";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import type { RuntimeInfo } from "../ipc/bindings/RuntimeInfo";
import type { RuntimeFiles } from "../ipc/bindings/RuntimeFiles";
import type { LaunchChecks } from "../ipc/bindings/LaunchChecks";
import { READY_HOLD_MS, SHOW_AFTER_MS, shouldShow } from "../startup-screen";
import "./nsb-startup";
import "./nsb-project-dialog";
import "./nsb-project-move";
import "./nsb-title-tooltips";
import {
  RUNTIME_ACTION_EVENT,
  RUNTIME_RESTARTED_EVENT,
  filesBanner,
  isRecovery,
  isStarting,
  setCurrentCanRepair,
  setCurrentRuntimeState
} from "../runtime-state";
import { PROJECTS_SOURCE, joinProjects, knowProjects, projectAt, projectName, projectOfPlaceRow, thisComputer, type Away, type Project } from "../projects";
import { ago, outdatedMessage } from "../format";
import type { NewAgentReq } from "../ipc/bindings/NewAgentReq";
import type { RecentProject as RecentProjectEntry } from "../ipc/bindings/RecentProject";
import type { SavedProject } from "../ipc/bindings/SavedProject";
import type { ProjectEntry } from "../ipc/bindings/ProjectEntry";
import type { ProjectPill } from "../ipc/bindings/ProjectPill";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { appActions, type GoToView, type PaletteAction } from "../palette";
import { appKey, isMac, slashOpensPalette } from "../keymap";
import type { NsbSandboxes } from "./nsb-sandboxes";
import type { NsbWorkspace, OpenLogsDetail } from "./nsb-workspace";
import "./nsb-new-agent";
import "./nsb-palette";
import { PROJECTS_ITEM, RAIL_ITEMS, SETTINGS_ITEM, TOP, shelf, type ViewKey } from "./nsb-rail";
import "./nsb-rail";
import "./nsb-statusbar";
import "./nsb-titlebar";
import "./nsb-workspace";
import { renderPage } from "./shell-pages";
import { windowAction } from "../window";
import { noticeStore, notify } from "../notices";
import { followBrokerNotes, followMcpAuth } from "../mcp-auth";
import { OPEN_SETTINGS_EVENT, errorText, notifyError, type SettingsTarget } from "../errors";
import type { NsbSettings } from "./nsb-settings";
import type { SettingsSection } from "../settings-search";
import { OPEN_ABOUT_EVENT, startUpdates } from "../updates";
import "./nsb-app-toaster";
import { AddOn } from "../addon";
import { OPEN_PLACE_EVENT, placeRows, placesRunning, type OpenPlaceDetail } from "../places";
import "./nsb-addon-box";
import { renderAddOnDialog } from "./addon-dialog";
import { pickManifest } from "./nsb-import-sheet";
import { attentionMessage, bannerStyles, errorBanner, warnBanner, incompatibleMessage, type BannerAction } from "./shell-banner";
import { confirmFor, openHelperLog, runRuntimeAction, takeManualRestart, type RuntimeAction, type RuntimeConfirm } from "../runtime-actions";
import { renderRuntimeConfirm } from "./runtime-confirm";
import { savedSlim } from "../menu";
import { settings } from "../settings";
import { setHostLimits } from "../validation";
import { appQuit, discardsRun, installQuitGuard, reportUnsaved, setUnsavedAsker } from "../quit-guard";
import { renderUnsavedDialog, type UnsavedAnswer } from "./unsaved-dialog";
import type { RecentProject } from "./nsb-first-run";

export { projectName };

const NO_PLACES: AddOnPlace[] = [];

/**
 * Views the palette's Go to group offers. No shortcut: ⌘1–9 select the
 * Workspace's tabs (Settings → Keyboard shortcuts), they do not switch views.
 */
export function goToViews(places?: readonly AddOnPlace[]): GoToView[] {
  return [...RAIL_ITEMS.slice(0, TOP), PROJECTS_ITEM, ...shelf(places), SETTINGS_ITEM].map((i) => ({ key: i.key, title: i.title }));
}

/** How many recent projects the empty Workspace lists (sketch screen 6). */
const RECENT_SHOWN = 5;

/**
 * The last used projects as the empty Workspace lists them, with
 * each project's count of agent branches (`nanosb/*`, review refs) when known.
 */
export function recentList(entries: readonly RecentProjectEntry[], now: number, branches: ReadonlyMap<string, number> = new Map()): RecentProject[] {
  return entries.slice(0, RECENT_SHOWN).map((e) => {
    const item: RecentProject = { path: e.path };
    const n = branches.get(e.path) ?? 0;
    if (n > 0) item.detail = `${n} branch${n === 1 ? "" : "es"}`;
    const when = ago(e.last_used_ms, now);
    if (when) item.when = when;
    return item;
  });
}

function isView(key: string, places: readonly AddOnPlace[]): key is ViewKey {
  return goToViews(places).some((v) => v.key === key);
}

/** App window: the 34 px strip (own window controls), and under it the floating menu beside the view. */
export class NsbShell extends LitElement {
  static properties = {
    bootstrap: { attribute: false },
    error: { attribute: false },
    runtimeState: { attribute: false },
    runtimeFiles: { attribute: false },
    runtimeBusy: { state: true },
    leaveAsk: { state: true },
    runtimeAsk: { state: true },
    runtimeAsking: { state: true },
    view: {},
    slim: { state: true },
    recentProjects: { attribute: false },
    recentEntries: { attribute: false },
    focusProject: { state: true },
    project: { attribute: false },
    projects: { state: true },
    moving: { state: true },
    projectsError: { state: true },
    adding: { state: true },
    editing: { state: true },
    sheet: { attribute: false },
    palette: { attribute: false },
    importPath: { attribute: false },
    sandboxes: { attribute: false },
    metrics: { attribute: false },
    sandboxesError: { attribute: false },
    startup: { attribute: false },
    startupOpen: { state: true },
    startupLeaving: { state: true },
    startupBusy: { state: true }
  };

  bootstrap: AppBootstrap | null = null;
  error: ApiError | null = null;
  /** The runtime's lifecycle (`app://runtime-state`), null before the first. */
  runtimeState: RuntimeState | null = null;
  /** The runtime files sandboxes need that are missing (`runtime_files`), null before the first check. */
  runtimeFiles: RuntimeFiles | null = null;
  /** A Restart runtime / Repair installation is in flight. */
  runtimeBusy = false;
  /** The banner's runtime confirm (kept while its dialog fades out). */
  runtimeAsk: RuntimeConfirm | null = null;
  /** The runtime confirm dialog is open. */
  runtimeAsking = false;
  view: ViewKey = "workspace";
  /** The menu is slim (its foot follows). */
  slim = savedSlim();
  /** Recent projects for the empty Workspace. */
  recentProjects: RecentProject[] = [];
  /** The projects by their ids, the last used first (the title line's menu). */
  recentEntries: RecentProjectEntry[] = [];
  /** The open New sandbox sheet's prefill, or null when closed. */
  sheet: Partial<NewAgentReq> | null = null;
  /** The open palette's initial query, or null when closed. */
  palette: string | null = null;
  /** The manifest the Import sandbox.yml sheet shows (toolbar menu), or null when closed. */
  importPath: string | null = null;
  /** The focused pane's project (New sandbox's fallback project). */
  focusProject: string | null = null;
  /** The known projects (menu and Projects page), or null before they are read. */
  projects: Project[] | null = null;
  /** Those of this computer among them, as the core has them. */
  private here: ProjectEntry[] | null = null;
  /** The project that is asked about before it moves to a place. */
  moving: { project: Project; place: AddOnPlace } | null = null;
  /** Why the projects could not be read. */
  projectsError: string | null = null;
  /** The New / Edit project dialog is open. */
  adding = false;
  /** The project it changes; null makes a new one. */
  editing: ProjectEntry | null = null;
  /** The title line's selected project (filters the Workspace), or null for all. */
  project: ProjectPill | null = null;
  /** Every sandbox, kept current by `app://sandboxes` patches. */
  sandboxes: SandboxRow[] = [];
  private readonly feed = new RowFeed();
  /** Latest live metrics by sandbox name (`app://metrics`). */
  metrics: Record<string, MetricsEvent> = {};
  /** The Workspace panel's sandbox, whose metrics the panel's meters want. */
  private panelSandbox: string | null = null;
  /** New sandbox's form while Settings → Provider keys is open from it (`nsb-keep-sheet`), for the next New sandbox. */
  private keptSheet: Partial<NewAgentReq> | null = null;
  /** Why the last `sandboxes_list` failed, shown in a banner. */
  sandboxesError: ApiError | null = null;

  /** The startup screen's steps (`app://startup`), null before the first. */
  startup: LaunchChecks | null = null;
  /** The startup screen is up (sketch 6b–6d). */
  startupOpen = false;
  /** It says Ready and fades to the workspace. */
  startupLeaving = false;
  /** Check again / Repair from the startup screen is in flight. */
  startupBusy = false;
  /** When the window opened (a normal launch shows the screen only after {@link SHOW_AFTER_MS}). */
  private readonly openedAt = Date.now();
  private startupTimer: ReturnType<typeof setTimeout> | null = null;

  private unlisten: UnlistenFn[] = [];
  /** Unsaved edits asked about from a view the editor drawer is not on. */
  leaveAsk: { name: string; resolve: (a: UnsavedAnswer) => void } | null = null;
  private focused = true;
  private reported = "";
  private readonly addon = new AddOn(() => {
    this.requestUpdate();
    if (this.here) this.joinPlaces(this.here);
  });
  private get places(): AddOnPlace[] {
    return this.addon.view?.places ?? NO_PLACES;
  }
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);
  private readonly onOpenSettings = (e: Event) => {
    if (e instanceof CustomEvent && (e.detail === "storage" || e.detail === "keys")) void this.openSettings(e.detail);
  };
  /** The update notification's "Open About". */
  private readonly onOpenAbout = () => void this.openSettingsSection("about");
  /** A notification's "Repair installation" (`requestRepair` in errors.ts): the banner's flow, confirm included. */
  private readonly onRuntimeAction = (e: Event) => {
    if (e instanceof CustomEvent && e.detail === "repair") void this.askRuntime("repair");
  };
  private readonly onFocusChange = () => {
    const was = this.focused;
    this.focused = document.hasFocus() && document.visibilityState !== "hidden";
    // Files copied in by hand while the app was in the background.
    if (this.focused && !was && this.bootstrap) void this.loadRuntimeFiles();
    this.addon.focus(this.focused);
    this.reportVisibility();
  };

  static styles = css`
    ${boxSizing}
    :host {
      position: relative;
      display: grid;
      grid-template-rows: 34px auto minmax(0, 1fr);
      height: 100vh;
      background: var(--bg-app);
      color: var(--text);
    }
    nsb-titlebar {
      grid-row: 1;
    }
    ${bannerStyles}
    .body {
      grid-row: 3;
      display: grid;
      grid-template-columns: auto minmax(0, 1fr);
      gap: 14px;
      min-height: 0;
      padding: 0 14px 14px;
    }
    main > nsb-workspace[hidden] {
      display: none;
    }
    main {
      min-width: 0;
      min-height: 0;
      display: flex;
      color: var(--text);
    }
    .scrim {
      position: absolute;
      inset: 34px 0 0 0;
      z-index: 30;
      display: flex;
      justify-content: center;
      align-items: flex-start;
      padding-top: 70px;
      background: var(--scrim);
    }
    .scrim.sheet {
      overflow: auto;
    }
    /* The startup screen: in place of the body and status bar (the toolbar's window controls stay). */
    nsb-startup.startup {
      position: absolute;
      inset: 34px 0 0 0;
      z-index: 20;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("focus", this.onFocusChange);
    window.addEventListener("blur", this.onFocusChange);
    window.addEventListener("keydown", this.onKey);
    window.addEventListener(OPEN_SETTINGS_EVENT, this.onOpenSettings);
    window.addEventListener(RUNTIME_ACTION_EVENT, this.onRuntimeAction);
    document.addEventListener("visibilitychange", this.onFocusChange);
    void this.subscribe();
    void this.load();
    void noticeStore.start();
    void this.addon.start(this.focused);
    window.addEventListener(OPEN_ABOUT_EVENT, this.onOpenAbout);
    // Unsaved edits in the editor drawer: asked about before a remove, a
    // close of the window and ⌘Q (quit-guard.ts).
    this.addEventListener("nsb-editor-dirty", this.onEditorDirty);
    this.addEventListener(OPEN_PLACE_EVENT, this.onOpenPlace);
    setUnsavedAsker(this.askUnsaved);
    void installQuitGuard({ dirty: () => this.workspace()?.hasUnsaved(null) ?? false, ask: () => this.askUnsaved(null), waits: discardsRun, quit: appQuit }).then((un) => {
      if (this.isConnected) this.unlisten.push(un);
      else un();
    });
    // In-app updates: follow the core's state; the ready notification and
    // Settings → About read it (updates.ts).
    void startUpdates();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocusChange);
    window.removeEventListener("blur", this.onFocusChange);
    window.removeEventListener("keydown", this.onKey);
    window.removeEventListener(OPEN_SETTINGS_EVENT, this.onOpenSettings);
    window.removeEventListener(OPEN_ABOUT_EVENT, this.onOpenAbout);
    window.removeEventListener(RUNTIME_ACTION_EVENT, this.onRuntimeAction);
    document.removeEventListener("visibilitychange", this.onFocusChange);
    this.removeEventListener("nsb-editor-dirty", this.onEditorDirty);
    setUnsavedAsker(null);
    for (const un of this.unlisten) un();
    this.unlisten = [];
    if (this.startupTimer) clearTimeout(this.startupTimer);
    this.startupTimer = null;
    this.addon.stop();
  }

  private async subscribe(): Promise<void> {
    const unlisteners = await Promise.all([
      onRuntime((u) => this.applyRuntimeUpdate(u)),
      onRuntimeState((st) => this.applyRuntimeState(st)),
      onStartup((c) => this.applyStartup(c)),
      onSandboxes((patch) => {
        this.feed.patch(patch);
        this.sandboxes = this.feed.rows;
      }),
      onMetrics((m) => (this.metrics = { ...this.metrics, [m.name]: m }))
    ]);
    if (this.isConnected) this.unlisten.push(...unlisteners);
    else for (const un of unlisteners) un();
    // MCP sign-ins (the page, pickers and panel follow them) and what the
    // sign-in proxy's start had to tell, pulled once it is listened for.
    void followMcpAuth();
    void followBrokerNotes();
    // Steps sent before the listener existed.
    try {
      const c = await startupGet();
      if (this.startup === null) this.applyStartup(c);
    } catch (err) {
      console.info(`nanosb: no startup steps yet: ${toApiError(err).message}`);
    }
    // A state pushed before the listener existed.
    try {
      const st = await runtimeState();
      if (this.runtimeState === null) this.applyRuntimeState(st);
    } catch (err) {
      console.info(`nanosb: no runtime state yet: ${toApiError(err).message}`);
    }
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("view")) {
      this.reportVisibility();
      // The table that owned the metrics subscription is gone; on the
      // Workspace the panel's meters want its sandbox.
      if (this.view === "workspace") this.subscribeMetrics(this.panelSandbox ? [this.panelSandbox] : []);
      else if (["overview", "sandboxes", "workspace"].includes(changed.get("view") as string)) this.subscribeMetrics([]);
    }
  }

  /** Tell the backend which view shows and whether the window has focus. */
  private reportVisibility(): void {
    const key = `${this.view}:${this.focused}`;
    if (key === this.reported) return;
    this.reported = key;
    viewVisibility(this.view, this.focused).catch((err: unknown) => {
      // Reported again on the next change; until then the watcher keeps its old rate.
      this.reported = "";
      console.warn(`nanosb: view_visibility(${this.view}, ${this.focused}) failed: ${toApiError(err).message}`);
    });
  }

  private subscribeMetrics(names: string[]): void {
    metricsSubscribe(names).catch((err: unknown) => {
      console.warn(`nanosb: metrics_subscribe(${names.length} names) failed: ${toApiError(err).message}`);
    });
  }

  /** (Re)load the full list; later patches apply on top of it. */
  async loadSandboxes(): Promise<void> {
    try {
      await this.feed.load(sandboxesList);
      this.sandboxes = this.feed.rows;
      this.sandboxesError = null;
    } catch (err) {
      this.sandboxesError = toApiError(err);
    }
  }

  /** Fetch the bootstrap (ensures the runtime helper). */
  async load(): Promise<void> {
    try {
      this.bootstrap = await appBootstrap();
      // vCPUs / memory fields check against the host's CPUs and RAM.
      setHostLimits(this.bootstrap.host);
      this.error = null;
      void this.loadRuntimeFiles();
      void this.loadSandboxes();
      void this.loadRecent();
      void this.loadProject();
    } catch (err) {
      this.error = toApiError(err);
    }
  }

  /** (Re)check the runtime files sandboxes need (the banner; Repair or Open runtime settings in errors). */
  async loadRuntimeFiles(): Promise<void> {
    try {
      this.runtimeFiles = await runtimeFiles();
      setCurrentCanRepair(this.runtimeFiles.can_repair);
    } catch (err) {
      console.info(`nanosb: runtime files not checked: ${toApiError(err).message}`);
    }
  }

  /** (Re)read the projects, and the last used ones for the lists of the Workspace. */
  async loadRecent(): Promise<void> {
    await this.loadProjects();
    // Branch counts are extra detail: a project that is gone or not git
    // simply shows none.
    const counts = new Map<string, number>();
    await Promise.all(
      (this.projects ?? []).slice(0, RECENT_SHOWN).map(async (p) => {
        const folder = p.folders.find((f) => f.exists && f.git);
        if (!folder) return;
        try {
          counts.set(p.id, (await projectBranches(folder.path)).length);
        } catch (err) {
          console.info(`nanosb: no branch count for ${folder.path}: ${toApiError(err).message}`);
        }
      })
    );
    this.recentProjects = recentList(this.recentEntries, Date.now(), counts);
  }

  // ── Project switcher ──────────────────────────────────────────────────

  /** The selection saved in workspace.json. */
  async loadProject(): Promise<void> {
    try {
      this.project = await projectCurrent();
    } catch (err) {
      console.warn(`nanosb: could not read the selected project: ${toApiError(err).message}`);
    }
  }

  /** Select a project (null = all projects): filters the Workspace, pre-fills New sandbox. */
  async selectProject(path: string | null): Promise<void> {
    try {
      this.project = await projectSelect(path);
    } catch (err) {
      notifyError("Could not open the project", err, { source: "shell" });
    }
  }

  /** "Open folder": pick a directory and select it. */
  private async openFolder(): Promise<void> {
    try {
      const picked = await openDialog({ directory: true, multiple: false, title: "Open a project folder" });
      if (typeof picked !== "string") return;
      const before = new Set(this.projects?.map((p) => p.id));
      const all = await projectAdd(picked);
      this.keepProjects(all);
      const added = all.find((p) => !before.has(p.id)) ?? projectAt(picked, all) ?? all.find((p) => p.folders.some((f) => f.path === picked));
      await this.selectProject(added?.id ?? picked);
    } catch (err) {
      notifyError("Could not open the folder", err, { source: "shell" });
    }
  }

  /** New project, or Edit project for the one with this id. */
  private askProject(id: string | null): void {
    this.editing = projectAt(id) ?? null;
    this.adding = true;
  }

  private async projectSaved({ id, projects }: SavedProject): Promise<void> {
    this.adding = false;
    this.keepProjects(projects);
    if (this.editing === null) await this.selectProject(id);
    else void this.loadProject();
  }

  /** A project's name in the menu or on its page: the Workspace with its panes. */
  private async openProject(path: string): Promise<void> {
    await this.selectProject(path);
    if (this.project?.path === path) this.view = "workspace";
  }

  /** The projects as the core has them now; their names follow everywhere. */
  private keepProjects(here: ProjectEntry[]): void {
    this.here = here;
    this.joinPlaces(here);
  }

  /** The same with the ones of the add-on's places, after either changed. */
  private joinPlaces(here: ProjectEntry[]): void {
    const projects = joinProjects(here, this.places);
    if (JSON.stringify(projects) === JSON.stringify(this.projects)) return;
    const away = (list: readonly Project[] | null) => (list ?? []).filter((p) => p.away && !p.moved).map((p) => p.id).sort().join();
    // The selected one can be in a place that only now says what it has.
    const others = away(projects) !== away(this.projects);
    knowProjects(projects);
    this.projects = projects;
    this.recentEntries = projects.map((p) => ({ path: p.id, last_used_ms: p.last_used_ms }));
    this.recentProjects = recentList(this.recentEntries, Date.now());
    if (others) void this.loadProject();
  }

  /** Before a project of this computer moves to a place. */
  private askMove({ project, place }: { project: string; place: string }): void {
    const [it, at] = [projectAt(project), this.places.find((p) => p.id === place)];
    this.moving = it && at ? { project: it, place: at } : null;
  }

  private projectMoved({ id, projects }: SavedProject): void {
    const at = this.moving?.place.name ?? "";
    this.moving = null;
    this.keepProjects(projects);
    void this.loadProject();
    notify({ tone: "success", title: `${projectName(id)} now runs in ${at}`, detail: "Its folders and its sandboxes on this computer are as they were.", source: PROJECTS_SOURCE });
  }

  /** Use a project that moved on this computer again. */
  private async projectBack(id: string): Promise<void> {
    const name = projectName(id);
    try {
      this.keepProjects(await placeProjectBack(id));
    } catch (err) {
      notifyError(`Could not bring ${name} back`, err, { source: PROJECTS_SOURCE });
      return;
    }
    void this.loadProject();
    notify({ tone: "success", title: `${projectName(id)} runs on ${thisComputer().replace("This", "this")} again`, source: PROJECTS_SOURCE });
  }

  /** Read the known projects. */
  async loadProjects(): Promise<void> {
    try {
      this.keepProjects(await projectsList());
      this.projectsError = null;
    } catch (err) {
      this.projectsError = errorText(err);
    }
  }

  /** Delete a project; its folders, the copies of its repositories and its sandboxes stay. */
  private async forgetProject(path: string): Promise<void> {
    const name = projectName(path);
    const away = projectAt(path)?.away;
    if (away && !away.gone) return this.deleteAway(name, away);
    try {
      this.keepProjects(await projectForget(path));
    } catch (err) {
      notifyError(`Could not delete ${name}`, err, { source: PROJECTS_SOURCE });
      return;
    }
    notify({ tone: "success", title: `${name} deleted`, detail: "Its folders and repositories stay on this computer.", source: PROJECTS_SOURCE });
    void this.loadRecent();
    void this.loadProject();
  }

  /** Delete a project of a place; one of this computer that moved there stays here. */
  private async deleteAway(name: string, { place, project, revision, name: at }: Away): Promise<void> {
    try {
      await placeProjectDelete(place, project, revision ?? "");
    } catch (err) {
      const again = toApiError(err).code === "Changed" ? ". Look at it again before you delete it" : "";
      notifyError(`Could not delete ${name}${again}`, err, { source: PROJECTS_SOURCE });
      return;
    }
    notify({ tone: "success", title: `${name} deleted in ${at}`, source: PROJECTS_SOURCE });
  }

  // ── New sandbox sheet & palette ──────────────────────────────────────────

  /**
   * ⌘N New sandbox, ⌘K palette, ⌘O open folder (any view); Ctrl+Shift+N /
   * +P / +O, and +M minimise / +F full screen, on Linux (on Windows F11 is full
   * screen and minimise is the system's Win+Down; on macOS ⌘M / ⌃⌘F are the
   * app menu's). A plain `/` outside a terminal or text field opens
   * the palette pre-filled with `/`.
   */
  private handleKey(e: KeyboardEvent): void {
    if (this.sheet === null && this.palette === null && slashOpensPalette(e)) {
      e.preventDefault();
      this.openPalette("/");
      return;
    }
    const key = appKey(e, isMac(), settings().shortcuts);
    if (key?.kind === "newAgent") {
      e.preventDefault();
      this.openSheet();
    } else if (key?.kind === "palette") {
      e.preventDefault();
      this.openPalette("");
    } else if (key?.kind === "openFolder") {
      e.preventDefault();
      void this.openFolder();
    } else if (key?.kind === "minimize" || key?.kind === "fullscreen") {
      e.preventDefault();
      void windowAction(key.kind);
    }
  }

  /**
   * Open New sandbox. Its project: the prefill's, else the title line's
   * selection, else (Settings → Sandboxes → Project "Last used") the
   * focused pane's or the most recent one; "Ask" starts with none.
   */
  openSheet(prefill: Partial<NewAgentReq> = {}): void {
    this.palette = null;
    // The form New sandbox left for Settings → Provider keys comes back
    // once, only for the next plain New sandbox: one opened with a prefill
    // (a recent project, a pane's project) starts fresh and drops it.
    const kept = this.keptSheet;
    this.keptSheet = null;
    if (kept && Object.keys(prefill).length === 0) {
      this.sheet = kept;
      return;
    }
    const lastUsed = settings().defaults.project === "last_used" ? (this.focusProject ?? this.recentEntries[0]?.path ?? null) : null;
    this.sheet = { ...prefill, project: prefill.project !== undefined ? prefill.project : (this.project?.path ?? lastUsed) };
  }

  openPalette(query: string): void {
    this.sheet = null;
    this.palette = query;
  }

  /** Toolbar menu → Import sandbox.yml: pick a manifest, then show its sheet. */
  async requestImport(): Promise<void> {
    try {
      const path = await pickManifest();
      if (path !== null) {
        this.sheet = this.palette = null;
        this.importPath = path;
      }
    } catch (err) {
      notifyError("Could not open sandbox.yml", err, { source: "shell" });
    }
  }

  private readonly onEditorDirty = (e: Event): void => reportUnsaved((e as CustomEvent<boolean>).detail);

  /**
   * Ask about unsaved edits in the editor drawer of a file of `sandboxes`
   * (`null`: of any); whether to go on. In the Workspace the drawer asks;
   * from another view the shell draws the same dialog, so that view stays
   * (a remove goes on from where it was asked).
   */
  private readonly askUnsaved = async (sandboxes: readonly string[] | null): Promise<boolean> => {
    const ws = this.workspace();
    if (!ws?.hasUnsaved(sandboxes)) return true;
    if (this.view === "workspace") return ws.askUnsaved(sandboxes);
    // (One ask at a time: an earlier one is cancelled.)
    this.leaveAsk?.resolve("cancel");
    let ask: NonNullable<NsbShell["leaveAsk"]> | null = null;
    const answer = await new Promise<UnsavedAnswer>((resolve) => (ask = this.leaveAsk = { name: ws.unsavedName() ?? "the file", resolve }));
    if (this.leaveAsk === ask) this.leaveAsk = null;
    if (answer === "cancel") return false;
    if (await ws.settleUnsaved(answer)) return true;
    // The save did not go: show why (the drawer's Reload / Overwrite, or
    // the error already said) where the file is.
    this.view = "workspace";
    return false;
  };

  /** Show a sandbox of the add-on's places in the Workspace. */
  private readonly onOpenPlace = (e: Event) => {
    const { key, view } = (e as CustomEvent<OpenPlaceDetail>).detail;
    void this.openPlace(key, view);
  };

  private async openPlace(key: string, view: OpenPlaceDetail["view"] | null, made: string | null = null): Promise<void> {
    this.view = "workspace";
    // One that was made now is listed a moment later: `made` says what it was made in.
    const row = placeRows(this.places).find((r) => r.key === key);
    const project = row ? (projectOfPlaceRow(row)?.id ?? null) : made;
    // The selected project would hide one of another, and a hidden terminal takes no keys.
    if (this.project && project !== this.project.path) await this.selectProject(project);
    await this.updateComplete;
    await this.workspace()?.openPlace(key, view);
  }

  private workspace(): NsbWorkspace | null {
    return this.shadowRoot?.querySelector<NsbWorkspace>("nsb-workspace") ?? null;
  }

  private async onPaletteAction(a: PaletteAction): Promise<void> {
    this.palette = null;
    switch (a.kind) {
      case "run":
      case "fill":
        this.view = "workspace";
        await this.workspace()?.run(a.line);
        return;
      case "view":
        if (isView(a.view, this.places)) this.view = a.view;
        return;
      case "app":
        if (a.action === "newSandbox") {
          this.openSheet();
          return;
        }
        if (a.action === "importSandbox") {
          await this.requestImport();
          return;
        }
        this.view = "workspace";
        this.workspace()?.runAction(a.action);
        return;
      case "sandbox": {
        this.view = "sandboxes";
        await this.updateComplete;
        const table = this.shadowRoot?.querySelector<NsbSandboxes>("nsb-sandboxes");
        if (table) table.selected = a.name;
        return;
      }
    }
  }

  /** Show Settings → `section` (an error's "Open storage"). */
  async openSettings(section: SettingsTarget): Promise<void> {
    this.sheet = this.palette = this.importPath = null;
    this.view = "settings";
    await this.updateComplete;
    this.shadowRoot?.querySelector<NsbSettings>("nsb-settings")?.select(section);
  }

  /** Show any Settings section. */
  async openSettingsSection(section: SettingsSection): Promise<void> {
    this.sheet = this.palette = this.importPath = null;
    this.view = "settings";
    await this.updateComplete;
    this.shadowRoot?.querySelector<NsbSettings>("nsb-settings")?.select(section);
  }

  /** `/logs n`: show the Sandboxes view with `sandbox`'s Logs tab. */
  async openLogs(d: OpenLogsDetail): Promise<void> {
    this.view = "sandboxes";
    await this.updateComplete;
    await this.shadowRoot?.querySelector<NsbSandboxes>("nsb-sandboxes")?.openLogs(d.sandbox, d.tail);
  }

  /** The sandbox panel's Open in Sandboxes: the Sandboxes view with `name` selected. */
  async openSandbox(name: string): Promise<void> {
    this.view = "sandboxes";
    await this.updateComplete;
    const table = this.shadowRoot?.querySelector<NsbSandboxes>("nsb-sandboxes");
    if (table) table.selected = name;
  }

  /** The Workspace panel's sandbox (null: none, or the panel is closed). */
  private onPanelSandbox(name: string | null): void {
    this.panelSandbox = name;
    if (this.view === "workspace") this.subscribeMetrics(name ? [name] : []);
  }

  /** `/projects forget`, `/project <n|path>`: reload the recent list and the selection. */
  private onProjectsChanged(): void {
    void this.loadRecent();
    void this.loadProject();
  }

  private onCreated(): void {
    this.sheet = null;
    this.view = "workspace";
    void this.loadRecent();
  }

  private renderOverlay() {
    if (this.importPath !== null) {
      return html`<div class="scrim sheet" @click=${(e: Event) => e.target === e.currentTarget && (this.importPath = null)}>
        <nsb-import-sheet .path=${this.importPath} @nsb-close=${() => (this.importPath = null)}></nsb-import-sheet>
      </div>`;
    }
    if (this.sheet !== null) {
      return html`<div class="scrim sheet" @click=${(e: Event) => e.target === e.currentTarget && (this.sheet = null)}>
        <nsb-new-agent
          .initial=${this.sheet}
          .defaults=${settings().defaults}
          .sandboxes=${this.sandboxes}
          .projects=${this.projects}
          @nsb-project-added=${() => void this.loadProjects()}
          .places=${this.places}
          @nsb-created-away=${(e: CustomEvent<{ place: string; sandbox: string | null; project: string | null } | null>) => {
            this.sheet = null;
            if (e.detail?.sandbox) void this.openPlace(`${e.detail.place}/${e.detail.sandbox}`, null, e.detail.project);
            else this.view = "sandboxes";
          }}
          @nsb-close=${() => (this.sheet = null)}
          @nsb-keep-sheet=${(e: CustomEvent<NewAgentReq>) => (this.keptSheet = e.detail)}
          @nsb-created=${() => this.onCreated()}
          @nsb-open-pane=${(e: CustomEvent<string>) => {
            this.sheet = null;
            void this.openTerminal(e.detail);
          }}
        ></nsb-new-agent>
      </div>`;
    }
    if (this.palette !== null) {
      return html`<div class="scrim" @click=${(e: Event) => e.target === e.currentTarget && (this.palette = null)}>
        <nsb-palette
          .query=${this.palette}
          .sandboxes=${this.sandboxes}
          .views=${goToViews(this.places)}
          .actions=${appActions(isMac())}
          @nsb-close=${() => (this.palette = null)}
          @nsb-palette-action=${(e: CustomEvent<PaletteAction>) => void this.onPaletteAction(e.detail)}
        ></nsb-palette>
      </div>`;
    }
    return nothing;
  }

  applyRuntimeUpdate(update: RuntimeUpdate): void {
    if (update.error) {
      this.error = update.error;
      return;
    }
    if (update.status && this.bootstrap) {
      const recovered = this.error !== null;
      this.bootstrap = { ...this.bootstrap, runtime: update.status };
      this.error = null;
      if (recovered) void this.loadSandboxes();
    } else if (update.status) {
      void this.load();
    }
  }

  /**
   * The runtime's lifecycle state: a restart that ended well says so
   * ("Runtime restarted") and reattaches the panes; the first Running after
   * a failed bootstrap loads the app.
   */
  applyRuntimeState(next: RuntimeState): void {
    const prev = this.runtimeState;
    this.runtimeState = next;
    setCurrentRuntimeState(next);
    if (next.kind !== "Running") return;
    if (isRecovery(prev, next)) {
      // A manual Restart / Repair says how it ended itself.
      if (!takeManualRestart()) notify({ tone: "success", title: "Runtime restarted", source: "runtime" });
      window.dispatchEvent(new Event(RUNTIME_RESTARTED_EVENT));
    }
    if (!this.bootstrap) void this.load();
    else if (prev !== null && prev.kind !== "Running") {
      void this.loadSandboxes();
      void this.loadRuntimeFiles();
    }
  }

  /**
   * The startup screen's steps: show it at once for an install or a
   * failure, else only when the steps still run {@link SHOW_AFTER_MS} after
   * the window opened; once every step passed it says Ready for
   * {@link READY_HOLD_MS}, then fades to the workspace. A launch that is
   * ready in time never shows it.
   */
  applyStartup(c: LaunchChecks): void {
    this.startup = c;
    if (this.startupTimer) clearTimeout(this.startupTimer);
    this.startupTimer = null;
    if (c.phase === "ready") {
      if (this.startupOpen && !this.startupLeaving) {
        this.startupLeaving = true;
        this.startupTimer = setTimeout(() => {
          this.startupTimer = null;
          this.startupOpen = false;
          this.startupLeaving = false;
        }, READY_HOLD_MS);
      }
      return;
    }
    this.startupLeaving = false;
    const elapsed = Date.now() - this.openedAt;
    if (shouldShow(c, elapsed)) {
      this.startupOpen = true;
    } else if (c.phase === "running" && !this.startupOpen) {
      // Still running then: show it.
      this.startupTimer = setTimeout(() => {
        this.startupTimer = null;
        if (this.startup) this.applyStartup(this.startup);
      }, SHOW_AFTER_MS - elapsed);
    }
  }

  /** The startup screen's Check again: re-run the steps. */
  private async retryStartup(): Promise<void> {
    if (this.startupBusy) return;
    this.startupBusy = true;
    try {
      await startupRetry();
    } catch (err) {
      notifyError("Could not check again", err, { source: "runtime" });
    } finally {
      this.startupBusy = false;
    }
  }

  /**
   * Restart runtime / Repair installation (the banner's actions): Repair
   * always asks first, Restart only while sandboxes run.
   */
  private async askRuntime(what: RuntimeAction): Promise<void> {
    if (this.runtimeBusy || this.runtimeAsking) return;
    // Busy from the click on: a second click while runtime_info loads
    // neither opens the confirm twice nor restarts twice.
    this.runtimeBusy = true;
    // Fresh facts: sandboxes, other clients, installed / bundled versions.
    let info: RuntimeInfo | null = null;
    try {
      info = await runtimeInfo(true);
    } catch (err) {
      console.info(`nanosb: no runtime info for the confirm: ${toApiError(err).message}`);
    }
    const ask = confirmFor(what, info, this.sandboxes.filter(isUp).length);
    this.runtimeBusy = false;
    if (!ask) {
      void this.runtimeAction(what);
      return;
    }
    this.runtimeAsk = ask;
    this.runtimeAsking = true;
  }

  private async runtimeAction(what: RuntimeAction): Promise<void> {
    if (this.runtimeBusy) return;
    this.runtimeBusy = true;
    try {
      const ok = await runRuntimeAction(what);
      // The startup screen checks again after a repair.
      if (ok && this.startup?.phase === "failed") void this.retryStartup();
      if (ok && (!this.bootstrap || this.error)) await this.load();
    } finally {
      this.runtimeBusy = false;
    }
    // A repair may have put the files back.
    void this.loadRuntimeFiles();
  }

  private runtimeActions(): BannerAction[] {
    return [
      { label: "Restart runtime", run: () => void this.askRuntime("restart"), disabled: this.runtimeBusy },
      { label: "Repair installation", run: () => void this.askRuntime("repair"), disabled: this.runtimeBusy },
      { label: "Open helper log", run: () => void openHelperLog() }
    ];
  }

  private renderBanner() {
    const st = this.runtimeState;
    if (st?.kind === "NeedsAttention") {
      return errorBanner("Runtime needs attention", attentionMessage(st.reason, st.log_line), this.runtimeActions());
    }
    if (this.error?.code === "RuntimeIncompatible") {
      return html`<div class="banner warn" role="alert">${incompatibleMessage(null)}</div>`;
    }
    // Starting / restarting: the menu's foot says so; pages show loading.
    if (this.error && !isStarting(st)) {
      return errorBanner("Runtime unavailable", this.error.message, this.runtimeActions());
    }
    const files = filesBanner(this.runtimeFiles);
    if (files) {
      // The helper runs; only sandboxes can't start (New sandbox refuses too),
      // or, for a missing gvproxy, they start with simpler networking.
      const fix = this.runtimeFiles?.can_repair
        ? { label: "Repair installation", run: () => void this.askRuntime("repair"), disabled: this.runtimeBusy }
        : { label: "Open runtime settings", run: () => void this.openSettings("storage") };
      return files.blocking ? errorBanner("Sandboxes cannot start", files.text, fix) : warnBanner(files.text, fix);
    }
    if (this.sandboxesError) {
      return errorBanner("Could not load sandboxes", errorText(this.sandboxesError), { label: "Retry", run: () => void this.loadSandboxes() });
    }
    const rt = this.bootstrap?.runtime;
    if (rt && !rt.compatible) {
      return html`<div class="banner warn" role="alert">${incompatibleMessage(rt.runtime_version)}</div>`;
    }
    if (rt?.outdated) {
      // Decision R2: an older helper kept while sandboxes ran; Restart replaces it.
      return warnBanner(outdatedMessage(rt.runtime_version, rt.app_version), {
        label: "Restart runtime",
        run: () => void this.askRuntime("restart"),
        disabled: this.runtimeBusy
      });
    }
    return nothing;
  }

  /**
   * Show `name`'s terminal in the Workspace: attach a pane (or focus the one
   * already showing it), with agent/model/project/branch from its labels.
   */
  async openTerminal(name: string): Promise<void> {
    const row = this.sandboxes.find((r) => r.name === name);
    try {
      await paneAttach({
        sandbox: name,
        agent: row?.agent ?? null,
        model: row?.model ?? null,
        project: row?.project ?? null,
        project_id: row?.project_id ?? null,
        folders: row?.folders ?? [],
        branch: row?.branch ?? null
      });
      this.workspace()?.leavePlace();
      this.view = "workspace";
    } catch (err) {
      notifyError(`Could not open ${name}'s terminal`, err, { source: "shell" });
    }
  }

  render() {
    return html`
      <nsb-titlebar
        data-tauri-drag-region
      ></nsb-titlebar>
      ${this.renderBanner()}
      <div
        class="body"
        @nsb-import=${() => void this.requestImport()}
        @nsb-select-project=${(e: CustomEvent<string | null>) => void this.selectProject(e.detail)}
        @nsb-open-folder=${() => void this.openFolder()}
        @nsb-add-project=${() => this.askProject(null)}
        @nsb-edit-project=${(e: CustomEvent<string>) => this.askProject(e.detail)}
        @nsb-open-project=${(e: CustomEvent<string>) => void this.openProject(e.detail)}
        @nsb-forget-project=${(e: CustomEvent<string>) => void this.forgetProject(e.detail)}
        @nsb-move-project=${(e: CustomEvent<{ project: string; place: string }>) => this.askMove(e.detail)}
        @nsb-project-back=${(e: CustomEvent<string>) => void this.projectBack(e.detail)}
        @nsb-new-agent=${(e: CustomEvent<Partial<NewAgentReq>>) => this.openSheet(e.detail)}
      >
        <nsb-rail
          .active=${this.view}
          .badge=${this.bootstrap ? runningCount(this.sandboxes) + placesRunning(placeRows(this.places)) : null}
          .sandboxes=${this.sandboxes}
          .projects=${this.projects ?? []}
          .project=${this.project?.path ?? null}
          .addon=${this.addon.view}
          @nsb-addon-choose=${(e: CustomEvent<string>) => this.addon.choose(e.detail)}
          @nsb-navigate=${(e: CustomEvent<ViewKey>) => (this.view = e.detail)}
          @nsb-open-pane=${(e: CustomEvent<string>) => void this.openTerminal(e.detail)}
          @nsb-open-sandbox=${(e: CustomEvent<string>) => void this.openSandbox(e.detail)}
          @nsb-open-palette=${(e: CustomEvent<string>) => this.openPalette(e.detail)}
          @nsb-open-section=${(e: CustomEvent<SettingsSection>) => void this.openSettingsSection(e.detail)}
          @nsb-menu-slim=${(e: CustomEvent<boolean>) => (this.slim = e.detail)}
        >
          <nsb-statusbar
            slot="foot"
            ?slim=${this.slim}
            .bootstrap=${this.bootstrap}
            .error=${this.error}
            .runtimeState=${this.runtimeState}
            .running=${this.bootstrap ? runningCount(this.sandboxes) : null}
            .starting=${startingCount(this.sandboxes)}
          ></nsb-statusbar>
          ${this.addon.view?.foot
            ? html`<nsb-addon-box slot="foot" ?slim=${this.slim} .box=${this.addon.view.foot} @choose=${(e: CustomEvent<string>) => this.addon.choose(e.detail)}></nsb-addon-box>`
            : nothing}
        </nsb-rail>
        <main>
          <!-- Always rendered, only hidden on other views, so panes (their
               terminals and agents) keep running across view switches. -->
          <nsb-workspace
            ?hidden=${this.view !== "workspace"}
            .active=${this.view === "workspace"}
            .runtime=${this.bootstrap?.runtime ?? null}
            .recentProjects=${this.recentProjects}
            .sandboxes=${this.sandboxes}
            .places=${this.places}
            .metrics=${this.metrics}
            .project=${this.project?.path ?? null}
            .pill=${this.project}
            .recentEntries=${this.recentEntries}
            @nsb-navigate=${(e: CustomEvent<ViewKey>) => (this.view = e.detail)}
            @nsb-focus-project=${(e: CustomEvent<string | null>) => (this.focusProject = e.detail)}
            @nsb-open-logs=${(e: CustomEvent<OpenLogsDetail>) => void this.openLogs(e.detail)}
            @nsb-open-sandbox=${(e: CustomEvent<string>) => void this.openSandbox(e.detail)}
            @nsb-open-pane=${(e: CustomEvent<string>) => void this.openTerminal(e.detail)}
            @nsb-panel-sandbox=${(e: CustomEvent<string | null>) => this.onPanelSandbox(e.detail)}
            @nsb-projects-changed=${() => this.onProjectsChanged()}
          ></nsb-workspace>
          ${renderPage(this.view, {
            capabilities: this.bootstrap?.runtime.capabilities ?? [],
            sandboxes: this.sandboxes,
            places: this.places,
            projects: this.projects,
            projectsError: this.projectsError,
            metrics: this.metrics,
            onVisibleNames: (names) => this.subscribeMetrics(names),
            onOpenTerminal: (name) => void this.openTerminal(name),
            onNavigate: (view) => (this.view = view),
            onOpenSandbox: (name) => void this.openSandbox(name),
            runtimeState: this.runtimeState
          })}
        </main>
      </div>
      ${renderAddOnDialog(this.addon)}
      ${this.startupOpen && this.startup
        ? html`<nsb-startup
            class="startup"
            .checks=${this.startup}
            .busy=${this.startupBusy || this.runtimeBusy}
            ?leaving=${this.startupLeaving}
            @nsb-startup-retry=${() => void this.retryStartup()}
            @nsb-startup-repair=${() => void this.askRuntime("repair")}
            @nsb-startup-quit=${() => void windowAction("close")}
          ></nsb-startup>`
        : nothing}
      ${this.renderOverlay()}
      <nsb-project-dialog
        .open=${this.adding}
        .project=${this.editing}
        .places=${this.places}
        @nsb-close=${() => (this.adding = false)}
        @nsb-project-saved=${(e: CustomEvent<SavedProject>) => void this.projectSaved(e.detail)}
      ></nsb-project-dialog>
      <nsb-project-move
        .project=${this.moving?.project ?? null}
        .place=${this.moving?.place ?? null}
        @nsb-close=${() => (this.moving = null)}
        @nsb-project-moved=${(e: CustomEvent<SavedProject>) => this.projectMoved(e.detail)}
      ></nsb-project-move>
      ${renderRuntimeConfirm(this.runtimeAsk, this.runtimeAsking, (action) => {
        this.runtimeAsking = false;
        if (action) void this.runtimeAction(action);
      })}
      ${renderUnsavedDialog(this.leaveAsk?.name ?? null, (a) => this.leaveAsk?.resolve(a))}
      <nsb-app-toaster></nsb-app-toaster>
      <nsb-title-tooltips></nsb-title-tooltips>
    `;
  }
}

customElements.define("nsb-shell", NsbShell);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-shell": NsbShell;
  }
}
