import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { repeat } from "lit/directives/repeat.js";
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { CommandOutcome } from "../ipc/bindings/CommandOutcome";
import type { Pane } from "../ipc/bindings/Pane";
import type { RuntimeStatus } from "../ipc/bindings/RuntimeStatus";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { WorkspaceSnapshot } from "../ipc/bindings/WorkspaceSnapshot";
import {
  commandRun,
  onNotice,
  onWorkspace,
  paneFocus,
  paneHide,
  paneKill,
  paneZoom,
  startupNotices,
  toApiError,
  workspaceSnapshot
} from "../ipc/client";
import { gridLayout } from "../grid";
import { EMPTY_SNAPSHOT, shownPanes, workspaceKey } from "../workspace";
import { isTheme, themeSet } from "../theme";
import type { NsbPane, PaneActionDetail } from "./nsb-pane";
import type { RecentProject } from "./nsb-first-run";
import type { ViewKey } from "./nsb-rail";
import type { ShowDetail } from "./nsb-ws-drawer";
import type { BarAction } from "./nsb-ws-bar";
import "./nsb-pane";
import "./nsb-first-run";
import "./nsb-ws-bar";
import "./nsb-ws-drawer";

export { EMPTY_SNAPSHOT, shownPanes, workspaceKey, type WorkspaceKey } from "../workspace";

interface Output {
  text: string;
  error: boolean;
}

/**
 * The Workspace (sketch screen 1): toolbar, the auto-tiling pane grid, the
 * footer slash-command input, and the right drawer (`nsb-ws-drawer`). With no
 * panes it shows the empty state (sketch screen 6, `nsb-first-run`). Fires
 * `nsb-navigate` (detail: ViewKey) and `nsb-focus-project` (detail: the
 * focused pane's project path or null).
 *
 * Panes are never re-parented and stay mounted while hidden, zoomed out or
 * while another view shows (the shell hides this element with CSS), so their
 * terminals keep running. Only a kill removes one.
 */
export class NsbWorkspace extends LitElement {
  static properties = {
    snapshot: { attribute: false },
    active: { type: Boolean },
    runtime: { attribute: false },
    recentProjects: { attribute: false },
    sandboxes: { attribute: false },
    drawer: { state: true },
    output: { state: true },
    confirmKill: { state: true }
  };

  snapshot: WorkspaceSnapshot = EMPTY_SNAPSHOT;
  /** Whether the Workspace view is the one showing (keyboard shortcuts). */
  active = true;
  drawer = true;
  output: Output | null = null;
  confirmKill: { id: number; label: string } | null = null;
  /** The connected runtime, for the empty state's capability check. */
  runtime: RuntimeStatus | null = null;
  recentProjects: RecentProject[] = [];
  /** Every sandbox (from the shell), for the drawer's uptime. */
  sandboxes: SandboxRow[] = [];

