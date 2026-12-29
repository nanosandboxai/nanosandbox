import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing } from "../styles/shared";
import { FS_PREVIEW_BYTES, fsList, fsRead, fsUpload, inTauri, onUpload } from "../ipc/client";
import type { FsEntryDto } from "../ipc/bindings/FsEntryDto";
import type { FsPreview } from "../ipc/bindings/FsPreview";
import type { UploadProgress } from "../ipc/bindings/UploadProgress";
import { crumbs, fileSize, parentPath, percent , uploadBlocked } from "../drawer";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";

/** Where the Files tab starts. */
export const FILES_START = "/";

/**
 * Drawer Files tab: browse the guest filesystem, preview a file (first
 * 1 MiB), and upload host files — Upload or drop them on the tab. Upload
 * progress arrives on `app://upload`.
 */
export class NsbDrawerFiles extends LitElement {
  static properties = {
    sandbox: {},
    capabilities: { attribute: false },
    blocked: { attribute: false },
    path: { state: true },
    entries: { state: true },
    preview: { state: true },
    error: { state: true },
    upload: { state: true },
    dragging: { state: true }
  };

  sandbox = "";
  /** The runtime's capabilities: Upload needs `fs_write_relay`. */
  capabilities: string[] = [];
  /** Why the guest can't be asked now (paused, stopping), if it can't: nothing is read or sent meanwhile. */
  blocked: string | null = null;
  path = FILES_START;
  entries: FsEntryDto[] = [];
  preview: FsPreview | null = null;
  error: string | null = null;
  /** The latest progress of this sandbox's running/last upload. */
  upload: UploadProgress | null = null;
  dragging = false;

