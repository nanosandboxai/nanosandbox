import { LitElement, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { RepoChanges } from "../ipc/bindings/RepoChanges";
import { openUrl } from "@tauri-apps/plugin-opener";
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
  paneDiff,
  sandboxAction,
  toApiError
} from "../ipc/client";
import { sandboxEnvGet, storeList } from "../ipc/env";
import { bytes, cpuTitle, duration, memTitle } from "../format";
import { fileSize, percent, uploadBlocked } from "../drawer";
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
import { onSaveProgress, paneSaveCancel, paneSavedReveal, paneSaveFiles, panePushBranch, paneRepos } from "../ipc/branch";
import type { SaveProgress } from "../ipc/bindings/SaveProgress";
import type { SaveResult } from "../ipc/bindings/SaveResult";
import { homeDir } from "@tauri-apps/api/path";
import { isMac, isWindows } from "../keymap";
import { branchUrl, counts, foldKey, groupTitle, onlyNote, prMenu, prOff, revealLabel, rowNote, savedNotice, shortHome, statusName, totals } from "../changed-files";
import { shortPath } from "../path-parts";
import type { FileTarget } from "./nsb-file-view";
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

/** How often the files of a sandbox with no project are asked for while the panel shows them. */
export const GUEST_EVERY_MS = 5000;

/** What a sandbox with nothing yet says. */
export const GUEST_NONE = "No files yet. What the agent creates here stays only in this sandbox.";

/** Detail of `nsb-open-file`: a changed file for the file view (sketch 3q). */
export type OpenFileDetail = Omit<FileTarget, "paneId">;

/** Which Create PR is open: for a repository of the project, as a draft or not. */
export interface PrFor {
  repo: string;
  draft: boolean;
}

