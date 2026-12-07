import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { CommandOutcome } from "../ipc/bindings/CommandOutcome";
import type { McpServer } from "../ipc/bindings/McpServer";
import type { Pane } from "../ipc/bindings/Pane";
import type { WorkspaceSnapshot } from "../ipc/bindings/WorkspaceSnapshot";
import {
  commandRun,
  onNotice,
  onWorkspace,
  paneChangedFiles,
  paneDiff,
  paneEnvList,
  paneFocus,
  paneHide,
  paneKill,
  paneMcp,
  paneZoom,
  startupNotices,
  toApiError,
  workspaceSnapshot
} from "../ipc/client";
import { gridLayout } from "../grid";
import { isTheme, themeSet } from "../theme";
import type { NsbPane, PaneActionDetail } from "./nsb-pane";
import "./nsb-pane";

export const EMPTY_SNAPSHOT: WorkspaceSnapshot = { panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0 };

/** Panes the grid shows, in order: the zoomed one alone, else every non-hidden pane. */
export function shownPanes(snap: WorkspaceSnapshot): Pane[] {
  if (snap.zoomed !== null) return snap.panes.filter((p) => p.id === snap.zoomed);
  return snap.panes.filter((p) => !snap.hidden.includes(p.id));
}

/** A keyboard shortcut the workspace handles, or null. */
export type WorkspaceKey =
  | { kind: "focus"; index: number }
  | { kind: "zoom" }
  | { kind: "hide" }
  | { kind: "kill" }
  | { kind: "palette" };

/** ⌘1–9 focus, ⌘⏎ zoom, ⌘W hide, ⌘⇧K kill, ⌘K palette. */
export function workspaceKey(e: Pick<KeyboardEvent, "metaKey" | "shiftKey" | "altKey" | "ctrlKey" | "key">): WorkspaceKey | null {
  if (!e.metaKey || e.altKey || e.ctrlKey) return null;
  const key = e.key.toLowerCase();
  if (!e.shiftKey && /^[1-9]$/.test(key)) return { kind: "focus", index: Number(key) - 1 };
  if (!e.shiftKey && key === "enter") return { kind: "zoom" };
  if (!e.shiftKey && key === "w") return { kind: "hide" };
  if (e.shiftKey && key === "k") return { kind: "kill" };
  if (!e.shiftKey && key === "k") return { kind: "palette" };
  return null;
}

interface Output {
  text: string;
  error: boolean;
}

/**
 * The Workspace (sketch screen 1): the auto-tiling pane grid, the footer
 * slash-command input, and the right drawer with the focused pane's facts,
 * changed files, diff/env actions and MCP servers.
 *
 * Panes are never re-parented and stay mounted while hidden, zoomed out or
 * while another view shows (the shell hides this element with CSS), so their
 * terminals keep running. Only a kill removes one.
 */
export class NsbWorkspace extends LitElement {
  static properties = {
    snapshot: { attribute: false },
    active: { type: Boolean },
    drawer: { state: true },
    output: { state: true },
    confirmKill: { state: true },
    files: { state: true },
    filesError: { state: true },
    mcp: { state: true },
    showHidden: { state: true }
  };

  snapshot: WorkspaceSnapshot = EMPTY_SNAPSHOT;
  /** Whether the Workspace view is the one showing (keyboard shortcuts). */
  active = true;
  drawer = true;
  output: Output | null = null;
  confirmKill: { id: number; label: string } | null = null;
  files: ChangedFile[] = [];
  filesError: string | null = null;
  mcp: McpServer[] = [];
  showHidden = false;

  private history: string[] = [];
  private historyAt = 0;
  private unlisten: UnlistenFn | null = null;
  private unlistenNotice: UnlistenFn | null = null;
  /** Notices already shown (the live event and the startup list can overlap). */
  private readonly notices = new Set<string>();
  private drawerFor: number | null = null;
  private readonly onKey = (e: KeyboardEvent) => this.handleKey(e);

