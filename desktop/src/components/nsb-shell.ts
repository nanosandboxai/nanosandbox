import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  appBootstrap,
  metricsSubscribe,
  onMetrics,
  onRuntime,
  onSandboxes,
  paneAttach,
  projectBranches,
  recentProjects,
  sandboxesList,
  toApiError,
  viewVisibility
} from "../ipc/client";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { applyPatch, runningCount, startingCount } from "../sandboxes";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { AppBootstrap } from "../ipc/bindings/AppBootstrap";
import type { RuntimeUpdate } from "../ipc/bindings/RuntimeUpdate";
import { ago, majorMinor } from "../format";
import type { NewAgentReq } from "../ipc/bindings/NewAgentReq";
import type { RecentProject as RecentProjectEntry } from "../ipc/bindings/RecentProject";
import type { GoToView, PaletteAction } from "../palette";
import type { NsbSandboxes } from "./nsb-sandboxes";
import type { NsbWorkspace } from "./nsb-workspace";
import "./nsb-new-agent";
import "./nsb-palette";
import { RAIL_ITEMS, SETTINGS_ITEM, type ViewKey } from "./nsb-rail";
import "./nsb-rail";
import "./nsb-statusbar";
import "./nsb-sandboxes";
import "./nsb-workspace";
import "./nsb-volumes";
import "./nsb-images";
import type { OpenTerminalDetail } from "./nsb-sandbox-drawer";
import type { RecentProject } from "./nsb-first-run";

/** Banner text for a helper outside protocol 1.x (version unknown → omitted). */
export function incompatibleMessage(runtimeVersion: string | null): string {
  const which = runtimeVersion ? `Runtime ${majorMinor(runtimeVersion)}` : "The running runtime";
  return `${which} is incompatible with this app (needs protocol 1.x). Update Nanosandbox.`;
}

/** What the not-yet-built views say, and which task delivers them. */
const COMING: Partial<Record<ViewKey, string>> = {
  secrets: "Secrets are per sandbox: Sandboxes → a sandbox → Env."
};

/** Tooltips of sketch controls whose behaviour is elsewhere. */
export const SOON = {
  project: "Projects are chosen per agent: New agent (⌘N)"
} as const;

/** Views the palette's Go to group offers, with their shortcuts. */
export const GO_TO_VIEWS: readonly GoToView[] = [
  { key: "workspace", title: "Workspace", shortcut: "⌘1" },
  { key: "sandboxes", title: "Sandboxes", shortcut: "⌘2" },
  ...[...RAIL_ITEMS.slice(2), SETTINGS_ITEM].map((i) => ({ key: i.key, title: i.title }))
];

/** How many recent projects the empty Workspace lists (sketch screen 6). */
const RECENT_SHOWN = 5;

/**
 * Recent projects from `recent.json` as the empty Workspace lists them, with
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

function isView(key: string): key is ViewKey {
  return GO_TO_VIEWS.some((v) => v.key === key);
}

/** Last path segment of a project path (`~/code/app` → `app`). */
export function projectName(path: string): string {
  return path.replace(/\/+$/, "").split("/").pop() || path;
}

/** App window (sketch `.win`): 38 px title bar, 52 px rail, main view, 24 px status bar. */
export class NsbShell extends LitElement {
  static properties = {
    bootstrap: { attribute: false },
    error: { attribute: false },
    view: {},
    drawLights: { type: Boolean },
    recentProjects: { attribute: false },
    recentEntries: { attribute: false },
    focusProject: { state: true },
    sheet: { attribute: false },
    palette: { attribute: false },
    sandboxes: { attribute: false },
    metrics: { attribute: false },
    sandboxesError: { attribute: false },
    actionError: { attribute: false }
  };

  bootstrap: AppBootstrap | null = null;
  error: ApiError | null = null;
  view: ViewKey = "workspace";
  /**
   * Draw the traffic lights in the title bar. The real window gets native
   * ones (macOS overlay title bar); only the dev mock draws them.
   */
  drawLights = false;
  /** Recent projects for the empty Workspace. */
  recentProjects: RecentProject[] = [];
  /** `recent.json` as read (the New agent sheet's Project list). */
  recentEntries: RecentProjectEntry[] = [];
  /** The open New agent sheet's prefill, or null when closed. */
  sheet: Partial<NewAgentReq> | null = null;
  /** The open palette's initial query, or null when closed. */
  palette: string | null = null;
  /** The focused pane's project path, for the project switcher. */
  focusProject: string | null = null;
  /** Every sandbox, kept current by `app://sandboxes` patches. */
  sandboxes: SandboxRow[] = [];
  /** Latest live metrics by sandbox name (`app://metrics`). */
  metrics: Record<string, MetricsEvent> = {};
  /** Why the last `sandboxes_list` failed, shown in a banner. */
  sandboxesError: ApiError | null = null;
  /** Why the last user action (e.g. opening a terminal) failed. */
  actionError: ApiError | null = null;

