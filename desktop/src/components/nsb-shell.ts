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
import { majorMinor } from "../format";
import { RAIL_ITEMS, SETTINGS_ITEM, type ViewKey } from "./nsb-rail";
import "./nsb-rail";
import "./nsb-statusbar";
import "./nsb-sandboxes";
import "./nsb-workspace";
import type { OpenTerminalDetail } from "./nsb-sandbox-drawer";
import { NEW_AGENT_SOON, type RecentProject } from "./nsb-first-run";

/** Banner text for a helper outside protocol 1.x (version unknown → omitted). */
export function incompatibleMessage(runtimeVersion: string | null): string {
  const which = runtimeVersion ? `Runtime ${majorMinor(runtimeVersion)}` : "The running runtime";
  return `${which} is incompatible with this app (needs protocol 1.x). Update Nanosandbox.`;
}

/** What the not-yet-built views say, and which task delivers them. */
const COMING: Partial<Record<ViewKey, string>> = {
  images: "Images arrive in Task 11.",
  volumes: "Volumes arrive in Task 10.",
  secrets: "Secrets arrive in Task 10."
};

/** Tooltips of sketch controls whose behaviour a later task delivers. */
export const SOON = {
  newAgent: NEW_AGENT_SOON,
  palette: "The ⌘K command palette arrives in Task 9",
  project: "Switching projects arrives with New agent (Task 9)"
} as const;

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
    focusProject: { state: true },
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
  /** Recent projects for the empty Workspace (none until Task 9 records them). */
  recentProjects: RecentProject[] = [];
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
  private readonly onFocusChange = () => {
    this.focused = document.hasFocus() && document.visibilityState !== "hidden";
    this.reportVisibility();
  };

  static styles = css`
    ${boxSizing}
    :host {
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
    .search {
      margin-left: auto;
      margin-right: auto;
      width: 380px;
      min-width: 0;
      display: flex;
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
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("focus", this.onFocusChange);
    window.addEventListener("blur", this.onFocusChange);
    document.addEventListener("visibilitychange", this.onFocusChange);
    void this.subscribe();
    void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocusChange);
    window.removeEventListener("blur", this.onFocusChange);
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
    } catch (err) {
      this.error = toApiError(err);
    }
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
    return this.view === "sandboxes" || this.view === "workspace" ? "fill" : "";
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
    const item = [...RAIL_ITEMS, SETTINGS_ITEM].find((i) => i.key === this.view);
    const title = item ? item.title : "";
    return html`<div><h2>${title}</h2><p>${COMING[this.view] ?? "Nothing to show yet."}</p></div>`;
  }

  render() {
    return html`
      <header class="titlebar" data-tauri-drag-region>
        <div class="lights" data-tauri-drag-region aria-hidden="true">
          ${this.drawLights ? html`<i></i><i></i><i></i>` : nothing}
        </div>
        <button class="proj soon" disabled title=${SOON.project}>
          ◇ <b>${this.currentProject() ?? "No project"}</b> ▾
        </button>
        <div class="search" role="search" aria-disabled="true" title=${SOON.palette} data-tauri-drag-region>
          ⌕ Search sandboxes, run /commands… <span class="kbd">⌘K</span>
        </div>
        <button class="btn primary soon" disabled title=${SOON.newAgent}>＋ New agent</button>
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
    `;
  }
}

customElements.define("nsb-shell", NsbShell);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-shell": NsbShell;
  }
}