  private history: string[] = [];
  private historyAt = 0;
  private unlisten: UnlistenFn | null = null;
  private unlistenNotice: UnlistenFn | null = null;
  /** Notices already shown (the live event and the startup list can overlap). */
  private readonly notices = new Set<string>();
  private reportedProject: string | null | undefined = undefined;
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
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
      cursor: pointer;
      white-space: nowrap;
    }
    .btn:disabled {
      opacity: 0.5;
      cursor: default;
    }
    .btn.danger {
      background: var(--err);
      border-color: var(--err);
      color: #fff;
    }
    .ws {
      flex: 1;
      min-height: 0;
      display: grid;
      grid-template-columns: 1fr 240px;
    }
    .ws.nodrawer {
      grid-template-columns: 1fr;
    }
    .col {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
    }
    .grid {
      flex: 1;
      display: grid;
      gap: 6px;
      padding: 6px;
      min-height: 0;
    }
    .grid > nsb-pane[hidden] {
      display: none;
    }
    .out {
      margin: 0 6px 6px;
      max-height: 40%;
      overflow: auto;
      border: 1px solid var(--border);
      border-radius: 8px;
      background: var(--bg-surface);
      position: relative;
    }
    .out pre {
      margin: 0;
      padding: 8px 30px 8px 10px;
      font: 11.5px/1.45 var(--mono);
      color: var(--text-subtle);
      white-space: pre-wrap;
    }
    .out.error pre {
      color: var(--err);
    }
    .out button {
      position: absolute;
      top: 4px;
      right: 6px;
      border: 0;
      background: transparent;
      color: var(--text-muted);
      cursor: pointer;
    }
    .input {
      margin: 0 6px 6px;
      display: flex;
      align-items: center;
      gap: 8px;
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 7px 10px;
      background: var(--bg-input);
      color: var(--text-muted);
      font: 12px var(--mono);
    }
    .input .kbd {
      font: 11px var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: 4px;
      color: var(--text-muted);
    }
    .input .t {
      color: var(--accent);
    }
    .input input {
      flex: 1;
      min-width: 0;
      border: 0;
      outline: 0;
      padding: 0;
      background: transparent;
      color: inherit;
      font: inherit;
      caret-color: var(--text);
    }
    .input input::placeholder {
      color: var(--text-muted);
    }
    .scrim {
      position: fixed;
      inset: 0;
      z-index: 20;
      display: grid;
      place-items: center;
      background: var(--scrim);
    }
    .dialog {
      width: min(420px, 90vw);
      padding: 16px;
      border: 1px solid var(--border);
      border-radius: 10px;
      background: var(--bg-elevated);
      color: var(--text);
    }
    .dialog h3 {
      margin: 0 0 8px;
      font-size: 14px;
    }
    .dialog p {
      margin: 0 0 14px;
      font-size: 12.5px;
      color: var(--text-subtle);
    }
    .dialog .row {
      display: flex;
      justify-content: flex-end;
      gap: 8px;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey, true);
    void this.subscribe();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey, true);
    this.unlisten?.();
    this.unlisten = null;
    this.unlistenNotice?.();
    this.unlistenNotice = null;
  }

  private async subscribe(): Promise<void> {
    const unlisten = await onWorkspace((snap) => (this.snapshot = snap));
    if (!this.isConnected) {
      unlisten();
      return;
    }
    this.unlisten = unlisten;
    try {
      this.snapshot = await workspaceSnapshot();
    } catch (err) {
      this.show(`Could not load the workspace: ${toApiError(err).message}`, true);
    }
    await this.subscribeNotices();
  }

  /** Background notices: live ones, then any raised before this page loaded. */
  private async subscribeNotices(): Promise<void> {
    const unlisten = await onNotice((text) => this.notice(text));
    if (!this.isConnected) {
      unlisten();
      return;
    }
    this.unlistenNotice = unlisten;
    try {
      for (const text of await startupNotices()) this.notice(text);
    } catch (err) {
      console.warn(`nanosb: could not read startup notices: ${toApiError(err).message}`);
    }
  }

  private notice(text: string): void {
    if (this.notices.has(text)) return;
    this.notices.add(text);
    this.show(text);
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (!changed.has("snapshot")) return;
    const project = this.focusedPane()?.project ?? null;
    if (project !== this.reportedProject) {
      this.reportedProject = project;
      this.dispatchEvent(new CustomEvent<string | null>("nsb-focus-project", { detail: project, bubbles: true, composed: true }));
    }
  }

  private pane(id: number): NsbPane | null {
    return this.renderRoot.querySelector<NsbPane>(`nsb-pane[data-id="${id}"]`);
  }

  private focusedPane(): Pane | null {
    const id = this.snapshot.focused;
    return id === null ? null : (this.snapshot.panes.find((p) => p.id === id) ?? null);
  }

  private show(text: string, error = false): void {
    this.output = { text, error };
  }

  private report(what: string, err: unknown): void {
    this.show(`${what}: ${toApiError(err).message}`, true);
  }

  // ── keyboard ────────────────────────────────────────────────────────────

  private handleKey(e: KeyboardEvent): void {
    if (!this.active) return;
    const key = workspaceKey(e);
    if (!key) return;
    e.preventDefault();
    e.stopPropagation();
    const focused = this.snapshot.focused;
    switch (key.kind) {
      case "focus": {
        // The empty state's "Browse sandboxes ⌘2".
        if (this.snapshot.panes.length === 0 && key.index === 1) {
          this.navigate("sandboxes");
          return;
        }
        const pane = shownPanes({ ...this.snapshot, zoomed: null })[key.index];
        if (pane) void this.focusPane(pane.id, true);
        return;
      }
      case "zoom":
        if (focused !== null) paneZoom(focused).catch((err: unknown) => this.report("Zoom failed", err));
        return;
      case "hide":
        if (focused !== null) paneHide(focused).catch((err: unknown) => this.report("Hide failed", err));
        return;
      case "kill":
        if (focused !== null) this.askKill(focused);
        return;
      case "palette":
        this.focusInput();
        return;
    }
  }

  private navigate(view: ViewKey): void {
    this.dispatchEvent(new CustomEvent<ViewKey>("nsb-navigate", { detail: view, bubbles: true, composed: true }));
  }

  /** Put the cursor in the footer slash input (⌘K until the palette lands). */
  focusInput(prefill?: string): void {
    const input = this.renderRoot.querySelector<HTMLInputElement>(".input input");
    if (!input) return;
    if (prefill !== undefined) input.value = prefill;
    input.focus();
  }

  private async focusPane(id: number, terminal: boolean): Promise<void> {
    try {
      await paneFocus(id);
      if (terminal) this.pane(id)?.focusTerminal();
    } catch (err) {
      this.report("Focus failed", err);
    }
  }

  // ── pane actions ────────────────────────────────────────────────────────

  private onPaneAction(d: PaneActionDetail): void {
    switch (d.action) {
      case "focus":
        void this.focusPane(d.id, false);
        return;
      case "zoom":
        paneZoom(d.id).catch((err: unknown) => this.report("Zoom failed", err));
        return;
      case "hide":
        paneHide(d.id).catch((err: unknown) => this.report("Hide failed", err));
        return;
      case "kill":
        this.askKill(d.id);
        return;
    }
  }

  private onBar(a: BarAction): void {
    switch (a.kind) {
      case "zoom":
        paneZoom(a.id).catch((err: unknown) => this.report("Zoom failed", err));
        return;
      case "drawer":
        this.drawer = !this.drawer;
        return;
      case "show":
        void this.focusPane(a.id, true);
        return;
    }
  }

  private askKill(id: number, label?: string): void {
    const pane = this.snapshot.panes.find((p) => p.id === id);
    this.confirmKill = { id, label: label ?? pane?.display_name ?? pane?.agent ?? pane?.sandbox ?? String(id) };
  }

  private async kill(id: number): Promise<void> {
    this.confirmKill = null;
    try {
      const res = await paneKill(id);
      this.show(res.message, res.teardown.kind === "Failed");
    } catch (err) {
      this.report("Kill failed", err);
    }
  }

  // ── footer ──────────────────────────────────────────────────────────────

  private onInputKey(e: KeyboardEvent): void {
    const input = e.target as HTMLInputElement;
    if (e.key === "Enter") {
      const line = input.value.trim();
      if (!line) return;
      input.value = "";
      this.history.push(line);
      this.historyAt = this.history.length;
      void this.run(line);
    } else if (e.key === "ArrowUp" && this.historyAt > 0) {
      this.historyAt--;
      input.value = this.history[this.historyAt] ?? "";
      e.preventDefault();
    } else if (e.key === "ArrowDown" && this.historyAt < this.history.length) {
      this.historyAt++;
      input.value = this.history[this.historyAt] ?? "";
      e.preventDefault();
    } else if (e.key === "Escape") {
      this.output = null;
    }
  }

  /** Run a footer line through `command_run` and act on the outcome. */
  async run(line: string): Promise<void> {
    let outcome: CommandOutcome;
    try {
      outcome = await commandRun(line);
    } catch (err) {
      this.report(line.split(/\s/)[0] ?? line, err);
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
        this.askKill(o.pane_id, o.label);
        return;
      case "Copy":
        try {
          await this.pane(o.pane_id)?.copy();
          this.show("Copied the pane's output to the clipboard.");
        } catch (err) {
          this.report("Copy failed", err);
        }
        return;
      case "Reconnect":
        await this.pane(o.pane_id)?.reconnect();
        return;
      case "Theme":
        if (isTheme(o.theme)) {
          themeSet(o.theme);
          this.show(`Theme: ${o.theme}`);
        }
        return;
      case "ToggleDrawer":
        this.drawer = !this.drawer;
        return;
      case "ClearHistory":
        this.history = [];
        this.historyAt = 0;
        this.show("Command history cleared.");
        return;
      case "Input":
        this.pane(o.pane_id)?.sendText(o.text);
        return;
      case "Invalid":
        this.show(o.message, true);
        return;
      case "Unsupported":
        this.show(`Not available in the desktop app: ${o.reason}`, true);
        return;
    }
  }

  // ── drawer ──────────────────────────────────────────────────────────────

  private renderDrawer() {
    if (!this.drawer) return nothing;
    const pane = this.focusedPane();
    return html`<nsb-ws-drawer
      .pane=${pane}
      .row=${pane ? (this.sandboxes.find((r) => r.name === pane.sandbox) ?? null) : null}
      @nsb-show=${(e: CustomEvent<ShowDetail>) => this.show(e.detail.text, e.detail.error)}
    ></nsb-ws-drawer>`;
  }

  // ── render ──────────────────────────────────────────────────────────────

  private renderGrid() {
    const snap = this.snapshot;
    const shown = shownPanes(snap);
    const layout = gridLayout(shown.length, snap.rows, snap.cols);
    const place = new Map(shown.map((p, i) => [p.id, layout.cells[i]]));
    const gridStyle = `grid-template-columns: repeat(${layout.tracks}, minmax(0, 1fr)); grid-template-rows: repeat(${layout.rows}, minmax(0, 1fr));`;
    return html`<div class="grid" style=${gridStyle} @nsb-pane-action=${(e: CustomEvent<PaneActionDetail>) => this.onPaneAction(e.detail)}>
      ${repeat(
        snap.panes,
        (p) => p.id,
        (p) => {
          const cell = place.get(p.id);
          const style = cell ? `grid-row: ${cell.row}; grid-column: ${cell.col} / span ${cell.span};` : "";
          return html`<nsb-pane
            data-id=${p.id}
            .pane=${p}
            ?focused=${p.id === snap.focused}
            ?zoomed=${p.id === snap.zoomed}
            ?hidden=${!cell}
            style=${style}
          ></nsb-pane>`;
        }
      )}
    </div>`;
  }

  private renderConfirm() {
    const c = this.confirmKill;
    if (!c) return nothing;
    return html`<div class="scrim" @click=${(e: Event) => e.target === e.currentTarget && (this.confirmKill = null)}>
      <div class="dialog" role="alertdialog" aria-labelledby="kill-title">
        <h3 id="kill-title">Kill ${c.label}?</h3>
        <p>
          The sandbox is stopped and its pane removed. Work in its project clone is committed and fetched back to the
          project before the clone is deleted.
        </p>
        <div class="row">
          <button class="btn" @click=${() => (this.confirmKill = null)}>Cancel</button>
          <button class="btn danger" @click=${() => void this.kill(c.id)}>Kill</button>
        </div>
      </div>
    </div>`;
  }

  private renderOutput() {
    if (!this.output) return nothing;
    return html`<div class="out ${this.output.error ? "error" : ""}" role="status">
      <pre>${this.output.text}</pre>
      <button aria-label="Dismiss" @click=${() => (this.output = null)}>✕</button>
    </div>`;
  }

  render() {
    if (this.snapshot.panes.length === 0) {
      // Sketch screen 6: the empty state fills the view (no toolbar, drawer or footer).
      return html`<nsb-first-run .runtime=${this.runtime} .recent=${this.recentProjects}></nsb-first-run>
        ${this.renderOutput()}`;
    }
    return html`
      <nsb-ws-bar
        .snapshot=${this.snapshot}
        .drawer=${this.drawer}
        @nsb-bar=${(e: CustomEvent<BarAction>) => this.onBar(e.detail)}
      ></nsb-ws-bar>
      <div class="ws ${this.drawer ? "" : "nodrawer"}">
        <div class="col">
          ${this.renderGrid()} ${this.renderOutput()}
          <label class="input">
            <span class="t">›</span>
            <input
              aria-label="Command"
              placeholder="Type /help, a /command, or text for the focused pane"
              spellcheck="false"
              autocomplete="off"
              @keydown=${(e: KeyboardEvent) => this.onInputKey(e)}
            />
            <span class="kbd">↵</span>
          </label>
        </div>
        ${this.renderDrawer()}
      </div>
      ${this.renderConfirm()}
    `;
  }
}

customElements.define("nsb-workspace", NsbWorkspace);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-workspace": NsbWorkspace;
  }
}