  private unlisten: UnlistenFn[] = [];
  private focused = true;
  private reported = "";
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);
  private readonly onFocusChange = () => {
    this.focused = document.hasFocus() && document.visibilityState !== "hidden";
    this.reportVisibility();
  };

  static styles = css`
    ${boxSizing}
    :host {
      position: relative;
      display: grid;
      grid-template-rows: 38px auto 1fr 24px;
      height: 100vh;
      background: var(--bg-app);
      color: var(--text);
    }
    .titlebar {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 0 12px;
      border-bottom: 1px solid var(--border-subtle);
      background: var(--bg-header);
      user-select: none;
      -webkit-user-select: none;
      min-width: 0;
    }
    /* Room for the macOS traffic lights (native, overlaid on this bar). */
    .lights {
      display: flex;
      gap: 7px;
      width: 50px;
      flex: none;
    }
    .lights i {
      width: 12px;
      height: 12px;
      border-radius: 50%;
      display: block;
    }
    .lights i:nth-child(1) {
      background: #ff5f57;
    }
    .lights i:nth-child(2) {
      background: #febc2e;
    }
    .lights i:nth-child(3) {
      background: #28c840;
    }
    .proj {
      display: flex;
      align-items: center;
      gap: 6px;
      padding: 3px 10px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: transparent;
      color: var(--text-subtle);
      font: 12px/1.45 var(--sans);
      white-space: nowrap;
    }
    .proj b {
      color: var(--text);
      font-weight: 500;
    }
    /* The sketch's search box sits where its flex layout puts it: centred
       between the traffic lights + "◇ nanosandbox · main ▾" switcher
       (50 + 12 + 164.66 px) and New agent. Reserving that width keeps the box
       there whatever the project's name (8b had it ~20 px left). */
    .left {
      display: flex;
      align-items: center;
      gap: 12px;
      flex: none;
      min-width: 226.66px;
    }
    .right {
      display: flex;
      flex: none;
    }
    .search {
      margin-left: auto;
      margin-right: auto;
      width: 380px;
      max-width: 100%;
      min-width: 0;
      display: flex;
      cursor: pointer;
      text-align: left;
      font-family: var(--sans);
      align-items: center;
      gap: 8px;
      padding: 4px 10px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--bg-input);
      color: var(--text-muted);
      font-size: 12px;
      white-space: nowrap;
      overflow: hidden;
    }
    .kbd {
      margin-left: auto;
      font: 11px var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: 4px;
      color: var(--text-muted);
    }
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
      white-space: nowrap;
      cursor: pointer;
    }
    .btn.primary {
      background: var(--accent);
      border-color: var(--accent);
      color: #1a0a0c;
    }
    .btn.ghost {
      background: transparent;
    }
    .btn:disabled {
      opacity: 0.5;
      cursor: default;
    }
    /* Shown as the sketch draws it; inert until the task named in its title. */
    .soon:disabled {
      opacity: 1;
      cursor: default;
    }
    .banner {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 8px 14px;
      font-size: 12.5px;
      border-bottom: 1px solid var(--border-subtle);
    }
    .banner.warn {
      background: rgba(252, 211, 77, 0.1);
      color: var(--warn);
    }
    .banner.err {
      background: rgba(241, 76, 76, 0.1);
      color: var(--err);
    }
    .banner .btn {
      margin-left: auto;
    }
    .body {
      grid-row: 3;
      display: grid;
      grid-template-columns: 52px 1fr;
      min-height: 0;
    }
    nsb-statusbar {
      grid-row: 4;
    }
    main.fill {
      display: flex;
      place-items: initial;
    }
    main > nsb-workspace[hidden] {
      display: none;
    }
    main {
      min-width: 0;
      min-height: 0;
      display: grid;
      place-items: center;
      color: var(--text);
    }
    main h2 {
      margin: 0 0 6px;
      font-size: 15px;
      font-weight: 600;
      color: var(--text-subtle);
      text-align: center;
    }
    main p {
      margin: 0;
      color: var(--text-muted);
      font-size: 12.5px;
      text-align: center;
    }
    .scrim {
      position: absolute;
      inset: 38px 0 24px 0;
      z-index: 30;
      display: flex;
      justify-content: center;
      align-items: flex-start;
      padding-top: 70px;
      background: var(--scrim);
      backdrop-filter: blur(2px);
      -webkit-backdrop-filter: blur(2px);
    }
    .scrim.sheet {
      overflow: auto;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("focus", this.onFocusChange);
    window.addEventListener("blur", this.onFocusChange);
    window.addEventListener("keydown", this.onKey);
    document.addEventListener("visibilitychange", this.onFocusChange);
    void this.subscribe();
    void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocusChange);
    window.removeEventListener("blur", this.onFocusChange);
    window.removeEventListener("keydown", this.onKey);
    document.removeEventListener("visibilitychange", this.onFocusChange);
    for (const un of this.unlisten) un();
    this.unlisten = [];
  }

  private async subscribe(): Promise<void> {
    const unlisteners = await Promise.all([
      onRuntime((u) => this.applyRuntimeUpdate(u)),
      onSandboxes((patch) => (this.sandboxes = applyPatch(this.sandboxes, patch))),
      onMetrics((m) => (this.metrics = { ...this.metrics, [m.name]: m }))
    ]);
    if (this.isConnected) this.unlisten = unlisteners;
    else for (const un of unlisteners) un();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("view")) {
      this.reportVisibility();
      // The table that owned the metrics subscription is gone.
      if (changed.get("view") === "sandboxes") this.subscribeMetrics([]);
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
      this.sandboxes = await sandboxesList();
      this.sandboxesError = null;
    } catch (err) {
      this.sandboxesError = toApiError(err);
    }
  }

  /** Fetch the bootstrap (ensures the runtime helper). */
  async load(): Promise<void> {
    try {
      this.bootstrap = await appBootstrap();
      this.error = null;
      void this.loadSandboxes();
      void this.loadRecent();
    } catch (err) {
      this.error = toApiError(err);
    }
  }

  /** (Re)read `recent.json`. */
  async loadRecent(): Promise<void> {
    try {
      this.recentEntries = await recentProjects();
    } catch (err) {
      console.warn(`nanosb: could not read recent projects: ${toApiError(err).message}`);
      return;
    }
    this.recentProjects = recentList(this.recentEntries, Date.now());
    // Branch counts are extra detail: a project that is gone or not git
    // simply shows none.
    const counts = new Map<string, number>();
    await Promise.all(
      this.recentEntries.slice(0, RECENT_SHOWN).map(async (e) => {
        try {
          counts.set(e.path, (await projectBranches(e.path)).length);
        } catch (err) {
          console.info(`nanosb: no branch count for ${e.path}: ${toApiError(err).message}`);
        }
      })
    );
    this.recentProjects = recentList(this.recentEntries, Date.now(), counts);
  }

  // ── New agent sheet & palette ──────────────────────────────────────────

  /** ⌘N New agent, ⌘K palette (any view). */
  private handleKey(e: KeyboardEvent): void {
    if (!e.metaKey || e.altKey || e.ctrlKey || e.shiftKey) return;
    const key = e.key.toLowerCase();
    if (key === "n") {
      e.preventDefault();
      this.openSheet();
    } else if (key === "k") {
      e.preventDefault();
      this.openPalette("");
    }
  }

  openSheet(prefill: Partial<NewAgentReq> = {}): void {
    this.palette = null;
    const project = prefill.project ?? this.focusProject ?? this.recentEntries[0]?.path ?? null;
    this.sheet = { project, ...prefill };
  }

  openPalette(query: string): void {
    this.sheet = null;
    this.palette = query;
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
        if (isView(a.view)) this.view = a.view;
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

  private onCreated(): void {
    this.sheet = null;
    this.view = "workspace";
    void this.loadRecent();
  }

  private renderOverlay() {
    if (this.sheet !== null) {
      return html`<div class="scrim sheet" @click=${(e: Event) => e.target === e.currentTarget && (this.sheet = null)}>
        <nsb-new-agent
          .initial=${this.sheet}
          .recent=${this.recentEntries}
          @nsb-close=${() => (this.sheet = null)}
          @nsb-created=${() => this.onCreated()}
        ></nsb-new-agent>
      </div>`;
    }
    if (this.palette !== null) {
      return html`<div class="scrim" @click=${(e: Event) => e.target === e.currentTarget && (this.palette = null)}>
        <nsb-palette
          .query=${this.palette}
          .sandboxes=${this.sandboxes}
          .views=${GO_TO_VIEWS}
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

  private renderBanner() {
    if (this.error?.code === "RuntimeIncompatible") {
      return html`<div class="banner warn" role="alert">${incompatibleMessage(null)}</div>`;
    }
    if (this.error) {
      return html`<div class="banner err" role="alert">
        <span>Runtime unavailable: ${this.error.message}</span>
        <button class="btn ghost" @click=${() => void this.load()}>Retry</button>
      </div>`;
    }
    if (this.sandboxesError) {
      return html`<div class="banner err" role="alert">
        <span>Could not load sandboxes: ${this.sandboxesError.message}</span>
        <button class="btn ghost" @click=${() => void this.loadSandboxes()}>Retry</button>
      </div>`;
    }
    if (this.actionError) {
      return html`<div class="banner err" role="alert">
        <span>${this.actionError.message}</span>
        <button class="btn ghost" @click=${() => (this.actionError = null)}>Dismiss</button>
      </div>`;
    }
    const rt = this.bootstrap?.runtime;
    if (rt && !rt.compatible) {
      return html`<div class="banner warn" role="alert">${incompatibleMessage(rt.runtime_version)}</div>`;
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
        branch: row?.branch ?? null
      });
      this.actionError = null;
      this.view = "workspace";
    } catch (err) {
      this.actionError = toApiError(err);
    }
  }

  /** The project switcher's label: the focused pane's project, else the most recent one. */
  private currentProject(): string | null {
    const path = this.focusProject ?? this.recentProjects[0]?.path ?? null;
    return path ? projectName(path) : null;
  }

  private mainClass(): string {
    return this.view === "sandboxes" || this.view === "workspace" || this.view === "volumes" || this.view === "images"
      ? "fill"
      : "";
  }

  /** The non-Workspace view's content (the Workspace itself is in `render`). */
  private renderView() {
    if (this.view === "workspace") return nothing;
    if (this.view === "sandboxes") {
      return html`<nsb-sandboxes
        .rows=${this.sandboxes}
        .metrics=${this.metrics}
        .capabilities=${this.bootstrap?.runtime.capabilities ?? []}
        @nsb-visible-names=${(e: CustomEvent<string[]>) => this.subscribeMetrics(e.detail)}
        @nsb-open-terminal=${(e: CustomEvent<OpenTerminalDetail>) => void this.openTerminal(e.detail.name)}
      ></nsb-sandboxes>`;
    }
    if (this.view === "images") {
      return html`<nsb-images .capabilities=${this.bootstrap?.runtime.capabilities ?? []}></nsb-images>`;
    }
    if (this.view === "volumes") {
      return html`<nsb-volumes .capabilities=${this.bootstrap?.runtime.capabilities ?? []}></nsb-volumes>`;
    }
    const item = [...RAIL_ITEMS, SETTINGS_ITEM].find((i) => i.key === this.view);
    const title = item ? item.title : "";
    return html`<div><h2>${title}</h2><p>${COMING[this.view] ?? "Nothing to show yet."}</p></div>`;
  }

  render() {
    return html`
      <header class="titlebar" data-tauri-drag-region>
        <div class="left" data-tauri-drag-region>
          <div class="lights" data-tauri-drag-region aria-hidden="true">
            ${this.drawLights ? html`<i></i><i></i><i></i>` : nothing}
          </div>
          <button class="proj soon" disabled title=${SOON.project}>
            ◇ <b>${this.currentProject() ?? "No project"}</b> ▾
          </button>
        </div>
        <button class="search" title="Command palette (⌘K)" @click=${() => this.openPalette("")}>
          ⌕ Search sandboxes, run /commands… <span class="kbd">⌘K</span>
        </button>
        <div class="right" data-tauri-drag-region>
          <button class="btn primary" title="New agent (⌘N)" @click=${() => this.openSheet()}>＋ New agent</button>
        </div>
      </header>
      ${this.renderBanner()}
      <div class="body">
        <nsb-rail
          .active=${this.view}
          .badge=${this.bootstrap ? runningCount(this.sandboxes) : null}
          @nsb-navigate=${(e: CustomEvent<ViewKey>) => (this.view = e.detail)}
        ></nsb-rail>
        <main class=${this.mainClass()}>
          <!-- Always rendered, only hidden on other views, so panes (their
               terminals and agents) keep running across view switches. -->
          <nsb-workspace
            ?hidden=${this.view !== "workspace"}
            .active=${this.view === "workspace"}
            .runtime=${this.bootstrap?.runtime ?? null}
            .recentProjects=${this.recentProjects}
            .sandboxes=${this.sandboxes}
            @nsb-navigate=${(e: CustomEvent<ViewKey>) => (this.view = e.detail)}
            @nsb-focus-project=${(e: CustomEvent<string | null>) => (this.focusProject = e.detail)}
            @nsb-open-palette=${(e: CustomEvent<string>) => this.openPalette(e.detail)}
            @nsb-new-agent=${(e: CustomEvent<Partial<NewAgentReq>>) => this.openSheet(e.detail)}
          ></nsb-workspace>
          ${this.renderView()}
        </main>
      </div>
      <nsb-statusbar
        .bootstrap=${this.bootstrap}
        .error=${this.error}
        .running=${this.bootstrap ? runningCount(this.sandboxes) : null}
        .starting=${startingCount(this.sandboxes)}
      ></nsb-statusbar>
      ${this.renderOverlay()}
    `;
  }
}

customElements.define("nsb-shell", NsbShell);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-shell": NsbShell;
  }
}
