import { LitElement, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { FileDiff } from "../ipc/bindings/FileDiff";
import { sandboxMcpGet } from "../ipc/mcp";
import "./nsb-sandbox-mcp";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { Pane } from "../ipc/bindings/Pane";
import type { SandboxEnv } from "../ipc/bindings/SandboxEnv";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { UploadProgress } from "../ipc/bindings/UploadProgress";
import {
  fsUploadWorkspace,
  onUpload,
  paneChangedFiles,
  paneDiff,
  paneFileDiff,
  sandboxAction,
  snapshotList,
  toApiError
} from "../ipc/client";
import { sandboxEnvGet, storeList } from "../ipc/env";
import { bytes, duration } from "../format";
import { fileSize, percent, uploadBlocked } from "../drawer";
import { createFailed } from "../panes";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import type { StatusTone } from "@nanosandbox/ui/status-dot";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/status-dot";
import "@nanosandbox/ui/tooltip";
import { failedTitle, type Confirm } from "./confirm-dialog";
import { barIcon, kitIcon, type BarIconName } from "./icons";
import "./nsb-drawer-snapshots";
import "./nsb-panel-env";
import type { EnvChangedDetail } from "./nsb-panel-env";
import "./nsb-sandbox-skills";
import { wsDrawerStyles } from "./ws-drawer.styles";

/** Detail of `nsb-show`: text for the workspace's output area. */
export interface ShowDetail {
  text: string;
  error: boolean;
}

/** Detail of `nsb-panel-action`: what the Workspace does for the panel (Kill confirms there; Shell focuses the terminal). */
export interface PanelActionDetail {
  action: "kill" | "shell";
  id: number;
}

/**
 * Where the drawer's Upload puts files: the TUI's uploads folder. The Rust
 * `commands::ws_upload::UPLOAD_DIR` is the source (it creates the folder
 * first); a test keeps this copy equal to it.
 */
export const WORKSPACE_UPLOAD_DEST = "/home/developer/.uploads";

/** Below this panel width the actions bar shows icons only (with tooltips). */
export const NARROW_PANEL = 300;

/** Shell's tooltip on a headless pane (no exec PTY, so nothing to focus). */
export const HEADLESS_SHELL = "Headless sandboxes have no shell";

/** Which count chip's sheet is open. */
export type PanelSheet = "env" | "mcp" | "snapshots";

/** A file's inline preview: loading, its diff, or why it could not be read. */
type Preview = { kind: "loading" } | { kind: "diff"; diff: FileDiff } | { kind: "error"; text: string };

/** The status dot's tone for the pane's sandbox (its row, else the pane's connection). */
export function panelTone(pane: Pane, row: SandboxRow | null): StatusTone {
  if (row) {
    switch (row.state) {
      case "running":
        return "ok";
      case "starting":
        return "warn";
      case "error":
        return "error";
      default:
        return "idle";
    }
  }
  switch (pane.status.kind) {
    case "Connected":
      return "ok";
    case "Loading":
    case "Stopping":
      return "warn";
    case "Error":
      return "error";
    default:
      return "idle";
  }
}

/** "+18 −2" parts of a changed file (zero sides left out; nothing for a binary). */
export function deltaParts(f: ChangedFile): { add: string | null; del: string | null } {
  return {
    add: f.added !== null && f.added > 0 ? `+${f.added}` : null,
    del: f.removed !== null && f.removed > 0 ? `−${f.removed}` : null
  };
}

/** How many variables the sandbox gets: the store entries it uses (one per variable). */
export function envCount(env: SandboxEnv): number {
  return new Set(env.entries.filter((r) => r.ticked).map((r) => r.variable)).size;
}

/**
 * The Workspace's sandbox panel (variant C of
 * `desktop/design/sketches/panel-variants.html`; 340 px, 260–560 by the
 * Workspace's splitter), following the focused pane:
 *
 * - **Summary card:** status dot, name, model chip, uptime and More
 *   (`nsb-menu`: Restart, Stop and Kill — both confirmed — Open in
 *   Sandboxes, Copy name); project and branch; CPU and RAM meters from the
 *   `metrics` feed (only with the runtime's `metrics` capability); and the
 *   **Env N**, **MCP N**, **Snapshots N** counts, each opening an
 *   `nsb-sheet` (Env: `nsb-panel-env`, the sandbox picker on what it uses
 *   from the Secrets and Environment stores; MCP: `nsb-sandbox-mcp`, the
 *   MCP picker on its store servers plus its sandbox.yml's read-only rows,
 *   with Apply and the restart dialog; Snapshots: the Sandboxes drawer's
 *   tab).
 * - **Changed files:** `git status` of the pane's project clone with +/−
 *   line counts; a click shows the file's first 40 diff lines inline, a
 *   second hides them. A pane that works directly in its folder (no clone)
 *   has nothing to review: the section says so (and Diff is off).
 * - **MCP servers** (below Skills, sketch 3h): `nsb-sandbox-mcp`, the MCP
 *   picker on the sandbox's store servers and its sandbox.yml's, with the
 *   staged-change bar, Apply and the restart dialog (as the MCP sheet).
 * - **Skills** (below Changed files, sketch 3f / 3g): `nsb-sandbox-skills`,
 *   the skill picker on the sandbox's picks with the staged-change bar,
 *   Apply and the restart dialog (not for a create that failed).
 * - **Actions bar:** Diff (the workspace output), Upload (into
 *   [`WORKSPACE_UPLOAD_DEST`], the Files tab's upload rules, progress
 *   here), Env (the Env sheet), Shell (focuses the pane's terminal). Under
 *   [`NARROW_PANEL`] px: icons only, with tooltips.
 *
 * Fires `nsb-show` (ShowDetail), `nsb-panel-action` (PanelActionDetail),
 * `nsb-open-sandbox` (detail: the sandbox name) and, from the Env sheet,
 * `nsb-recreated`; every outcome is a notification (`notify`).
 */
export class NsbWsDrawer extends LitElement {
  static properties = {
    pane: { attribute: false },
    row: { attribute: false },
    capabilities: { attribute: false },
    metrics: { attribute: false },
    width: { type: Number },
    now: { type: Number },
    active: { type: Boolean },
    files: { state: true },
    filesError: { state: true },
    expanded: { state: true },
    previews: { state: true },
    mcp: { state: true },
    env: { state: true },
    store: { state: true },
    snapshots: { state: true },
    sheet: { state: true },
    confirm: { state: true },
    upload: { state: true }
  };

  pane: Pane | null = null;
  /** The pane's sandbox in the Sandboxes list, if known (state, uptime). */
  row: SandboxRow | null = null;
  /** The runtime's capabilities: Upload needs `fs_write_relay`, the meters `metrics`, Snapshots `snapshots`. */
  capabilities: string[] = [];
  /** The latest live metrics of the pane's sandbox. */
  metrics: MetricsEvent | null = null;
  /** The panel's width in px (the splitter's); under {@link NARROW_PANEL} the actions bar is icons only. */
  width = 340;
  /** Clock for the uptime; 0 = now. */
  now = 0;
  /** The Workspace shows (false while another view does); shown again, the Skills section reads again. */
  active = true;
  files: ChangedFile[] = [];
  filesError: string | null = null;
  /** The changed file whose preview shows. */
  expanded: string | null = null;
  previews: Map<string, Preview> = new Map();
  /** The MCP servers the sandbox uses (store servers + its sandbox.yml's; null until read). */
  mcp: number | null = null;
  /** The sandbox's environment (null until read, or when it cannot be). */
  env: SandboxEnv | null = null;
  store = "encrypted secret store";
  /** The sandbox's snapshot count (null until read, or without the capability). */
  snapshots: number | null = null;
  sheet: PanelSheet | null = null;
  /** A destructive action waiting for its OK (Stop, a snapshot's Restore or delete). */
  confirm: Confirm | null = null;
  /** The upload this drawer started, while it runs. */
  upload: UploadProgress | null = null;

  private loadedFor: number | null = null;
  /** The status of the pane when its env was last read (a change reads it again). */
  private loadedStatus: Pane["status"]["kind"] | null = null;
  /** Bumped by every changed-files load: a preview answer from before it is dropped. */
  private filesGen = 0;
  private unlistenUpload: UnlistenFn | null = null;
  /** Progress that arrived before `fs_upload` returned its id (latest per id). */
  private readonly early = new Map<number, UploadProgress>();
  /** An `fs_upload` call is in flight (its id is not known yet). */
  private starting = false;

  static styles = wsDrawerStyles;

  connectedCallback(): void {
    super.connectedCallback();
    void this.listenUploads();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unlistenUpload?.();
    this.unlistenUpload = null;
  }

  private has(cap: string): boolean {
    return this.capabilities.includes(cap);
  }

  // ── upload ──────────────────────────────────────────────────────────────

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

  // ── loading ─────────────────────────────────────────────────────────────

  /** A new pane: close its sheet and read what the panel shows (state set here costs no second update). */
  protected willUpdate(): void {
    const pane = this.pane;
    const id = pane?.id ?? null;
    const status = pane?.status.kind ?? null;
    if (id !== this.loadedFor) {
      this.loadedFor = id;
      this.loadedStatus = status;
      this.sheet = null;
      void this.load();
    } else if (pane && status !== this.loadedStatus) {
      // The same pane started, stopped or was recreated: what Apply and
      // recreate may do depends on its clone, so read its env (and the
      // reason recreate is blocked, if it is) again.
      this.loadedStatus = status;
      void this.loadEnv(pane);
    }
  }

  /** Is `id` still the pane this panel shows? */
  private still(id: number): boolean {
    return this.pane?.id === id;
  }

  /** (Re)load everything the panel shows for the focused pane. */
  async load(): Promise<void> {
    const pane = this.pane;
    this.mcp = null;
    this.env = null;
    this.snapshots = null;
    if (!pane) {
      this.files = [];
      this.filesError = null;
      return;
    }
    // A failed create has no sandbox and no clone: only its env (kept by the app) is read.
    if (createFailed(pane)) {
      this.files = [];
      this.filesError = null;
      await this.loadEnv(pane);
      return;
    }
    await Promise.all([this.loadFiles(), this.loadMcp(pane), this.loadEnv(pane), this.loadSnapshots(pane)]);
  }

  /** (Re)load the changed files; open previews are read again when shown. */
  async loadFiles(): Promise<void> {
    const pane = this.pane;
    this.files = [];
    this.filesError = null;
    this.expanded = null;
    this.previews = new Map();
    this.filesGen++;
    if (!pane || pane.folder) return;
    const id = pane.id;
    try {
      const files = await paneChangedFiles(id);
      if (this.still(id)) this.files = files;
    } catch (err) {
      if (this.still(id)) this.filesError = errorText(err);
    }
  }

  /** The MCP count: the store servers it uses (but one its sandbox.yml names) and its sandbox.yml's enabled ones. */
  private async loadMcp(pane: Pane): Promise<void> {
    try {
      const v = await sandboxMcpGet(pane.sandbox);
      const used = v.effective.filter((e) => !v.conflict_ids.includes(e.id)).length;
      if (this.still(pane.id)) this.mcp = used + v.yml.filter((y) => y.enabled).length;
    } catch (err) {
      console.info(`nanosb: no MCP servers for pane ${pane.id}: ${toApiError(err).message}`);
    }
  }

  private async loadEnv(pane: Pane): Promise<void> {
    try {
      const [env, secrets] = await Promise.all([sandboxEnvGet(pane.sandbox), storeList("secret").catch(() => null)]);
      if (!this.still(pane.id)) return;
      this.env = env;
      if (secrets) this.store = secrets.store;
    } catch (err) {
      // The Env chip then shows no count; its sheet says why.
      console.info(`nanosb: no environment for ${pane.sandbox}: ${toApiError(err).message}`);
    }
  }

  private async loadSnapshots(pane: Pane): Promise<void> {
    if (!this.has("snapshots")) return;
    try {
      const rows = await snapshotList(pane.sandbox);
      if (this.still(pane.id)) this.snapshots = rows.length;
    } catch (err) {
      console.info(`nanosb: no snapshots for ${pane.sandbox}: ${toApiError(err).message}`);
    }
  }

  // ── changed files ───────────────────────────────────────────────────────

  /** Show `path`'s inline diff preview; a second click hides it. */
  async toggle(path: string): Promise<void> {
    if (this.expanded === path) {
      this.expanded = null;
      return;
    }
    this.expanded = path;
    const pane = this.pane;
    if (!pane || this.previews.get(path)?.kind === "diff") return;
    const id = pane.id;
    const gen = this.filesGen;
    const current = () => this.still(id) && this.filesGen === gen;
    this.setPreview(path, { kind: "loading" });
    try {
      const diff = await paneFileDiff(id, path);
      if (current()) this.setPreview(path, { kind: "diff", diff });
    } catch (err) {
      if (current()) this.setPreview(path, { kind: "error", text: errorText(err) });
    }
  }

  private setPreview(path: string, p: Preview): void {
    this.previews = new Map(this.previews).set(path, p);
  }

  // ── actions ─────────────────────────────────────────────────────────────

  /** Content for the Workspace's output area (the diff); outcomes are notifications. */
  private show(text: string): void {
    this.dispatchEvent(new CustomEvent<ShowDetail>("nsb-show", { detail: { text, error: false }, bubbles: true, composed: true }));
  }

  private emit(action: PanelActionDetail["action"], id: number): void {
    this.dispatchEvent(new CustomEvent<PanelActionDetail>("nsb-panel-action", { detail: { action, id }, bubbles: true, composed: true }));
  }

  private async viewDiff(id: number): Promise<void> {
    try {
      this.show(await paneDiff(id));
    } catch (err) {
      notifyError("Could not show the diff", err, { source: "workspace-drawer" });
    }
  }

  /** A More menu item. */
  async onMenu(value: string): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    const name = pane.sandbox;
    switch (value) {
      case "restart":
        try {
          await sandboxAction(name, "restart");
          notify({ tone: "info", title: `Restarting ${name}`, source: "workspace-drawer" });
        } catch (err) {
          notifyError(`Could not restart ${name}`, err, { source: "workspace-drawer" });
        }
        return;
      case "stop":
        this.confirm = {
          title: `Stop ${name}?`,
          body: "The sandbox shuts down and its terminal session ends. Its project clone and branch are kept; Start it again from Sandboxes.",
          label: "Stop",
          run: async () => {
            await sandboxAction(name, "stop");
            notify({ tone: "success", title: `${name} stopped`, source: "workspace-drawer" });
          }
        };
        return;
      case "kill":
        this.emit("kill", pane.id);
        return;
      case "sandboxes":
        this.dispatchEvent(new CustomEvent<string>("nsb-open-sandbox", { detail: name, bubbles: true, composed: true }));
        return;
      case "copy":
        try {
          await navigator.clipboard.writeText(name);
          notify({ tone: "success", title: `Copied ${name}`, source: "workspace-drawer" });
        } catch (err) {
          notifyError("Could not copy the name", err, { source: "workspace-drawer" });
        }
        return;
    }
  }

  private async confirmClosed(value: string): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (!c || value !== "confirm") return;
    try {
      await c.run();
    } catch (err) {
      notifyError(failedTitle(c), err, { source: "workspace-drawer" });
    }
  }

  /** A snapshot's Restore or delete asks here (the Snapshots sheet). */
  private onConfirmRequest(e: CustomEvent<Confirm>): void {
    e.stopPropagation();
    this.confirm = e.detail;
  }

  private closeSheet(): void {
    const was = this.sheet;
    this.sheet = null;
    // Snapshots may have been taken or deleted in the sheet.
    if (was === "snapshots" && this.pane) void this.loadSnapshots(this.pane);
    // MCP servers may have been applied in the sheet.
    if (was === "mcp" && this.pane) void this.loadMcp(this.pane);
  }

  // ── render ──────────────────────────────────────────────────────────────

  private uptime(): string | null {
    const row = this.row;
    if (!row || row.started_at_ms === null || (row.state !== "running" && row.state !== "starting")) return null;
    return `up ${duration((this.now || Date.now()) - row.started_at_ms)}`;
  }

  private menuItems(): MenuEntry[] {
    const running = !this.row || this.row.state === "running" || this.row.state === "starting";
    return [
      { value: "restart", label: "Restart", icon: kitIcon("reset") },
      { value: "stop", label: "Stop", icon: kitIcon("stop"), disabled: !running },
      { value: "kill", label: "Kill", icon: kitIcon("x"), danger: true },
      { separator: true },
      { value: "sandboxes", label: "Open in Sandboxes", icon: kitIcon("open") },
      { value: "copy", label: "Copy name", icon: kitIcon("copy") }
    ];
  }

  private renderMeters() {
    if (!this.has("metrics")) return nothing;
    // Metrics only arrive for a running sandbox: show them even before its row is loaded.
    const m = !this.row || this.row.state === "running" ? this.metrics : null;
    const cpu = m ? Math.round(m.cpu_pct) : null;
    const total = m && m.mem_total_bytes > 0 ? m.mem_total_bytes : null;
    const mem = m ? (total ? `${bytes(m.mem_bytes)} / ${bytes(total)}` : bytes(m.mem_bytes)) : "—";
    return html`<div class="meters">
      <div>
        <span>CPU ${cpu === null ? "—" : `${cpu} %`}</span>
        <nsb-progress .value=${cpu === null ? 0 : Math.min(100, cpu)} label="CPU"></nsb-progress>
      </div>
      <div>
        <span title=${mem}>RAM ${mem}</span>
        <nsb-progress .value=${m && total ? Math.min(100, (m.mem_bytes / total) * 100) : 0} label="Memory"></nsb-progress>
      </div>
    </div>`;
  }

  private renderCount(sheet: PanelSheet, label: string, n: number | null) {
    return html`<nsb-chip class="count" interactive haspopup="dialog" @click=${() => (this.sheet = sheet)}>${n === null ? label : `${label} ${n}`}</nsb-chip>`;
  }

  private renderSummary(pane: Pane) {
    const name = pane.display_name ?? pane.agent ?? pane.sandbox;
    const up = this.uptime();
    const project = pane.project?.split("/").pop() ?? null;
    return html`<section class="summary" aria-label="Summary">
      <div class="line">
        <nsb-status-dot tone=${panelTone(pane, this.row)} label=${this.row?.state ?? pane.status.kind.toLowerCase()}></nsb-status-dot>
        <span class="name" title=${pane.sandbox}>${name}</span>
        ${pane.model ? html`<nsb-chip title=${pane.model}>${pane.model}</nsb-chip>` : nothing}
        ${up ? html`<span class="up">${up}</span>` : html`<span class="up"></span>`}
        <nsb-menu label="Sandbox actions" align="end" .items=${this.menuItems()} @select=${(e: CustomEvent<{ value: string }>) => void this.onMenu(e.detail.value)}>
          <nsb-icon-button slot="trigger" label="More actions for ${pane.sandbox}">${barIcon("more")}</nsb-icon-button>
        </nsb-menu>
      </div>
      <div class="line where">
        ${project ? html`<span class="proj" title=${pane.project ?? ""}>${project}</span>` : html`<span class="proj mono">${pane.sandbox}</span>`}
        ${pane.branch ? html`<span aria-hidden="true">·</span><nsb-chip tone="info" title=${pane.branch}>⎇ ${pane.branch}</nsb-chip>` : nothing}
        ${pane.folder ? html`<span aria-hidden="true">·</span><nsb-chip title="Works directly in ${pane.project ?? "the folder"} (no clone, no branch)">folder</nsb-chip>` : nothing}
        ${pane.mode === "Headless" ? html`<nsb-chip>headless</nsb-chip>` : nothing}
      </div>
      ${this.renderMeters()}
      <div class="counts">
        ${this.renderCount("env", "Env", this.env ? envCount(this.env) : null)} ${this.renderCount("mcp", "MCP", this.mcp)}
        ${this.has("snapshots") ? this.renderCount("snapshots", "Snapshots", this.snapshots) : nothing}
      </div>
    </section>`;
  }

  private renderPreview(path: string) {
    const p = this.previews.get(path);
    if (!p || p.kind === "loading") return html`<div class="diffprev" role="status"><div class="h">Loading…</div></div>`;
    if (p.kind === "error") return html`<div class="diffprev"><div class="m">${p.text}</div></div>`;
    const d = p.diff;
    if (d.folder) return html`<div class="diffprev"><div class="h">Folder: no preview.</div></div>`;
    if (d.binary) return html`<div class="diffprev"><div class="h">Binary file: no preview.</div></div>`;
    if (d.lines.length === 0) return html`<div class="diffprev"><div class="h">No line changes.</div></div>`;
    return html`<div class="diffprev" aria-label="Diff of ${path}">
      ${d.lines.map((l) => html`<div class=${l.startsWith("+") ? "p" : l.startsWith("-") ? "m" : l.startsWith("@@") || l.startsWith("\\") ? "h" : ""}>${l}</div>`)}
      ${d.truncated ? html`<div class="more">Showing the first ${d.lines.length} lines · Diff shows all.</div>` : nothing}
    </div>`;
  }

  private renderFiles() {
    if (this.pane?.folder) return html`<p class="note folder">Works directly in the folder: nothing to review.</p>`;
    if (this.filesError) return html`<p class="note">${this.filesError}</p>`;
    if (this.files.length === 0) return html`<p class="note">No changes.</p>`;
    return html`<div class="list">
      ${this.files.map((f) => {
        const open = this.expanded === f.path;
        const { add, del } = deltaParts(f);
        return html`<button class="file" aria-expanded=${open ? "true" : "false"} @click=${() => void this.toggle(f.path)}>
            <span class="st ${f.status === "?" ? "Q" : f.status}">${f.status}</span>
            <span class="path" title=${f.path}>${f.path}</span>
            ${add || del ? html`<span class="delta">${[add, del].filter((x) => x !== null).join(" ")}</span>` : nothing}
          </button>
          ${open ? this.renderPreview(f.path) : nothing}`;
      })}
    </div>`;
  }

  private renderUpload() {
    const u = this.upload;
    if (!u) return nothing;
    const pct = percent(u.sent, u.total);
    return html`<div class="upload">
      <p class="note" role="status">Uploading ${u.file.split("/").pop() || "files"} ${pct}%</p>
      <nsb-progress .value=${pct} label="Uploading"></nsb-progress>
    </div>`;
  }

  private renderAction(icon: BarIconName, label: string, title: string, run: () => void, disabled = false) {
    if (this.width < NARROW_PANEL) {
      return html`<nsb-tooltip text=${title}>
        <nsb-button icon-only label=${label} ?disabled=${disabled} @click=${run}>${kitIcon(icon, "icon")}</nsb-button>
      </nsb-tooltip>`;
    }
    return html`<nsb-button title=${title} ?disabled=${disabled} @click=${run}>${kitIcon(icon, "icon")}${label}</nsb-button>`;
  }

  private renderBar(pane: Pane) {
    const blocked = uploadBlocked(this.capabilities);
    return html`<div class="bar ${this.width < NARROW_PANEL ? "narrow" : ""}" role="toolbar" aria-label="Sandbox actions">
      ${pane.folder
        ? this.renderAction("diff", "Diff", "Works directly in the folder: no clone to diff", () => undefined, true)
        : this.renderAction("diff", "Diff", "Show the diff of this sandbox's work", () => void this.viewDiff(pane.id))}
      ${this.renderAction("upload", "Upload", blocked ?? `Upload host files into ${pane.sandbox}:${WORKSPACE_UPLOAD_DEST}`, () => void this.pickUpload(), this.upload !== null || blocked !== null)}
      ${this.renderAction("lock", "Env", `Environment variables of ${pane.sandbox}`, () => (this.sheet = "env"))}
      ${pane.mode === "Headless"
        ? this.renderAction("term", "Shell", HEADLESS_SHELL, () => undefined, true)
        : this.renderAction("term", "Shell", "Focus this sandbox's terminal", () => this.emit("shell", pane.id))}
    </div>`;
  }

  private renderSheets(pane: Pane) {
    const s = this.sheet;
    return html`<nsb-sheet
        class="env"
        heading="Environment"
        sub="${pane.sandbox} · saved changes apply when the sandbox is recreated"
        .open=${s === "env"}
        @close=${() => this.closeSheet()}
      >
        ${s === "env"
          ? this.env
            ? html`<nsb-panel-env
                .sandbox=${pane.sandbox}
                .env=${this.env}
                .store=${this.store}
                @nsb-env-changed=${(e: CustomEvent<EnvChangedDetail>) => (this.env = e.detail)}
              ></nsb-panel-env>`
            : html`<p class="note">This sandbox's environment could not be read.</p>`
          : nothing}
      </nsb-sheet>
      <nsb-sheet class="mcp-sheet" heading="MCP servers" sub="${pane.sandbox} · changes apply after a restart" .open=${s === "mcp"} @close=${() => this.closeSheet()}>
        ${createFailed(pane)
          ? html`<p class="note">This sandbox was not created.</p>`
          : html`<nsb-sandbox-mcp variant="drawer" .sandbox=${pane.sandbox} .status=${pane.status.kind} .active=${s === "mcp"}></nsb-sandbox-mcp>`}
      </nsb-sheet>
      ${this.has("snapshots")
        ? html`<nsb-sheet class="snapshots" heading="Snapshots" sub=${pane.sandbox} .open=${s === "snapshots"} @close=${() => this.closeSheet()}>
            ${s !== "snapshots"
              ? nothing
              : this.row
                ? html`<nsb-drawer-snapshots
                    .sandbox=${pane.sandbox}
                    .state=${this.row.state}
                    .now=${this.now || Date.now()}
                    @nsb-confirm=${(e: CustomEvent<Confirm>) => this.onConfirmRequest(e)}
                  ></nsb-drawer-snapshots>`
                : html`<p class="note" role="status">Loading…</p>`}
          </nsb-sheet>`
        : nothing}`;
  }

  private renderConfirm() {
    const c = this.confirm;
    return html`<nsb-dialog
      class="confirm"
      tone="danger"
      heading=${c?.title ?? ""}
      .open=${c !== null}
      @close=${(e: CustomEvent<{ value: string }>) => void this.confirmClosed(e.detail.value)}
    >
      ${c?.body ?? ""}
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" variant="danger" solid data-close="confirm">${c?.label ?? "OK"}</nsb-button>
    </nsb-dialog>`;
  }

  render() {
    const pane = this.pane;
    if (!pane) return html`<p class="note empty">Focus a pane to see its sandbox.</p>`;
    return html`
      ${this.renderSummary(pane)}
      <div class="body">
        <section class="files" aria-label="Changed files">
          <div class="secthd">
            <span class="cap">Changed files</span>${pane.folder ? nothing : html`<span class="n">${this.files.length}</span>
                  <nsb-icon-button label="Refresh changed files" @click=${() => void this.loadFiles()}>${barIcon("refresh")}</nsb-icon-button>`}
          </div>
          ${this.renderFiles()}
        </section>
        ${createFailed(pane) ? nothing : html`<nsb-sandbox-skills class="skills" variant="panel" .sandbox=${pane.sandbox} .status=${pane.status.kind} .active=${this.active}></nsb-sandbox-skills>`}
        ${createFailed(pane) ? nothing : html`<nsb-sandbox-mcp class="mcp" variant="panel" .sandbox=${pane.sandbox} .status=${pane.status.kind} .active=${this.active}></nsb-sandbox-mcp>`}
      </div>
      ${this.renderUpload()} ${this.renderBar(pane)} ${this.renderSheets(pane)} ${this.renderConfirm()}
    `;
  }
}

customElements.define("nsb-ws-drawer", NsbWsDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-drawer": NsbWsDrawer;
  }
}