/** `text` with each `…` part drawn as code (a command to run). */
export function withCode(text: string) {
  return text.split("`").map((part, i) => (i % 2 === 1 ? html`<code>${part}</code>` : part));
}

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
 *   - **Changed files:** one group for each Git repository of the project
 *     (`pane_repos`, sketches 3o / 3p): its row (fold, name, +/−, Create PR
 *     or Open PR #n with a menu: draft, Push branch only, Open on GitHub,
 *     Copy branch name; a click opens its Changes screen), then its files
 *     with +added in green and −removed in red; files beside the
 *     repositories come last. A folder without Git is one list with no
 *     row. A click on a file shows it beside the panel (`nsb-open-file`,
 *     the Workspace's `nsb-file-view`, sketch 3q); a second click closes it.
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
    groups: { state: true },
    folded: { state: true },
    openFile: { attribute: false },
    env: { state: true },
    store: { state: true },
    pendings: { state: true },
    applying: { state: true },
    restartAsk: { state: true },
    sheet: { state: true },
    confirm: { state: true },
    upload: { state: true },
    screen: { state: true },
    prFor: { state: true },
    pushing: { state: true },
    saving: { state: true },
    replaceAsk: { state: true }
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
  /** The changes for each repository of the project (`pane_repos`); null: read the plain list. */
  groups: RepoChanges[] | null = null;
  /** The groups whose files are folded away, by `foldKey`. */
  folded: Set<string> = new Set();
  /** The file the file view shows: its row is marked. */
  openFile: FileTarget | null = null;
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
  /** The panel's body, or the Changes screen of the branch of a repository (sketch 3i). */
  screen: "panel" | { repo: string } = "panel";
  /** The Create PR dialog (sketch 3j) is open for this. */
  prFor: PrFor | null = null;
  /** The repository whose branch is pushed now. */
  pushing: string | null = null;
  /** Groups of a sandbox with no project being saved: how far. */
  saving: Map<string, { done: number; total: number }> = new Map();
  /** A save whose destination has files that differ: Replace or Choose another. */
  replaceAsk: { group: RepoChanges; dest: string; differs: string[] } | null = null;
  /** The user's home folder, to write paths with `~`. */
  private home: string | null = null;
  private unlistenSave: UnlistenFn | null = null;
  /** A sandbox with no project is asked again every 5 s while shown. */
  private guestTimer: ReturnType<typeof setInterval> | null = null;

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
    void homeDir()
      .then((h) => (this.home = h))
      .catch(() => undefined);
    void onSaveProgress((p: SaveProgress) => {
      if (p.id === this.pane?.id) this.saving = new Map(this.saving).set(p.group, { done: p.done, total: p.total });
    })
      .then((un) => {
        if (this.isConnected) this.unlistenSave = un;
        else un();
      })
      .catch(() => undefined);
  }

  protected updated(): void {
    // The files of a sandbox with no project come from the running guest: asked again while shown.
    const guest = this.active && this.screen === "panel" && (this.groups ?? []).some((g) => g.kind === "Guest") && this.row?.state === "running";
    if (guest && !this.guestTimer) this.guestTimer = setInterval(() => void this.follow(), GUEST_EVERY_MS);
    if (!guest && this.guestTimer) {
      clearInterval(this.guestTimer);
      this.guestTimer = null;
    }
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unlistenUpload?.();
    this.unlistenUpload = null;
    this.unlistenFiles?.();
    this.unlistenFiles = null;
    this.unlistenSave?.();
    this.unlistenSave = null;
    if (this.guestTimer) clearInterval(this.guestTimer);
    this.guestTimer = null;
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
        await this.refreshFiles();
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
      this.screen = "panel";
      this.prFor = null;
      this.folded = this.readFolds(pane);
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
    await Promise.all([this.loadFiles(), this.loadEnv(pane)]);
  }

  /** The changes of each repository, else the plain list of changed files. */
  private async read(id: number, now: boolean): Promise<{ groups: RepoChanges[] | null; files: ChangedFile[] }> {
    const groups = await paneRepos(id, now);
    if (groups.length > 0) return { groups, files: [] };
    return { groups: null, files: await paneChangedFiles(id, now) };
  }

  /** (Re)load the changed files. */
  async loadFiles(now = false): Promise<void> {
    const pane = this.pane;
    this.files = [];
    this.groups = null;
    this.filesError = null;
    this.filesGen++;
    if (!pane) return;
    const id = pane.id;
    try {
      const got = await this.read(id, now);
      if (this.still(id)) ({ groups: this.groups, files: this.files } = got);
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
   * Read the changed files again in place (the clone changed): the lists are
   * replaced without a reset; a failure keeps them, unless the app says it
   * won't read the clone for now.
   */
  async refreshFiles(): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    const id = pane.id;
    const gen = ++this.filesGen;
    const current = () => this.still(id) && this.filesGen === gen;
    try {
      const got = await this.read(id, false);
      if (!current()) return;
      ({ groups: this.groups, files: this.files } = got);
      this.filesError = null;
    } catch (err) {
      const e = toApiError(err);
      console.info(`nanosb: changed files of pane ${id} not read again: ${e.message}`);
      // The app leaves the clone alone (too much in it, say): the list would stay old without a word.
      if (current() && e.code === "Conflict") {
        this.files = [];
        this.groups = null;
        this.filesError = errorText(err);
      }
    }
  }

  /** The folded groups of `pane`'s project, as remembered. */
  private readFolds(pane: Pane | null): Set<string> {
    const out = new Set<string>();
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k?.startsWith(foldKey(pane?.project ?? null, "")) && localStorage.getItem(k) === "folded") out.add(k);
    }
    return out;
  }

  private fold(repo: string): void {
    const key = foldKey(this.pane?.project ?? null, repo);
    const next = new Set(this.folded);
    if (next.has(key)) {
      next.delete(key);
      localStorage.removeItem(key);
    } else {
      next.add(key);
      localStorage.setItem(key, "folded");
    }
    this.folded = next;
  }

  /** Show `path` of `repo` beside the panel (a second click closes it). */
  private openOne(repo: string, path: string): void {
    this.dispatchEvent(new CustomEvent<OpenFileDetail>("nsb-open-file", { detail: { repo, path, reference: null }, bubbles: true, composed: true }));
  }

  /** Put the focus on the row of `path` of `repo` (the file view closed). */
  focusFile(repo: string, path: string): void {
    const rows = this.renderRoot.querySelectorAll<HTMLButtonElement>("button.file");
    [...rows].find((b) => b.dataset.repo === repo && b.dataset.path === path)?.focus();
  }

  /** A group's split-button menu item. */
  private async onGroupMenu(r: RepoChanges, value: string): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    switch (value) {
      case "draft":
        this.prFor = { repo: r.repo, draft: true };
        return;
      case "push":
        await this.push(pane, r);
        return;
      case "github": {
        const url = branchUrl(r, r.branch);
        if (url) await openUrl(url).catch((err: unknown) => notifyError("Could not open GitHub", err, { source: "workspace-drawer" }));
        return;
      }
      case "copy":
        try {
          await navigator.clipboard.writeText(r.branch);
          notify({ tone: "success", title: `Copied ${r.branch}`, source: "workspace-drawer" });
        } catch (err) {
          notifyError("Could not copy the branch name", err, { source: "workspace-drawer" });
        }
        return;
    }
  }

  /** *Push branch only*: what is committed, as the panel shows it. */
  private async push(pane: Pane, r: RepoChanges): Promise<void> {
    if (this.pushing !== null) return;
    this.pushing = r.repo;
    try {
      const name = await panePushBranch(pane.id, r.repo, r.branch, r.head);
      notify({ tone: "success", title: `Pushed ${name}`, detail: r.github ?? undefined, source: "workspace-drawer" });
      void this.refreshFiles();
    } catch (err) {
      notifyError(`Could not push ${r.branch}`, err, { source: "workspace-drawer" });
    } finally {
      this.pushing = null;
    }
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
        ${this.renderWhere(pane)}
        ${pane.mode === "Headless" ? html`<nsb-chip>headless</nsb-chip>` : nothing}
      </div>
      ${this.renderMeters()}
    </section>`;
  }

  /** The summary's second line after the project: its repositories, or its branch and what kind of place it is. */
  private renderWhere(pane: Pane) {
    const repos = (this.groups ?? []).filter((g) => g.kind !== "Files");
    if (repos.length > 1) return html`<span aria-hidden="true">·</span><span>${repos.length} repositories</span>`;
    const one = repos[0];
    if (pane.folder) {
      const kind = one?.kind === "Worktree" ? "worktree" : "folder";
      const title = one
        ? `Works directly in this Git ${kind === "worktree" ? "worktree" : "repository"}, ${pane.project ?? "the folder"}`
        : `Works directly in ${pane.project ?? "the folder"} (no clone, no branch)`;
      return html`<span aria-hidden="true">·</span><nsb-chip title=${title}>${kind}</nsb-chip>
        ${one?.branch ? html`<nsb-chip tone="info" title=${one.branch}>⎇ ${one.branch}</nsb-chip>` : nothing}`;
    }
    return pane.branch ? html`<span aria-hidden="true">·</span><nsb-chip tone="info" title=${pane.branch}>⎇ ${pane.branch}</nsb-chip>` : nothing;
  }

  /** A file's row: a click shows it beside the panel (sketch 3q). */
  private renderFile(repo: string, f: ChangedFile) {
    const on = this.openFile?.repo === repo && this.openFile.path === f.path && this.openFile.reference === null;
    const { add, del } = counts(f);
    const st = f.status === "?" ? "Q" : f.status;
    return html`<button class="file ${on ? "on" : ""}" aria-pressed=${on ? "true" : "false"} data-repo=${repo} data-path=${f.path} @click=${() => this.openOne(repo, f.path)}>
      <span class="st ${st}" title=${statusName(f.status)} aria-label=${statusName(f.status)}>${f.status}</span>
      ${shortPath(f.path)}
      ${add || del ? html`<span class="delta">${add ? html`<span class="add">${add}</span>` : nothing}${add && del ? " " : ""}${del ? html`<span class="del">${del}</span>` : nothing}</span>` : nothing}
    </button>`;
  }

  /** A repository's actions: Open PR #n, else Create PR, with the menu of the rest. */
  private renderShare(r: RepoChanges) {
    const off = prOff(r);
    const busy = this.pushing === r.repo;
    const main = r.pr
      ? html`<nsb-button size="sm" class="join" title="Open pull request #${r.pr.number} on GitHub" @click=${() => r.pr && void openUrl(r.pr.url)}>Open PR #${r.pr.number}</nsb-button>`
      : html`<nsb-button size="sm" class="join" ?disabled=${off !== null} ?loading=${busy} title=${off ?? "Push the branch and open a pull request"} @click=${() => (this.prFor = { repo: r.repo, draft: false })}
          >Create PR</nsb-button
        >`;
    return html`<span class="share">
      ${main}
      <nsb-menu label="More ways to share ${r.branch}" align="end" .items=${prMenu(r)} @select=${(e: CustomEvent<{ value: string }>) => void this.onGroupMenu(r, e.detail.value)}>
        <nsb-icon-button slot="trigger" size="sm" class="join" label="More ways to share this branch" title="More ways to share this branch">${barIcon("chev")}</nsb-icon-button>
      </nsb-menu>
    </span>`;
  }

  /** A group: its row (fold, name, totals, actions), then its files (sketch 3o / 3p). */
  private renderGroup(r: RepoChanges, project: string | null) {
    const key = foldKey(project, r.repo);
    const folded = this.folded.has(key);
    const { add, del } = totals(r.added, r.removed);
    const repo = r.kind !== "Files";
    const tot = html`<span class="tot">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span>`;
    return html`<div class="group">
      <div class="brow repo ${this.width < NARROW_PANEL ? "narrow" : ""}">
        <nsb-icon-button class="fold" size="sm" label=${folded ? `Show the files of ${r.name}` : `Fold the files of ${r.name}`} aria-expanded=${folded ? "false" : "true"} @click=${() => this.fold(r.repo)}
          >${barIcon(folded ? "chevRight" : "chev")}</nsb-icon-button
        >
        ${repo
          ? html`<button class="bmain" title=${groupTitle(r)} @click=${() => (this.screen = { repo: r.repo })}>
              ${barIcon("fork")}<span class="nm">${r.name}</span>${r.on_default ? html`<span class="on">On ${r.branch}</span>` : nothing}${tot}
            </button>`
          : html`<span class="bmain"><span class="nm">${r.name}</span>${tot}</span>`}
        ${repo && !r.error ? this.renderShare(r) : nothing}
      </div>
      ${r.error ? html`<p class="note" role="alert">${r.error}</p>` : nothing}
      ${repo && rowNote(r) ? html`<p class="note why">${withCode(rowNote(r) ?? "")}</p>` : nothing}
      ${folded || r.error
        ? nothing
        : r.files.length === 0
          ? html`<p class="note">No changes yet.</p>`
          : html`<div class="list">${r.files.map((f) => this.renderFile(r.repo, f))}</div>
              ${r.truncated ? html`<p class="note">Showing the first ${r.files.length} files.</p>` : nothing}`}
    </div>`;
  }

  /** A top folder of a sandbox with no project (sketch 3l / 3m): its row with Save, where it is, its files. */
  private renderGuest(r: RepoChanges, project: string | null) {
    if (r.error) return html`<p class="note">${r.error}</p>`;
    if (r.files.length === 0 && r.repo === "") return html`<p class="note">${GUEST_NONE}</p>`;
    const key = foldKey(project ?? this.pane?.sandbox ?? null, r.repo);
    const folded = this.folded.has(key);
    const { add, del } = totals(r.added, r.removed);
    const busy = this.saving.get(r.repo);
    const label = r.saved_to ? "Save again" : "Save to a folder";
    const items = r.saved_to
      ? [
          { value: "other", label: "Save to another folder" },
          { value: "reveal", label: revealLabel(isMac() ? "mac" : isWindows() ? "windows" : "linux") }
        ]
      : [];
    return html`<div class="group">
      <div class="brow repo onlyin ${this.width < NARROW_PANEL ? "narrow" : ""}">
        <nsb-icon-button class="fold" size="sm" label=${folded ? `Show the files of ${r.name}` : `Fold the files of ${r.name}`} aria-expanded=${folded ? "false" : "true"} @click=${() => this.foldKey(key)}
          >${barIcon(folded ? "chevRight" : "chev")}</nsb-icon-button
        >
        <span class="bmain" title=${r.name}>${barIcon("folder")}<span class="nm">${r.name}</span><span class="tot">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span></span>
        <span class="share">
          <nsb-button size="sm" class=${items.length > 0 ? "join" : ""} ?loading=${busy !== undefined} ?disabled=${busy !== undefined} title="Copy ${r.name} to a folder on this computer" @click=${() => void this.saveGroup(r, r.saved_to === null)}>${label}</nsb-button>
          ${items.length > 0
            ? html`<nsb-menu label="More ways to save ${r.name}" align="end" .items=${items} @select=${(e: CustomEvent<{ value: string }>) => void this.onSaveMenu(r, e.detail.value)}>
                <nsb-icon-button slot="trigger" size="sm" class="join" label="More ways to save" title="More ways to save">${barIcon("chev")}</nsb-icon-button>
              </nsb-menu>`
            : nothing}
        </span>
      </div>
      <p class="note only">${onlyNote(r, this.home)}</p>
      ${busy
        ? html`<div class="saving" role="status">
            <nsb-progress .value=${busy.total > 0 ? (busy.done / busy.total) * 100 : 0} label="Saving ${r.name}"></nsb-progress>
            <nsb-button size="sm" variant="ghost" @click=${() => this.pane && void paneSaveCancel(this.pane.id, r.repo)}>Cancel</nsb-button>
          </div>`
        : nothing}
      ${r.truncated ? html`<p class="note why">The sandbox has more files than the app looks at: this list is partial.</p>` : nothing}
      ${folded ? nothing : html`<div class="list">${r.files.map((f) => this.renderFile(r.repo, f))}</div>`}
    </div>`;
  }

  private foldKey(key: string): void {
    const next = new Set(this.folded);
    if (next.has(key)) {
      next.delete(key);
      localStorage.removeItem(key);
    } else {
      next.add(key);
      localStorage.setItem(key, "folded");
    }
    this.folded = next;
  }

  private async onSaveMenu(r: RepoChanges, value: string): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    if (value === "other") return this.saveGroup(r, true);
    try {
      await paneSavedReveal(pane.id, r.repo);
    } catch (err) {
      notifyError("Could not show the folder", err, { source: "workspace-drawer" });
    }
  }

  /** Save `r` to a folder: one chosen now (`choose`), else where it was saved last. */
  async saveGroup(r: RepoChanges, choose: boolean, dest: string | null = null, replace: string[] = []): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    let to = dest;
    if (choose && to === null) {
      try {
        const picked = await openDialog({ directory: true, multiple: false, title: `Save ${r.name} to a folder` });
        if (picked === null || Array.isArray(picked)) return;
        to = picked;
      } catch (err) {
        notifyError("Could not choose a folder", err, { source: "workspace-drawer" });
        return;
      }
    }
    this.saving = new Map(this.saving).set(r.repo, { done: 0, total: 0 });
    try {
      const res: SaveResult = await paneSaveFiles(pane.id, r.repo, to, replace);
      if (res.differs.length > 0) {
        this.replaceAsk = { group: r, dest: res.dest, differs: res.differs };
        return;
      }
      const n = savedNotice(r.name, res.dest, res.saved, res.same, res.left_out, res.skipped, this.home);
      const id = pane.id;
      notify({
        tone: res.skipped.length > 0 ? "warning" : "success",
        title: n.title,
        detail: res.note ? `${res.note} ${n.detail}` : n.detail,
        action: { label: revealLabel(isMac() ? "mac" : isWindows() ? "windows" : "linux"), run: () => void paneSavedReveal(id, r.repo).catch((err: unknown) => notifyError("Could not show the folder", err, { source: "workspace-drawer" })) },
        source: "workspace-drawer"
      });
      void this.refreshFiles();
    } catch (err) {
      notifyError(`Could not save ${r.name}`, err, { source: "workspace-drawer" });
    } finally {
      const next = new Map(this.saving);
      next.delete(r.repo);
      this.saving = next;
    }
  }

  private replaceClosed(value: string): void {
    const ask = this.replaceAsk;
    this.replaceAsk = null;
    if (!ask) return;
    const parent = ask.dest.replace(/[\\/][^\\/]*$/, "");
    if (value === "replace") void this.saveGroup(ask.group, true, parent, ask.differs);
    else if (value === "other") void this.saveGroup(ask.group, true);
  }

  private renderReplace() {
    const a = this.replaceAsk;
    const n = a?.differs.length ?? 0;
    return html`<nsb-dialog
      class="replace"
      heading=${a ? `${shortHome(a.dest, this.home)} has other copies of ${n} ${n === 1 ? "file" : "files"}` : ""}
      .open=${a !== null}
      @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.replaceClosed(e.detail.value)}
    >
      Replace them with the sandbox's, or choose another folder. Files that are only there stay, and nothing is deleted.
      <div slot="body"><ul class="differs">${(a?.differs ?? []).slice(0, 8).map((d) => html`<li>${d}</li>`)}${n > 8 ? html`<li>and ${n - 8} more</li>` : nothing}</ul></div>
      <nsb-button slot="actions" data-close="other">Choose another</nsb-button>
      <nsb-button slot="actions" variant="filled" data-close="replace">Replace the files that differ</nsb-button>
    </nsb-dialog>`;
  }

  private renderFiles() {
    if (this.filesError) return html`<p class="note">${this.filesError}</p>`;
    const groups = this.groups;
    const project = this.pane?.project ?? null;
    // A folder without Git: one list with no row.
    if (groups && groups.length === 1 && groups[0].kind === "Files") {
      const g = groups[0];
      const why = g.pr_off ? html`<p class="note">${g.pr_off}</p>` : nothing;
      if (g.files.length === 0) return html`<p class="note">${FOLDER_NO_CHANGES}</p>${why}`;
      return html`<div class="list">${g.files.map((f) => this.renderFile(g.repo, f))}</div>${why}`;
    }
    if (groups && groups.some((g) => g.kind === "Guest")) return html`${groups.map((g) => this.renderGuest(g, project))}`;
    if (groups) return html`${groups.map((g) => this.renderGroup(g, project))}`;
    if (this.files.length === 0) return html`<p class="note">${this.pane?.folder ? FOLDER_NO_CHANGES : "No uncommitted changes."}</p>`;
    // Before the start of a clone is known: the files, not shown one by one yet.
    return html`<div class="list">
      ${this.files.map((f) => {
        const { add, del } = counts(f);
        return html`<div class="file plain">
          <span class="st ${f.status === "?" ? "Q" : f.status}" title=${statusName(f.status)} aria-label=${statusName(f.status)}>${f.status}</span>
          ${shortPath(f.path)}
          ${add || del ? html`<span class="delta">${add ? html`<span class="add">${add}</span>` : nothing}${add && del ? " " : ""}${del ? html`<span class="del">${del}</span>` : nothing}</span>` : nothing}
        </div>`;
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
      ${this.screen !== "panel"
        ? html`<nsb-branch-changes
            .paneId=${pane.id}
            .repo=${this.screen.repo}
            .openFile=${this.openFile}
            @nsb-back=${() => (this.screen = "panel")}
            @nsb-create-pr=${() => this.screen !== "panel" && (this.prFor = { repo: this.screen.repo, draft: false })}
          ></nsb-branch-changes>`
        : nothing}
      <!-- Hidden, not removed, on the Changes screen: staged ticks in Skills and MCP servers stay. -->
      <div class="body" ?hidden=${this.screen !== "panel"} @nsb-pending=${(e: CustomEvent<SectionPending>) => this.onPending(e)}>
        ${createFailed(pane) || pane.agent === null || pane.mode === "Headless"
          ? nothing
          : html`<nsb-sandbox-sessions
              class="sessions"
              .paneId=${pane.id}
              .paneName=${pane.display_name ?? pane.agent ?? pane.sandbox}
              .agent=${pane.agent}
              .status=${pane.status.kind}
              .stopped=${pane.status.kind === "Stopped"}
              .active=${this.active && this.screen === "panel"}
            ></nsb-sandbox-sessions>`}
        ${createFailed(pane)
          ? nothing
          : html`<nsb-sandbox-skills class="skills" variant="panel" shared-bar .acting=${this.acting()} .sandbox=${pane.sandbox} .status=${pane.status.kind} .active=${this.active}></nsb-sandbox-skills>
              <nsb-sandbox-mcp class="mcp" variant="panel" shared-bar .acting=${this.acting()} .sandbox=${pane.sandbox} .status=${pane.status.kind} .active=${this.active}></nsb-sandbox-mcp>`}
        <section class="files" aria-label="Changed files">
          <nsb-disclosure heading="Changed files" .count=${this.groups ? this.groups.reduce((n, g) => n + g.files.length, 0) : this.files.length} persist="panel.files">
            <nsb-icon-button slot="actions" label="Refresh changed files" @click=${() => void this.loadFiles(true)}>${barIcon("refresh")}</nsb-icon-button>
            ${this.renderFiles()}
          </nsb-disclosure>
        </section>
      </div>
      ${this.renderChanges(pane)} ${this.renderUpload()} ${this.renderBar(pane)} ${this.renderSheets(pane)} ${this.renderConfirm()}
      ${this.renderRestart()} ${this.renderReplace()}
      <nsb-pr-dialog
        .paneId=${pane.id}
        .repo=${this.prFor?.repo ?? ""}
        .draft=${this.prFor?.draft ?? false}
        .open=${this.prFor !== null}
        @nsb-pr-closed=${() => (this.prFor = null)}
        @nsb-pr-created=${() => void this.refreshFiles()}
      ></nsb-pr-dialog>
    `;
  }
}

customElements.define("nsb-ws-drawer", NsbWsDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-drawer": NsbWsDrawer;
  }
}
