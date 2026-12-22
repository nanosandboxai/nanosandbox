import { LitElement, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { FileDiff } from "../ipc/bindings/FileDiff";
import "./nsb-sandbox-mcp";
import type { NsbSandboxMcp } from "./nsb-sandbox-mcp";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { Pane } from "../ipc/bindings/Pane";
import type { SandboxEnv } from "../ipc/bindings/SandboxEnv";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { UploadProgress } from "../ipc/bindings/UploadProgress";
import {
  fsUploadWorkspace,
  onPaneFiles,
  onUpload,
  paneChangedFiles,
  paneLookNow,
  paneDiff,
  paneFileDiff,
  sandboxAction,
  toApiError
} from "../ipc/client";
import { sandboxEnvGet, storeList } from "../ipc/env";
import { bytes, cpuTitle, duration, memTitle } from "../format";
import { deltaParts, fileSize, percent, uploadBlocked } from "../drawer";
import { createFailed } from "../panes";
import { statusLine } from "../sandbox-drawer";
import { blocked, busyReason, isStopped, type Control, restartConfirm, snapshotLost, snapshotted } from "../sandboxes";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import type { StatusTone } from "@nanosandbox/ui/status-dot";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/disclosure";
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
import "./nsb-sandbox-sessions";
import "./nsb-sandbox-skills";
import type { NsbSandboxSkills } from "./nsb-sandbox-skills";
import "./nsb-branch-changes";
import "./nsb-pr-dialog";
import { paneBranch } from "../ipc/branch";
import type { BranchSummary } from "../ipc/bindings/BranchSummary";
import { changesBar, changesRestartTitle, savedTitle, type Applied, type SectionPending } from "../panel-changes";
import { RESTART_BODY, RESTART_TO_LOAD, unappliedText } from "../skill-picks";
import { wsDrawerStyles } from "./ws-drawer.styles";

/** Detail of `nsb-show`: text for the workspace's output area. */
export interface ShowDetail {
  text: string;
  error: boolean;
}

/** Detail of `nsb-panel-action`: what the Workspace does for the panel (Kill confirms there). */
export interface PanelActionDetail {
  action: "kill";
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

/** A Folder pane's Changed files with nothing changed since its sandbox started. */
export const FOLDER_NO_CHANGES = "No changes since the sandbox started.";

/** Which sheet is open: Env (the actions bar) or Snapshots (the More menu). */
export type PanelSheet = "env" | "snapshots";

/** A file's inline preview: loading, its diff, or why it could not be read. */
type Preview = { kind: "loading" } | { kind: "diff"; diff: FileDiff } | { kind: "error"; text: string };

/** The status dot's tone for the pane's sandbox (its row, else the pane's connection). */
export function panelTone(pane: Pane, row: SandboxRow | null): StatusTone {
  if (row) {
    switch (row.state) {
      case "running":
        return "ok";
      case "stopped":
        return "idle";
      case "error":
        return "error";
      default:
        return "warn";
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

export { deltaParts };


/**
 * The Workspace's sandbox panel (variant C of
 * `desktop/design/sketches/panel-variants.html`; 340 px, 260–560 by the
 * Workspace's splitter), following the focused pane:
 *
 * - **Summary card:** status dot, name, model chip, uptime and More
 *   (`nsb-menu`: Restart, Stop and Kill — both confirmed — Snapshots (the
 *   Sandboxes drawer's tab in an `nsb-sheet`, with the runtime's
 *   `snapshots` capability), Open in Sandboxes, Copy name); project and
 *   branch; CPU and RAM meters from the `metrics` feed (only with the
 *   runtime's `metrics` capability).
 * - Four sections that fold (the kit `nsb-disclosure`, each remembered:
 *   `panel.sessions`, `panel.skills`, `panel.mcp`, `panel.files`), sketch
 *   3f–3h, 3k:
 *   - **Sessions:** `nsb-sandbox-sessions`, the pane's saved conversations
 *     (Attach switches the pane to one, Delete removes one after a
 *     confirm); not for a shell, a headless pane or a create that failed.
 *   - **Skills:** `nsb-sandbox-skills`, the skill picker on the sandbox's
 *     picks (not for a create that failed).
 *   - **MCP servers:** `nsb-sandbox-mcp`, the MCP picker on the sandbox's
 *     store servers and its sandbox.yml's.
 *   - **Changed files:** `git status` of the pane's project clone with +/−
 *     line counts; a click shows the file's first 40 diff lines inline, a
 *     second hides them. A pane that works directly in its folder (no
 *     clone) has nothing to review: the section says so (and Diff is off).
 * - **Changes bar** (above the actions, only when there is something to
 *   say): Skills and MCP servers stage their ticks (`shared-bar`, each
 *   reports `nsb-pending`); the bar reads "N changes not applied" with
 *   what they are ("2 skills, 1 MCP server"), Discard (both sections back
 *   to what the sandbox has) and Apply (skills, then MCP servers; a
 *   failure stops there, its section's dialog says why, and what applied
 *   stays applied). A running sandbox then gets one dialog, "Restart <name>
 *   to load N changes?" (Later / Restart now); a stopped one a
 *   notification. Applied but not restarted: "Restart to load changes"
 *   with Restart.
 * - **Actions bar:** Diff (the workspace output), Upload (into
 *   [`WORKSPACE_UPLOAD_DEST`], the Files tab's upload rules, progress
 *   here), Env (the Env sheet: `nsb-panel-env`, the sandbox picker on what
 *   it uses from the Secrets and Environment stores). Under
 *   [`NARROW_PANEL`] px: icons only, with tooltips.
 *
 * Fires `nsb-show` (ShowDetail), `nsb-panel-action` (PanelActionDetail),
 * `nsb-panel-conversation` (from Sessions: PanelConversationDetail),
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
    env: { state: true },
    store: { state: true },
    pendings: { state: true },
    applying: { state: true },
    restartAsk: { state: true },
    sheet: { state: true },
    confirm: { state: true },
    upload: { state: true },
    branch: { state: true },
    screen: { state: true },
    prOpen: { state: true }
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
  private following = false;
  private followDue = false;
  /** The changed file whose preview shows. */
  expanded: string | null = null;
  previews: Map<string, Preview> = new Map();
  /** The sandbox's environment (null until read, or when it cannot be). */
  env: SandboxEnv | null = null;
  store = "encrypted secret store";
  /** What Skills and MCP servers hold and have not applied (their `nsb-pending`). */
  pendings: SectionPending[] = [];
  /** The changes bar's Apply runs. */
  applying = false;
  /** The one restart dialog after Apply (for its sandbox). */
  restartAsk: { sandbox: string; applied: Applied } | null = null;
  sheet: PanelSheet | null = null;
  /** A destructive action waiting for its OK (Stop, a snapshot's Restore or delete). */
  confirm: Confirm | null = null;
  /** The upload this drawer started, while it runs. */
  upload: UploadProgress | null = null;
  /** A Git repo pane's branch row (null: a Folder pane, no clone, or not read yet). */
  branch: BranchSummary | null = null;
  /** The panel's body, or the Changes screen of its branch (sketch 3i). */
  screen: "panel" | "changes" = "panel";
  /** The Create PR dialog (sketch 3j) is open. */
  prOpen = false;
  /** Bumped by every branch read: an older answer is dropped. */
  private branchGen = 0;

  private loadedFor: number | null = null;
  /** The status of the pane when its env was last read (a change reads it again). */
  private loadedStatus: Pane["status"]["kind"] | null = null;
  /** Bumped by every changed-files load: a preview answer from before it is dropped. */
  private filesGen = 0;
  private unlistenUpload: UnlistenFn | null = null;
  private unlistenFiles: UnlistenFn | null = null;
  /** Progress that arrived before `fs_upload` returned its id (latest per id). */
  private readonly early = new Map<number, UploadProgress>();
  /** An `fs_upload` call is in flight (its id is not known yet). */
  private starting = false;

  static styles = wsDrawerStyles;

  connectedCallback(): void {
    super.connectedCallback();
    void this.listenUploads();
    void this.listenFiles();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unlistenUpload?.();
    this.unlistenUpload = null;
    this.unlistenFiles?.();
    this.unlistenFiles = null;
  }

  /** Live Changed files: the app reports a changed clone (`files_watch.rs`). */
  private async listenFiles(): Promise<void> {
    try {
      const un = await onPaneFiles((id) => {
        if (this.pane?.id === id) void this.follow();
      });
      if (this.isConnected) this.unlistenFiles = un;
      else un();
    } catch (err) {
      console.warn(`nanosb: live changed files unavailable: ${toApiError(err).message}`);
    }
  }

  /** The clone changed: read it again, one read at a time; changes meanwhile are one more read. */
  private async follow(): Promise<void> {
    this.followDue = true;
    if (this.following) return;
    this.following = true;
    try {
      while (this.followDue) {
        this.followDue = false;
        await Promise.all([this.refreshFiles(), this.loadBranch()]);
      }
    } finally {
      this.following = false;
    }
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

  /** Why the sandbox can't be restarted or recreated now: the app acts on it. */
  private acting(): string | null {
    return this.row ? busyReason(this.row) : null;
  }

  /** Why Upload is off: the runtime can't, or the guest doesn't answer now (paused, stopping, not running). */
  private uploadOff(): string | null {
    return uploadBlocked(this.capabilities) ?? (this.row ? blocked("guest", this.row) : null);
  }

  /** Upload host paths into the focused pane's sandbox. */
  async uploadPaths(paths: string[]): Promise<void> {
    const pane = this.pane;
    if (!pane || paths.length === 0) return;
    const why = this.uploadOff();
    if (why) {
      notify({ tone: "warning", title: "Upload unavailable", detail: why, source: "workspace-drawer" });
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
      this.pendings = [];
      this.restartAsk = null;
      this.branch = null;
      this.screen = "panel";
      this.prOpen = false;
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
    this.env = null;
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
    await Promise.all([this.loadFiles(), this.loadEnv(pane), this.loadBranch()]);
  }

  /** Read the branch row of a Git repo pane (none for a Folder pane). */
  async loadBranch(): Promise<void> {
    const pane = this.pane;
    const gen = ++this.branchGen;
    if (!pane || pane.folder) {
      this.branch = null;
      return;
    }
    const id = pane.id;
    try {
      const branch = await paneBranch(id);
      if (this.still(id) && gen === this.branchGen) this.branch = branch;
    } catch (err) {
      // The row is left out; the list below still shows the uncommitted files.
      console.info(`nanosb: no branch row for pane ${id}: ${toApiError(err).message}`);
      if (this.still(id) && gen === this.branchGen) this.branch = null;
    }
  }

  /** (Re)load the changed files; open previews are read again when shown. */
  async loadFiles(now = false): Promise<void> {
    const pane = this.pane;
    this.files = [];
    this.filesError = null;
    this.expanded = null;
    this.previews = new Map();
    this.filesGen++;
    if (!pane) return;
    const id = pane.id;
    try {
      const files = await paneChangedFiles(id, now);
      if (this.still(id)) this.files = files;
    } catch (err) {
      if (this.still(id)) this.filesError = errorText(err);
    }
  }

  private async loadEnv(pane: Pane): Promise<void> {
    try {
      const [env, secrets] = await Promise.all([sandboxEnvGet(pane.sandbox), storeList("secret").catch(() => null)]);
      if (!this.still(pane.id)) return;
      this.env = env;
      if (secrets) this.store = secrets.store;
    } catch (err) {
      // The Env sheet says why.
      console.info(`nanosb: no environment for ${pane.sandbox}: ${toApiError(err).message}`);
    }
  }

  // ── changed files ───────────────────────────────────────────────────────

  /**
   * Read the changed files again in place (the clone changed): the list is
   * replaced without a reset, an open preview stays open and is read again
   * (it closes when its file is no longer listed); a failure keeps the list,
   * unless the app says it won't read the clone for now.
   */
  async refreshFiles(): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    const id = pane.id;
    const gen = ++this.filesGen;
    const current = () => this.still(id) && this.filesGen === gen;
    try {
      const files = await paneChangedFiles(id);
      if (!current()) return;
      this.files = files;
      this.filesError = null;
      const open = this.expanded;
      // The open preview stays as it was until its new diff arrives (no "Loading…" flash).
      const shown = open === null ? undefined : this.previews.get(open);
      this.previews = open !== null && shown ? new Map([[open, shown]]) : new Map();
      if (open === null) return;
      if (!files.some((f) => f.path === open)) {
        this.expanded = null;
        return;
      }
      const diff = await paneFileDiff(id, open);
      if (current() && this.expanded === open) this.setPreview(open, { kind: "diff", diff });
    } catch (err) {
      const e = toApiError(err);
      console.info(`nanosb: changed files of pane ${id} not read again: ${e.message}`);
      // The app leaves the clone alone (too much in it, say): the list would stay old without a word.
      if (current() && e.code === "Conflict") {
        this.files = [];
        this.filesError = errorText(err);
      }
    }
  }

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
      await paneLookNow(id);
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
        await this.askRestart(name);
        return;
      case "resume":
        try {
          await sandboxAction(name, "resume");
        } catch (err) {
          notifyError(`Could not resume ${name}`, err, { source: "workspace-drawer" });
        }
        return;
      case "stop":
        this.confirm = {
          title: `Stop ${name}?`,
          body: `The sandbox shuts down and its terminal session ends. Its project clone and branch are kept; Start it again from Sandboxes.${snapshotLost(this.row)}`,
          label: "Stop",
          run: async () => {
            await sandboxAction(name, "stop");
            // Asked for, not stopped yet: its state says when it has.
            notify({ tone: "info", title: `Stopping ${name}`, source: "workspace-drawer" });
          }
        };
        return;
      case "kill":
        this.emit("kill", pane.id);
        return;
      case "snapshots":
        this.sheet = "snapshots";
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
    this.sheet = null;
  }

  // ── changes bar ─────────────────────────────────────────────────────────

  private onPending(e: CustomEvent<SectionPending>): void {
    const p = e.detail;
    this.pendings = [...this.pendings.filter((x) => x.kind !== p.kind), p];
  }

  private sections(): { skills: NsbSandboxSkills | null; mcp: NsbSandboxMcp | null } {
    return {
      skills: this.renderRoot.querySelector<NsbSandboxSkills>("nsb-sandbox-skills.skills"),
      mcp: this.renderRoot.querySelector<NsbSandboxMcp>("nsb-sandbox-mcp.mcp")
    };
  }

  /** Discard: both sections back to what the sandbox has. */
  discardChanges(): void {
    const { skills, mcp } = this.sections();
    skills?.discardStaged();
    mcp?.discardStaged();
  }

  /**
   * Apply: skills, then MCP servers. A failure stops there (its section's
   * dialog says why; what applied stays applied). A running sandbox then
   * gets one restart dialog, a stopped one a notification.
   */
  async applyChanges(): Promise<void> {
    const pane = this.pane;
    if (!pane || this.applying) return;
    const sandbox = pane.sandbox;
    const { skills, mcp } = this.sections();
    const applied: Applied = {};
    let running = false;
    let failed = false;
    this.applying = true;
    try {
      for (const [kind, el] of [
        ["skills", skills],
        ["mcp", mcp]
      ] as const) {
        if (!el || el.pending().count === 0) continue;
        const r = await el.applyStaged();
        if (!r) {
          failed = true;
          break;
        }
        applied[kind] = r.n;
        running = running || r.running;
      }
    } finally {
      this.applying = false;
    }
    if (Object.keys(applied).length === 0) return;
    if (!running) notify({ tone: "success", title: savedTitle(applied), detail: sandbox, source: "workspace-drawer" });
    // A failure's dialog is open: no second one; the bar says Restart to load changes.
    else if (failed) return;
    else if (this.pane?.sandbox === sandbox) this.restartAsk = { sandbox, applied };
    // The panel moved to another sandbox meanwhile: no dialog for one it no longer shows.
    else notify({ tone: "info", title: `Changes applied to ${sandbox}`, detail: RESTART_TO_LOAD, source: "workspace-drawer" });
  }

  /** The sandbox's restart (as More → Restart): it loads what was applied. */
  async restartFor(sandbox: string): Promise<void> {
    try {
      await sandboxAction(sandbox, "restart");
      notify({ tone: "info", title: `Restarting ${sandbox}`, source: "workspace-drawer" });
    } catch (err) {
      notifyError(`Could not restart ${sandbox}`, err, { source: "workspace-drawer" });
    }
  }

  /** Restart `sandbox`; a snapshot being taken of it is lost, so that is asked first. */
  private async askRestart(sandbox: string): Promise<void> {
    const run = () => this.restartFor(sandbox);
    const ask = restartConfirm(sandbox, this.row, run);
    if (ask) this.confirm = ask;
    else await run();
  }

  private restartClosed(value: string): void {
    const ask = this.restartAsk;
    this.restartAsk = null;
    // Later, Esc or the scrim: it keeps running; the bar says Restart to load changes.
    if (ask && value === "restart") void this.restartFor(ask.sandbox);
  }

  // ── render ──────────────────────────────────────────────────────────────

  private uptime(): string | null {
    const row = this.row;
    if (!row) return null;
    // What it is doing instead of an uptime.
    if (row.state === "paused" || snapshotted(row) || busyReason(row)) return statusLine(row, null, 0)[0]?.text ?? null;
    if (row.started_at_ms === null || (row.state !== "running" && row.state !== "starting")) return null;
    return `up ${duration((this.now || Date.now()) - row.started_at_ms)}`;
  }

  private menuItems(): MenuEntry[] {
    const row = this.row;
    const off = (control: Control) => {
      const why = row ? blocked(control, row) : null;
      return why ? { disabled: true, title: why } : {};
    };
    const stopped = row !== null && isStopped(row);
    return [
      ...(row?.state === "paused" || row?.state === "resuming" ? [{ value: "resume", label: "Resume", icon: kitIcon("play"), ...off("resume") }] : []),
      { value: "restart", label: "Restart", icon: kitIcon("reset"), ...off("restart") },
      { value: "stop", label: "Stop", icon: kitIcon("stop"), ...off("stop") },
      // A stopped one's Kill closes its pane.
      { value: "kill", label: "Kill", icon: kitIcon("x"), danger: true, ...(stopped ? {} : off("kill")) },
      { separator: true },
      ...(this.has("snapshots") ? [{ value: "snapshots", label: "Snapshots", icon: kitIcon("snapshot") }] : []),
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
        <span title=${m ? cpuTitle(m) : nothing}>CPU ${cpu === null ? "—" : `${cpu} %`}</span>
        <nsb-progress .value=${cpu === null ? 0 : Math.min(100, cpu)} label="CPU"></nsb-progress>
      </div>
      <div>
        <span title=${m ? memTitle(m) : nothing}>RAM ${mem}</span>
        <nsb-progress .value=${m && total ? Math.min(100, (m.mem_bytes / total) * 100) : 0} label="Memory"></nsb-progress>
      </div>
    </div>`;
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
    </section>`;
  }

  private renderPreview(path: string) {
    const p = this.previews.get(path);
    if (!p || p.kind === "loading") return html`<div class="diffprev" role="status"><div class="h">Loading…</div></div>`;
    if (p.kind === "error") return html`<div class="diffprev"><div class="m">${p.text}</div></div>`;
    const d = p.diff;
    if (d.note) return html`<div class="diffprev"><div class="h">${d.note}</div></div>`;
    if (d.folder) return html`<div class="diffprev"><div class="h">Folder: no preview.</div></div>`;
    if (d.binary) return html`<div class="diffprev"><div class="h">Binary file: no preview.</div></div>`;
    if (d.lines.length === 0) return html`<div class="diffprev"><div class="h">No line changes.</div></div>`;
    return html`<div class="diffprev" aria-label="Diff of ${path}">
      ${d.lines.map((l) => html`<div class=${l.startsWith("+") ? "p" : l.startsWith("-") ? "m" : l.startsWith("@@") || l.startsWith("\\") ? "h" : ""}>${l}</div>`)}
      ${d.truncated ? html`<div class="more">Showing the first ${d.lines.length} lines · Diff shows all.</div>` : nothing}
    </div>`;
  }

  /** The branch row above the uncommitted files (sketch 3f): a click opens the Changes screen. */
  private renderBranchRow() {
    const b = this.branch;
    if (!b) return nothing;
    const add = b.added > 0 ? `+${b.added}` : null;
    const del = b.removed > 0 ? `−${b.removed}` : null;
    return html`<div class="brow">
      <button class="bmain" title="Show all changes on ${b.branch}" @click=${() => (this.screen = "changes")}>
        <nsb-chip tone="info">⎇ ${b.branch}</nsb-chip>
        <span class="to">→ ${b.base_name}</span>
        <span class="tot">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span>
      </button>
      <nsb-button size="sm" title="Push ${b.branch} and open a pull request" @click=${() => (this.prOpen = true)}>${kitIcon("pr", "icon")}Create PR</nsb-button>
    </div>`;
  }

  private renderFiles() {
    if (this.filesError) return html`<p class="note">${this.filesError}</p>`;
    // A Folder pane lists what changed in the folder since its sandbox started (`folder_changes.rs`).
    if (this.files.length === 0) return html`${this.renderBranchRow()}<p class="note">${this.pane?.folder ? FOLDER_NO_CHANGES : "No uncommitted changes."}</p>`;
    return html`${this.renderBranchRow()}<div class="list">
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
    const why = this.uploadOff();
    return html`<div class="bar ${this.width < NARROW_PANEL ? "narrow" : ""}" role="toolbar" aria-label="Sandbox actions">
      ${pane.folder
        ? this.renderAction("diff", "Diff", "Works directly in the folder: no clone to diff", () => undefined, true)
        : this.renderAction("diff", "Diff", "Show the diff of this sandbox's work", () => void this.viewDiff(pane.id))}
      ${this.renderAction("upload", "Upload", why ?? `Upload host files into ${pane.sandbox}:${WORKSPACE_UPLOAD_DEST}`, () => void this.pickUpload(), this.upload !== null || why !== null)}
      ${this.renderAction("lock", "Env", `Environment variables of ${pane.sandbox}`, () => (this.sheet = "env"))}
    </div>`;
  }

  private renderSheets(pane: Pane) {
    const s = this.sheet;
    const acting = this.acting();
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
                .acting=${acting}
                .row=${this.row}
                @nsb-env-changed=${(e: CustomEvent<EnvChangedDetail>) => (this.env = e.detail)}
              ></nsb-panel-env>`
            : html`<p class="note">This sandbox's environment could not be read.</p>`
          : nothing}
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

  private renderChanges(pane: Pane) {
    const b = changesBar(pane.sandbox, this.pendings);
    if (b.state === "none") return nothing;
    if (b.state === "restart") {
      return html`<div class="changes restart-line" role="status">
        ${barIcon("dot")}<span class="msg">${RESTART_TO_LOAD}</span>
        <nsb-button size="sm" variant="tonal" ?disabled=${b.busy || this.applying || this.acting() !== null} title=${this.acting() ?? nothing} @click=${() => void this.askRestart(pane.sandbox)}>Restart</nsb-button>
      </div>`;
    }
    return html`<div class="changes unapplied" role="status">
      ${barIcon("dot")}<span class="msg">${unappliedText(b.count)}<span class="k">${b.detail}</span></span>
      <nsb-button size="sm" variant="ghost" ?disabled=${!b.canDiscard || b.busy || this.applying} @click=${() => this.discardChanges()}>Discard</nsb-button>
      <nsb-button size="sm" variant="filled" ?loading=${this.applying} ?disabled=${b.busy || this.applying} @click=${() => void this.applyChanges()}>Apply</nsb-button>
    </div>`;
  }

  private renderRestart() {
    const ask = this.restartAsk;
    return html`<nsb-dialog
      class="restart"
      heading=${ask ? changesRestartTitle(ask.sandbox, ask.applied) : ""}
      .open=${ask !== null}
      @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.restartClosed(e.detail.value)}
    >
      ${RESTART_BODY}${snapshotLost(this.row)}
      <nsb-button slot="actions" data-close="later">Later</nsb-button>
      <nsb-button slot="actions" variant="filled" data-close="restart" ?disabled=${this.acting() !== null} title=${this.acting() ?? nothing}>Restart now</nsb-button>
    </nsb-dialog>`;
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
      ${this.screen === "changes" && this.branch
        ? html`<nsb-branch-changes
            .paneId=${pane.id}
            @nsb-back=${() => (this.screen = "panel")}
            @nsb-create-pr=${() => (this.prOpen = true)}
          ></nsb-branch-changes>`
        : nothing}
      <!-- Hidden, not removed, on the Changes screen: staged ticks in Skills and MCP servers stay. -->
      <div class="body" ?hidden=${this.screen === "changes" && this.branch !== null} @nsb-pending=${(e: CustomEvent<SectionPending>) => this.onPending(e)}>
        ${createFailed(pane) || pane.agent === null || pane.mode === "Headless"
          ? nothing
          : html`<nsb-sandbox-sessions
              class="sessions"
              .paneId=${pane.id}
              .paneName=${pane.display_name ?? pane.agent ?? pane.sandbox}
              .agent=${pane.agent}
              .status=${pane.status.kind}
              .stopped=${pane.status.kind === "Stopped"}
              .active=${this.active && !(this.screen === "changes" && this.branch !== null)}
            ></nsb-sandbox-sessions>`}
        ${createFailed(pane)
          ? nothing
          : html`<nsb-sandbox-skills class="skills" variant="panel" shared-bar .acting=${this.acting()} .sandbox=${pane.sandbox} .status=${pane.status.kind} .active=${this.active}></nsb-sandbox-skills>
              <nsb-sandbox-mcp class="mcp" variant="panel" shared-bar .acting=${this.acting()} .sandbox=${pane.sandbox} .status=${pane.status.kind} .active=${this.active}></nsb-sandbox-mcp>`}
        <section class="files" aria-label="Changed files">
          <nsb-disclosure heading="Changed files" .count=${this.files.length} persist="panel.files">
            <nsb-icon-button slot="actions" label="Refresh changed files" @click=${() => void this.loadFiles(true)}>${barIcon("refresh")}</nsb-icon-button>
            ${this.renderFiles()}
          </nsb-disclosure>
        </section>
      </div>
      ${this.renderChanges(pane)} ${this.renderUpload()} ${this.renderBar(pane)} ${this.renderSheets(pane)} ${this.renderConfirm()}
      ${this.renderRestart()}
      ${this.branch
        ? html`<nsb-pr-dialog
            .paneId=${pane.id}
            .open=${this.prOpen}
            @nsb-pr-closed=${() => (this.prOpen = false)}
            @nsb-pr-created=${() => void this.loadBranch()}
          ></nsb-pr-dialog>`
        : nothing}
    `;
  }
}

customElements.define("nsb-ws-drawer", NsbWsDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-drawer": NsbWsDrawer;
  }
}