  static styles = css`
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
    }
    .ws-bar {
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 8px 12px;
      border-bottom: 1px solid var(--border-subtle);
      font-size: 12px;
      color: var(--text-muted);
      position: relative;
    }
    .tabs {
      display: flex;
      gap: 2px;
    }
    .tab {
      padding: 4px 10px;
      border-radius: 6px;
      color: var(--text-muted);
      border: 0;
      background: transparent;
      font: 12px var(--sans);
      cursor: pointer;
    }
    .tab.on {
      background: var(--bg-elevated);
      color: var(--text);
    }
    .bar-actions {
      margin-left: auto;
      display: flex;
      gap: 6px;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: transparent;
      color: var(--text);
      border-radius: 6px;
      padding: 4px 10px;
      font: 12px var(--sans);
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
    .hidden-list {
      position: absolute;
      right: 12px;
      top: 38px;
      z-index: 6;
      display: flex;
      flex-direction: column;
      padding: 4px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--bg-elevated);
    }
    .hidden-list button {
      text-align: left;
      border: 0;
      background: transparent;
      color: var(--text);
      padding: 5px 8px;
      font: 12px var(--sans);
      cursor: pointer;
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
    .empty {
      flex: 1;
      display: grid;
      place-items: center;
      text-align: center;
      color: var(--text-muted);
      font-size: 12.5px;
    }
    .empty h2 {
      margin: 0 0 6px;
      font-size: 15px;
      font-weight: 600;
      color: var(--text-subtle);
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
      font: 12px var(--mono);
    }
    .input .t {
      color: var(--accent);
    }
    .input input {
      flex: 1;
      border: 0;
      outline: 0;
      background: transparent;
      color: var(--text);
      font: inherit;
    }
    .side {
      border-left: 1px solid var(--border-subtle);
      padding: 12px;
      overflow: auto;
      display: flex;
      flex-direction: column;
      gap: 14px;
      min-height: 0;
    }
    .side h4 {
      margin: 0 0 6px;
      font-size: 11px;
      text-transform: uppercase;
      letter-spacing: 0.06em;
      color: var(--text-muted);
      font-weight: 600;
    }
    .kv {
      display: grid;
      grid-template-columns: auto 1fr;
      gap: 3px 10px;
      font-size: 12px;
    }
    .kv span {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .kv span:nth-child(odd) {
      color: var(--text-muted);
    }
    .files div {
      font: 11.5px var(--mono);
      display: flex;
      gap: 8px;
      padding: 2px 0;
      color: var(--text-subtle);
    }
    .files .M {
      color: var(--warn);
    }
    .files .A,
    .files .\\? {
      color: var(--ok);
    }
    .files .D {
      color: var(--err);
    }
    .note {
      font-size: 12px;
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
    if (changed.has("snapshot") && this.snapshot.focused !== this.drawerFor) {
      this.drawerFor = this.snapshot.focused;
      void this.loadDrawer();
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

  private async loadDrawer(): Promise<void> {
    const pane = this.focusedPane();
    this.files = [];
    this.filesError = null;
    this.mcp = [];
    if (!pane) return;
    const id = pane.id;
    try {
      const files = await paneChangedFiles(id);
      if (this.snapshot.focused === id) this.files = files;
    } catch (err) {
      if (this.snapshot.focused === id) this.filesError = toApiError(err).message;
    }
    if (!pane.project) return;
    try {
      const mcp = await paneMcp(id);
      if (this.snapshot.focused === id) this.mcp = mcp;
    } catch (err) {
      // No sandbox.yml (or no entry for this sandbox) is normal: show none.
      console.info(`nanosb: no MCP servers for pane ${id}: ${toApiError(err).message}`);
    }
  }

  private async viewDiff(id: number): Promise<void> {
    try {
      this.show(await paneDiff(id));
    } catch (err) {
      this.report("Diff failed", err);
    }
  }

  private async viewEnv(id: number): Promise<void> {
    try {
      const vars = await paneEnvList(id);
      this.show(
        vars.length === 0
          ? "No environment variables set.\nUse /env KEY=VALUE to set one."
          : ["Environment variables:", ...vars.map((v) => `  ${v.key}=${v.masked}`)].join("\n")
      );
    } catch (err) {
      this.report("Env failed", err);
    }
  }

  private renderDrawer() {
    if (!this.drawer) return nothing;
    const pane = this.focusedPane();
    if (!pane) return html`<aside class="side"><p class="note">Focus a pane to see its sandbox.</p></aside>`;
    return html`<aside class="side">
      <div>
        <h4>${pane.agent ?? pane.sandbox} · ${pane.sandbox}</h4>
        <div class="kv">
          <span>project</span><span title=${pane.project ?? ""}>${pane.project?.split("/").pop() ?? "—"}</span>
          <span>branch</span><span>${pane.branch ?? "—"}</span>
          <span>model</span><span>${pane.model ?? "—"}</span>
          <span>mode</span><span>${pane.mode === "Headless" ? "headless" : "interactive"}</span>
        </div>
      </div>
      <div class="files">
        <h4>Changed files · ${this.files.length} <button class="btn" style="padding:0 6px" title="Refresh" @click=${() => void this.loadDrawer()}>↻</button></h4>
        ${this.filesError
          ? html`<p class="note">${this.filesError}</p>`
          : this.files.length === 0
            ? html`<p class="note">No changes.</p>`
            : this.files.map((f) => html`<div><span class=${f.status}>${f.status}</span>${f.path}</div>`)}
      </div>
      <div style="display:flex;gap:6px;flex-wrap:wrap">
        <button class="btn" @click=${() => void this.viewDiff(pane.id)}>View diff</button>
        <button class="btn" disabled title="Arrives with the Sandboxes drawer's Files tab">Upload…</button>
        <button class="btn" @click=${() => void this.viewEnv(pane.id)}>Env</button>
      </div>
      <div>
        <h4>MCP · ${this.mcp.length}</h4>
        ${this.mcp.length === 0
          ? html`<p class="note">None in sandbox.yml.</p>`
          : html`<div class="kv">
              ${this.mcp.map(
                (s) => html`<span>${s.name}</span><span style="color:${s.enabled ? "var(--ok)" : "var(--text-muted)"}"
                    >${s.enabled ? "enabled" : "disabled"}</span
                  >`
              )}
            </div>`}
      </div>
    </aside>`;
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

  private renderBar() {
    const snap = this.snapshot;
    const hidden = snap.panes.filter((p) => snap.hidden.includes(p.id));
    const zoomed = snap.zoomed !== null;
    return html`<div class="ws-bar">
      <div class="tabs">
        <button class="tab ${zoomed ? "" : "on"}" @click=${() => zoomed && snap.zoomed !== null && void paneZoom(snap.zoomed).catch((err: unknown) => this.report("Zoom failed", err))}>Grid</button>
        <button class="tab ${zoomed ? "on" : ""}" ?disabled=${snap.focused === null} @click=${() => !zoomed && snap.focused !== null && void paneZoom(snap.focused).catch((err: unknown) => this.report("Zoom failed", err))}>Zoom</button>
      </div>
      <span class="count">${snap.panes.length} ${snap.panes.length === 1 ? "panel" : "panels"} · ${hidden.length} hidden</span>
      <span class="bar-actions">
        <button class="btn" ?disabled=${hidden.length === 0} @click=${() => (this.showHidden = !this.showHidden)}>Show hidden (${hidden.length})</button>
        <button class="btn" title="Toggle the side drawer (/mcp)" @click=${() => (this.drawer = !this.drawer)}>☰</button>
      </span>
      ${this.showHidden && hidden.length > 0
        ? html`<div class="hidden-list">
            ${hidden.map(
              (p) => html`<button @click=${() => {
                this.showHidden = false;
                void this.focusPane(p.id, true);
              }}>${p.agent ?? p.sandbox} · ${p.sandbox}</button>`
            )}
          </div>`
        : nothing}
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

  render() {
    const empty = this.snapshot.panes.length === 0;
    return html`
      ${this.renderBar()}
      <div class="ws ${this.drawer ? "" : "nodrawer"}">
        <div class="col">
          ${empty
            ? html`<div class="empty">
                <div>
                  <h2>Workspace</h2>
                  <p>No agents yet. Open a terminal from Sandboxes; New agent (⌘N) arrives soon.</p>
                </div>
              </div>`
            : this.renderGrid()}
          ${this.output
            ? html`<div class="out ${this.output.error ? "error" : ""}" role="status">
                <pre>${this.output.text}</pre>
                <button aria-label="Dismiss" @click=${() => (this.output = null)}>✕</button>
              </div>`
            : nothing}
          <label class="input">
            <span class="t">›</span>
            <input
              aria-label="Command"
              placeholder="Type /help, a /command, or text for the focused pane"
              spellcheck="false"
              autocomplete="off"
              @keydown=${(e: KeyboardEvent) => this.onInputKey(e)}
            />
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
