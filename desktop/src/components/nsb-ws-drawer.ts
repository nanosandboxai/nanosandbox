import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { McpServer } from "../ipc/bindings/McpServer";
import type { Pane } from "../ipc/bindings/Pane";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { paneChangedFiles, paneDiff, paneEnvList, paneMcp, toApiError } from "../ipc/client";
import { duration } from "../format";
import { shortId } from "../panes";

/** Detail of `nsb-show`: text for the workspace's output area. */
export interface ShowDetail {
  text: string;
  error: boolean;
}

/** Tooltip of the drawer's Upload… button until uploads exist. */
export const UPLOAD_SOON = "Uploading files arrives with the sandbox drawer's Files tab (Task 10)";

/**
 * The Workspace's 240 px right drawer (sketch `.side`): the focused pane's
 * facts, its changed files (`git status` of the project clone), View diff /
 * Upload… / Env, and the MCP servers from `sandbox.yml`. Fires `nsb-show`
 * (detail: ShowDetail) with diff/env output and failures.
 */
export class NsbWsDrawer extends LitElement {
  static properties = {
    pane: { attribute: false },
    row: { attribute: false },
    now: { type: Number },
    files: { state: true },
    filesError: { state: true },
    mcp: { state: true }
  };

  pane: Pane | null = null;
  /** The pane's sandbox in the Sandboxes list, if known (uptime). */
  row: SandboxRow | null = null;
  now = Date.now();
  files: ChangedFile[] = [];
  filesError: string | null = null;
  mcp: McpServer[] = [];

  private loadedFor: number | null = null;

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      flex-direction: column;
      gap: 14px;
      min-height: 0;
      padding: 12px;
      overflow: auto;
      border-left: 1px solid var(--border-subtle);
    }
    h4 {
      display: flex;
      align-items: center;
      gap: 6px;
      margin: 0 0 6px;
      font-size: 11px;
      text-transform: uppercase;
      letter-spacing: 0.06em;
      color: var(--text-muted);
      font-weight: 600;
    }
    h4 .refresh {
      margin-left: auto;
      border: 0;
      padding: 0;
      background: transparent;
      color: var(--text-muted);
      font: 12px var(--sans);
      cursor: pointer;
    }
    h4 .refresh:hover {
      color: var(--text);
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
      white-space: nowrap;
    }
    .files .path {
      overflow: hidden;
    }
    .files .M,
    .files .R {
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
      margin: 0;
      font-size: 12px;
      color: var(--text-muted);
    }
    .actions {
      display: flex;
      gap: 6px;
      flex-wrap: wrap;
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
    .btn:disabled {
      cursor: default;
    }
    .ok {
      color: var(--ok);
    }
  `;

  protected updated(): void {
    const id = this.pane?.id ?? null;
    if (id !== this.loadedFor) {
      this.loadedFor = id;
      void this.load();
    }
  }

  /** (Re)load the focused pane's changed files and MCP servers. */
  async load(): Promise<void> {
    const pane = this.pane;
    this.files = [];
    this.filesError = null;
    this.mcp = [];
    if (!pane) return;
    const id = pane.id;
    try {
      const files = await paneChangedFiles(id);
      if (this.pane?.id === id) this.files = files;
    } catch (err) {
      if (this.pane?.id === id) this.filesError = toApiError(err).message;
    }
    if (!pane.project) return;
    try {
      const mcp = await paneMcp(id);
      if (this.pane?.id === id) this.mcp = mcp;
    } catch (err) {
      // No sandbox.yml (or no entry for this sandbox) is normal: show none.
      console.info(`nanosb: no MCP servers for pane ${id}: ${toApiError(err).message}`);
    }
  }

  private show(text: string, error = false): void {
    this.dispatchEvent(new CustomEvent<ShowDetail>("nsb-show", { detail: { text, error }, bubbles: true, composed: true }));
  }

  private async viewDiff(id: number): Promise<void> {
    try {
      this.show(await paneDiff(id));
    } catch (err) {
      this.show(`Diff failed: ${toApiError(err).message}`, true);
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
      this.show(`Env failed: ${toApiError(err).message}`, true);
    }
  }

  private uptime(): string {
    const row = this.row;
    if (!row || row.started_at_ms === null || (row.state !== "running" && row.state !== "starting")) return "—";
    return duration(this.now - row.started_at_ms);
  }

  private renderFiles() {
    if (this.filesError) return html`<p class="note">${this.filesError}</p>`;
    if (this.files.length === 0) return html`<p class="note">No changes.</p>`;
    return this.files.map(
      (f) => html`<div><span class=${f.status}>${f.status}</span><span class="path" title=${f.path}>${f.path}</span></div>`
    );
  }

  render() {
    const pane = this.pane;
    if (!pane) return html`<p class="note">Focus a pane to see its sandbox.</p>`;
    return html`
      <div>
        <h4>${pane.agent ?? pane.sandbox} · ${shortId(pane)}</h4>
        <div class="kv">
          <span>project</span><span title=${pane.project ?? ""}>${pane.project?.split("/").pop() ?? "—"}</span>
          <span>branch</span><span>${pane.branch ?? "—"}</span>
          <span>model</span><span>${pane.model ?? "—"}</span>
          ${pane.mode === "Headless" ? html`<span>mode</span><span>headless</span>` : nothing}
          <span>uptime</span><span>${this.uptime()}</span>
        </div>
      </div>
      <div class="files">
        <h4>
          Changed files · ${this.files.length}
          <button class="refresh" title="Refresh changed files" aria-label="Refresh changed files" @click=${() => void this.load()}>↻</button>
        </h4>
        ${this.renderFiles()}
      </div>
      <div class="actions">
        <button class="btn" @click=${() => void this.viewDiff(pane.id)}>View diff</button>
        <button class="btn" disabled title=${UPLOAD_SOON}>Upload…</button>
        <button class="btn" @click=${() => void this.viewEnv(pane.id)}>Env</button>
      </div>
      <div>
        <h4>MCP · ${this.mcp.length}</h4>
        ${this.mcp.length === 0
          ? html`<p class="note">None in sandbox.yml.</p>`
          : html`<div class="kv">
              ${this.mcp.map(
                (s) => html`<span>${s.name}</span><span class=${s.enabled ? "ok" : "note"}>${s.enabled ? "enabled" : "disabled"}</span>`
              )}
            </div>`}
      </div>
    `;
  }
}

customElements.define("nsb-ws-drawer", NsbWsDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-drawer": NsbWsDrawer;
  }
}
