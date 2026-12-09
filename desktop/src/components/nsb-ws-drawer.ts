import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing } from "../styles/shared";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { McpServer } from "../ipc/bindings/McpServer";
import type { Pane } from "../ipc/bindings/Pane";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { UploadProgress } from "../ipc/bindings/UploadProgress";
import { fsUploadWorkspace, onUpload, paneChangedFiles, paneDiff, paneEnvList, paneMcp, toApiError } from "../ipc/client";
import { duration } from "../format";
import { fileSize, percent , uploadBlocked } from "../drawer";
import { shortId } from "../panes";
import { barIcon, barIconStyles, iconButtonStyles } from "./icons";

/** Detail of `nsb-show`: text for the workspace's output area. */
export interface ShowDetail {
  text: string;
  error: boolean;
}

/**
 * Where the drawer's Upload puts files: the TUI's uploads folder. The Rust
 * `commands::ws_upload::UPLOAD_DIR` is the source (it creates the folder
 * first); a test keeps this copy equal to it.
 */
export const WORKSPACE_UPLOAD_DEST = "/home/developer/.uploads";

/**
 * The Workspace's right drawer (sketch `.side`; 340 px, 260-560 by the
 * Workspace's splitter): the focused pane's
 * facts, its changed files (`git status` of the project clone), View diff /
 * Upload / Env, and the MCP servers from `sandbox.yml`. Fires `nsb-show`
 * (detail: ShowDetail) with the diff / env output; upload results and
 * failures are notifications (`notify`). Upload
 * uses the Files tab's upload rules (same plan, size limit and symlink rules)
 * into [`WORKSPACE_UPLOAD_DEST`] of the focused pane's sandbox (created
 * first; a failure to create it is shown), with progress here.
 */
export class NsbWsDrawer extends LitElement {
  static properties = {
    pane: { attribute: false },
    row: { attribute: false },
    capabilities: { attribute: false },
    now: { type: Number },
    files: { state: true },
    filesError: { state: true },
    mcp: { state: true },
    upload: { state: true }
  };

  pane: Pane | null = null;
  /** The pane's sandbox in the Sandboxes list, if known (uptime). */
  row: SandboxRow | null = null;
  /** The runtime's capabilities: Upload needs `fs_write_relay`. */
  capabilities: string[] = [];
  now = Date.now();
  files: ChangedFile[] = [];
  filesError: string | null = null;
  mcp: McpServer[] = [];
  /** The upload this drawer started, while it runs. */
  upload: UploadProgress | null = null;