  private unlisten: UnlistenFn[] = [];
  private loadGen = 0;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-height: 0;
      flex: 1;
      position: relative;
    }
    .crumbs {
      display: flex;
      flex-wrap: wrap;
      gap: 2px;
      font: var(--fs-xs) var(--mono);
      min-width: 0;
    }
    .crumbs button {
      border: 0;
      background: transparent;
      color: var(--text-subtle);
      font: inherit;
      padding: 0 2px;
      cursor: pointer;
    }
    .crumbs button:hover {
      color: var(--text);
    }
    .list {
      flex: 1;
      min-height: 0;
      overflow: auto;
    }
    td {
      padding: 6px 12px;
    }
    tbody tr {
      cursor: pointer;
    }
    tbody tr:hover td {
      background: rgba(var(--text-rgb), 0.02);
    }
    td.size {
      text-align: right;
      color: var(--text-muted);
    }
    .logs.preview {
      flex: 1;
      min-height: 0;
      overflow: auto;
    }
    .drop {
      position: absolute;
      inset: 0;
      border: 1px dashed var(--border-focus);
      border-radius: var(--radius-md);
      background: rgba(var(--accent-rgb), 0.06);
      display: grid;
      place-items: center;
      color: var(--text);
      font-size: var(--fs-sm);
      pointer-events: none;
    }
    .meter {
      display: inline-block;
      width: 80px;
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
    if (!this.blocked) void this.load(this.path);
    void this.listen();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    for (const u of this.unlisten) u();
    this.unlisten = [];
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("sandbox") && changed.get("sandbox") !== undefined && this.isConnected) {
      this.upload = null;
      this.path = FILES_START;
      this.entries = [];
      this.preview = null;
      this.error = null;
      if (!this.blocked) void this.load(FILES_START);
    } else if (changed.has("blocked") && changed.get("blocked") && !this.blocked && this.isConnected) {
      // It runs again: read what is shown.
      if (!this.preview) void this.load(this.path);
    }
  }

  private async listen(): Promise<void> {
    try {
      const subs: Promise<UnlistenFn>[] = [onUpload((p) => this.onProgress(p))];
      // Files dropped on the window arrive as host paths (Tauri drag-drop).
      if (inTauri()) {
        subs.push(
          getCurrentWebview().onDragDropEvent((e) => {
            const ev = e.payload;
            if (ev.type === "enter") this.dragging = true;
            else if (ev.type === "leave") this.dragging = false;
            else if (ev.type === "drop") {
              this.dragging = false;
              void this.uploadPaths(ev.paths);
            }
          })
        );
      }
      const fns = await Promise.all(subs);
      if (this.isConnected) this.unlisten.push(...fns);
      else for (const f of fns) f();
    } catch (err) {
      this.error = `Upload events unavailable: ${errorText(err)}`;
    }
  }

  /** Upload progress: shown inline while it runs; the outcome is a notification. */
  private onProgress(p: UploadProgress): void {
    if (p.sandbox !== this.sandbox) return;
    const skipped = p.skipped.length > 0 ? `Skipped ${p.skipped.length}: ${p.skipped.join(", ")}.` : undefined;
    if (p.error) {
      this.upload = null;
      notifyError(`Upload into ${this.sandbox} failed`, { code: "Internal", message: p.error }, { source: "drawer-files" });
    } else if (p.done) {
      this.upload = null;
      notify({ tone: "success", title: `Uploaded ${fileSize(p.sent)} into ${this.sandbox}:${this.path}`, detail: skipped, source: "drawer-files" });
      void this.load(this.path);
    } else this.upload = p;
  }

  /** List `path` (and close any preview). */
  async load(path: string): Promise<void> {
    if (this.blocked) return;
    const gen = ++this.loadGen;
    try {
      const entries = await fsList(this.sandbox, path);
      if (gen !== this.loadGen) return;
      this.path = path;
      this.entries = entries;
      this.preview = null;
      this.error = null;
    } catch (err) {
      if (gen === this.loadGen) this.error = errorText(err);
    }
  }

  private async open(entry: FsEntryDto): Promise<void> {
    if (this.blocked) return;
    if (entry.kind === "dir") {
      await this.load(entry.path);
      return;
    }
    try {
      this.preview = await fsRead(this.sandbox, entry.path, FS_PREVIEW_BYTES);
    } catch (err) {
      notifyError(`Could not open ${entry.name}`, err, { source: "drawer-files" });
    }
  }

  /** Upload host paths into the current directory. */
  async uploadPaths(paths: string[]): Promise<void> {
    const blocked = this.blocked ?? uploadBlocked(this.capabilities);
    if (blocked) {
      notify({ tone: "warning", title: "Upload unavailable", detail: blocked, source: "drawer-files" });
      return;
    }
    if (paths.length === 0) return;
    try {
      const h = await fsUpload(this.sandbox, paths, this.path);
      this.upload = { upload_id: h.upload_id, sandbox: this.sandbox, file: "", sent: 0, total: 0, done: false, error: null, skipped: [] };
    } catch (err) {
      notifyError(`Could not upload into ${this.sandbox}`, err, { source: "drawer-files" });
    }
  }

  private async pick(): Promise<void> {
    try {
      const picked = await openDialog({ multiple: true, directory: false, title: `Upload into ${this.path}` });
      if (picked === null) return;
      await this.uploadPaths(Array.isArray(picked) ? picked : [picked]);
    } catch (err) {
      notifyError("Could not choose files to upload", err, { source: "drawer-files" });
    }
  }

  private renderUpload() {
    const u = this.upload;
    if (!u) return nothing;
    const skipped = u.skipped.length > 0 ? html` · skipped ${u.skipped.length} (${u.skipped.join(", ")})` : nothing;
    const pct = percent(u.sent, u.total);
    return html`<div class="note" role="status">
      Uploading ${u.file || "…"} <span class="meter"><i style="width:${pct}%"></i></span> ${pct}%${skipped}
    </div>`;
  }

  private renderBody() {
    const p = this.preview;
    if (p) {
      const note = p.binary ? `Binary file · ${fileSize(p.size)}` : p.truncated ? `First ${fileSize(p.text.length)} of ${fileSize(p.size)}` : fileSize(p.size);
      return html`<div class="bar">
          <button class="btn ghost" @click=${() => (this.preview = null)}>${barIcon("chevLeft")}Back</button>
          <span class="mono">${p.path}</span><span class="r">${note}</span>
        </div>
        <div class="logs preview">${p.binary ? html`<span class="muted">No preview for binary files.</span>` : p.text}</div>`;
    }
    return html`<div class="list">
      ${this.entries.length === 0
        ? html`<div class="empty">Empty directory.</div>`
        : html`<table>
            <thead><tr><th>Name</th><th style="text-align:right">Size</th></tr></thead>
            <tbody>
              ${this.path !== "/"
                ? html`<tr @click=${() => void this.load(parentPath(this.path))}><td class="mono">..</td><td></td></tr>`
                : nothing}
              ${this.entries.map(
                (e) => html`<tr @click=${() => void this.open(e)}>
                  <td class="mono">${e.kind === "dir" ? `${e.name}/` : e.kind === "symlink" ? `${e.name} ↪` : e.name}</td>
                  <td class="size">${e.kind === "file" ? fileSize(e.size) : ""}</td>
                </tr>`
              )}
            </tbody>
          </table>`}
    </div>`;
  }

  render() {
    return html`
      <div class="bar">
        <nav class="crumbs" aria-label="Path">
          ${crumbs(this.path).map(([label, to]) => html`<button @click=${() => void this.load(to)}>${label === "/" ? "/" : `${label}/`}</button>`)}
        </nav>
        <span class="r"
          ><button
            class="btn"
            ?disabled=${(this.blocked ?? uploadBlocked(this.capabilities)) !== null}
            title=${this.blocked ?? uploadBlocked(this.capabilities) ?? `Upload host files into ${this.path} (or drop them here)`}
            @click=${() => void this.pick()}
          >
            Upload
          </button></span
        >
      </div>
      ${this.blocked
        ? html`<div class="note blocked" role="status">${this.blocked}.</div>`
        : this.error
          ? html`<div class="notice" role="alert">${this.error}</div>`
          : nothing}
      ${this.renderUpload()} ${this.blocked && this.entries.length === 0 ? nothing : this.renderBody()}
      ${this.dragging ? html`<div class="drop">Drop to upload into ${this.path}</div>` : nothing}
    `;
  }
}

customElements.define("nsb-drawer-files", NsbDrawerFiles);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-drawer-files": NsbDrawerFiles;
  }
}