  private loadedFor: number | null = null;
  private unlistenUpload: UnlistenFn | null = null;
  /** Progress that arrived before `fs_upload` returned its id (latest per id). */
  private readonly early = new Map<number, UploadProgress>();
  /** An `fs_upload` call is in flight (its id is not known yet). */
  private starting = false;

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
    ${barIconStyles}
    ${iconButtonStyles}
    /* In the 11 px section heading: the 24 px minimum hit target. */
    h4 .refresh {
      margin-left: auto;
      width: 24px;
      height: 24px;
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
    .meter {
      display: inline-block;
      width: 70px;
      height: 4px;
      border-radius: 2px;
      background: var(--border);
      overflow: hidden;
      vertical-align: middle;
    }
    .meter i {
      display: block;
      height: 100%;
      background: var(--accent);
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.listenUploads();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unlistenUpload?.();
    this.unlistenUpload = null;
  }

  private async listenUploads(): Promise<void> {
    try {
      const un = await onUpload((p) => this.onProgress(p));
      if (this.isConnected) this.unlistenUpload = un;
      else un();
    } catch (err) {
      console.warn(`nanosb: upload progress unavailable: ${toApiError(err).message}`);
    }
  }

  private onProgress(p: UploadProgress): void {
    if (!this.upload || p.upload_id !== this.upload.upload_id) {
      // Possibly ours, before its id is known.
      if (this.starting) this.early.set(p.upload_id, p);
      return;
    }
    if (!p.done) {
      this.upload = p;
      return;
    }
    this.upload = null;
    const skipped = p.skipped.length > 0 ? `Skipped ${p.skipped.length}: ${p.skipped.join(", ")}.` : undefined;
    if (p.error) notifyError(`Upload to ${p.sandbox} failed`, { code: "Internal", message: p.error }, { source: "workspace-drawer" });
    else notify({ tone: "success", title: `Uploaded ${fileSize(p.sent)} into ${p.sandbox}:${WORKSPACE_UPLOAD_DEST}`, detail: skipped, source: "workspace-drawer" });
  }

  /** Upload host paths into the focused pane's sandbox. */
  async uploadPaths(paths: string[]): Promise<void> {
    const pane = this.pane;
    if (!pane || paths.length === 0) return;
    const blocked = uploadBlocked(this.capabilities);
    if (blocked) {
      notify({ tone: "warning", title: "Upload unavailable", detail: blocked, source: "workspace-drawer" });
      return;
    }
    this.starting = true;
    try {
      const h = await fsUploadWorkspace(pane.sandbox, paths);
      this.starting = false;
      this.upload = { upload_id: h.upload_id, sandbox: pane.sandbox, file: "", sent: 0, total: 0, done: false, error: null, skipped: [] };
      const seen = this.early.get(h.upload_id);
      this.early.clear();
      if (seen) this.onProgress(seen);
    } catch (err) {
      notifyError(`Upload to ${pane.sandbox} failed`, err, { source: "workspace-drawer" });
    } finally {
      this.starting = false;
      this.early.clear();
    }
  }

  private async pickUpload(): Promise<void> {
    try {
      const picked = await openDialog({ multiple: true, directory: false, title: `Upload into ${WORKSPACE_UPLOAD_DEST}` });
      if (picked === null) return;
      await this.uploadPaths(Array.isArray(picked) ? picked : [picked]);
    } catch (err) {
      notifyError("Could not choose files to upload", err, { source: "workspace-drawer" });
    }
  }

  private renderUpload() {
    const u = this.upload;
    if (!u) return nothing;
    const pct = percent(u.sent, u.total);
    return html`<p class="note" role="status">Uploading ${u.file.split("/").pop() || "…"} <span class="meter"><i style="width:${pct}%"></i></span> ${pct}%</p>`;
  }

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
      if (this.pane?.id === id) this.filesError = errorText(err);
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

  /** Content for the Workspace's output area (diff, env); outcomes are notifications. */
  private show(text: string): void {
    this.dispatchEvent(new CustomEvent<ShowDetail>("nsb-show", { detail: { text, error: false }, bubbles: true, composed: true }));
  }

  private async viewDiff(id: number): Promise<void> {
    try {
      this.show(await paneDiff(id));
    } catch (err) {
      notifyError("Could not show the diff", err, { source: "workspace-drawer" });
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
      notifyError("Could not list the environment", err, { source: "workspace-drawer" });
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
          <button class="ib refresh" title="Refresh changed files" aria-label="Refresh changed files" @click=${() => void this.load()}>${barIcon("refresh")}</button>
        </h4>
        ${this.renderFiles()}
      </div>
      <div class="actions">
        <button class="btn" @click=${() => void this.viewDiff(pane.id)}>View diff</button>
        <button
          class="btn"
          ?disabled=${this.upload !== null || uploadBlocked(this.capabilities) !== null}
          title=${uploadBlocked(this.capabilities) ?? `Upload host files into ${pane.sandbox}:${WORKSPACE_UPLOAD_DEST}`}
          @click=${() => void this.pickUpload()}
        >
          Upload
        </button>
        <button class="btn" @click=${() => void this.viewEnv(pane.id)}>Env</button>
      </div>
      ${this.renderUpload()}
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
