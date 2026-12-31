import { LitElement, html, nothing } from "lit";
import { ProjectNames, projectName, projectOf, repositoriesOf } from "../projects";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { RepoChanges } from "../ipc/bindings/RepoChanges";
import { openUrl } from "@tauri-apps/plugin-opener";
import "./nsb-agent-icon";
import "./nsb-sandbox-mcp";
import type { NsbSandboxMcp } from "./nsb-sandbox-mcp";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { Pane } from "../ipc/bindings/Pane";
import type { SandboxEnv } from "../ipc/bindings/SandboxEnv";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import {
  onPaneFiles,
  paneChangedFiles,
  paneDiff,
  sandboxAction,
  toApiError
} from "../ipc/client";
import { sandboxEnvGet, storeList } from "../ipc/env";
import { bytes, cpuTitle, memTitle } from "../format";
import { uploadBlocked } from "../drawer";
import { canStart, createFailed } from "../panes";
import { statusLine } from "../sandbox-drawer";
import { blocked, busyReason, isStopped, type Control, endsWith, restartConfirm, restartEnds, snapshotLost, snapshotted } from "../sandboxes";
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
import { CONFIRM_IDLE, failedTitle, renderConfirmDialog, runStaying, type Confirm, type ConfirmRun } from "./confirm-dialog";
import { askDelete } from "./delete-sandbox";
import { barIcon, kitIcon, type BarIconName } from "./icons";
import "./nsb-drawer-snapshots";
import "./nsb-panel-details";
import "./nsb-panel-env";
import type { EnvChangedDetail } from "./nsb-panel-env";
import { endsNote } from "./nsb-ends-note";
import "./nsb-sandbox-sessions";
import "./nsb-artifact-dialog";
import type { NsbArtifactDialog } from "./nsb-artifact-dialog";
import "./nsb-sandbox-artifacts";
import "./nsb-sandbox-skills";
import type { NsbSandboxSkills } from "./nsb-sandbox-skills";
import "./nsb-branch-changes";
import "./nsb-pr-dialog";
import { onSaveProgress, paneSaveCancel, paneSavedReveal, paneSaveFiles, panePushBranch, paneRepos } from "../ipc/branch";
import type { SaveProgress } from "../ipc/bindings/SaveProgress";
import type { SaveResult } from "../ipc/bindings/SaveResult";
import { homeDir } from "@tauri-apps/api/path";
import { isMac, isWindows } from "../keymap";
import { branchUrl, counts, groupTitle, onlyNote, OUTPUTS_SHOWN, outputName, outputsNote, panelSections, revealLabel, rowNote, savedNotice, shortHome, statusName, totals, type OutputFile } from "../changed-files";
import { shortPath } from "../path-parts";
import type { FileTarget } from "./nsb-editor-view";
import { changesBar, changesRestartTitle, savedTitle, type Applied, type SectionPending } from "../panel-changes";
import { RESTART_BODY, RESTART_TO_LOAD, unappliedText } from "../skill-picks";
import { wsDrawerStyles } from "./ws-drawer.styles";
import { shareControl } from "./share-control";

/** Detail of `nsb-show`: text for the workspace's output area. */
export interface ShowDetail {
  text: string;
  error: boolean;
}

/** Detail of `nsb-panel-action`: what the Workspace does for the panel (Kill confirms there, Start is the pane's). */
export interface PanelActionDetail {
  action: "kill" | "start";
  id: number;
}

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

/** Detail of `nsb-open-file`: a file for the editor drawer (sketch 3s / 3t). */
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
 * - Sections that fold (the kit `nsb-disclosure`, each remembered:
 *   `panel.sessions`, `panel.skills`, `panel.mcp`, `panel.outputs`,
 *   `panel.changes`), sketch 3f–3h, 3k, 3r:
 *   - **Sessions:** `nsb-sandbox-sessions`, the pane's saved conversations
 *     (Attach switches the pane to one, Delete removes one after a
 *     confirm); not for a shell, a headless pane or a create that failed.
 *   - **Skills:** `nsb-sandbox-skills`, the skill picker on the sandbox's
 *     picks (not for a create that failed).
 *   - **MCP servers:** `nsb-sandbox-mcp`, the MCP picker on the sandbox's
 *     store servers and its sandbox.yml's.
 *   - **Outputs:** the files outside Git (folders without Git, a project's
 *     files beside its repositories, a sandbox with no project), newest
 *     first: icon and name (the folder only where names collide), five
 *     rows then Show more (N); a click shows the file beside the panel
 *     (`nsb-open-file`, the Workspace's `nsb-editor-view`, sketch 3s / 3t); a
 *     sandbox with no project keeps Save on each top folder.
 *   - **Changes:** one row for each Git repository (`pane_repos`, sketches
 *     3o / 3p / 3r): name, +/−, Create PR or Open PR #n with a menu: draft,
 *     Push branch only, Open on GitHub, Copy branch name; no file list: a
 *     click opens its Changes screen.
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
 * - **Artifacts:** `nsb-sandbox-artifacts`, the files the sandbox was given
 *   (from the library or only here); an output has Keep in library.
 * - **Actions bar:** Diff (the workspace output), Env (the Env sheet: `nsb-panel-env`, the sandbox picker on what
 *   it uses from the Secrets and Environment stores). Under
 *   [`NARROW_PANEL`] px: icons only, with tooltips.
 *
 * Fires `nsb-show` (ShowDetail), `nsb-panel-action` (PanelActionDetail),
 * `nsb-panel-conversation` (from Sessions: PanelConversationDetail),
 * `nsb-open-sandbox` (detail: the sandbox name) and, from the Env sheet,
 * `nsb-recreated`; every outcome is a notification (`notify`).
 */
export class NsbWsDrawer extends LitElement {
  /** Draws again when a project is renamed. */
  protected readonly names = new ProjectNames(this);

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
    allOutputs: { state: true },
    openFile: { attribute: false },
    env: { state: true },
    store: { state: true },
    pendings: { state: true },
    applying: { state: true },
    restartAsk: { state: true },
    sheet: { state: true },
    confirm: { state: true },
    confirmRun: { state: true },
    acted: { state: true },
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
  /** Show all outputs, not the first few. */
  allOutputs = false;
  /** The file the editor drawer shows: its row is marked. */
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
  /** A confirm that stays open while it runs (Delete): how far, or its error. */
  confirmRun: ConfirmRun = CONFIRM_IDLE;
  /** The title action asked for on a sandbox, until its call answers. */
  acted: { name: string; action: SandboxAction } | null = null;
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
  private unlistenFiles: UnlistenFn | null = null;

  static styles = wsDrawerStyles;

  connectedCallback(): void {
    super.connectedCallback();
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

  /** Why the sandbox can't be restarted or recreated now: the app acts on it. */
  private acting(): string | null {
    return this.row ? busyReason(this.row) : null;
  }

  /** Why no file can be put into the sandbox: the runtime can't, or the guest doesn't answer now (paused, stopping, not running). */
  private filesOff(): string | null {
    return uploadBlocked(this.capabilities) ?? (this.row ? blocked("guest", this.row) : null);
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
      this.allOutputs = false;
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

  /** Show `path` of `repo` beside the panel (a second click closes it). */
  /** An output's Keep in library. */
  private async keepOutput(o: OutputFile): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    await this.renderRoot.querySelector<NsbArtifactDialog>("nsb-artifact-dialog.keep")?.openKeep(pane.sandbox, o.path, { pane: pane.id, repo: o.repo });
  }

  private openOne(repo: string, path: string): void {
    this.dispatchEvent(new CustomEvent<OpenFileDetail>("nsb-open-file", { detail: { repo, path, reference: null }, bubbles: true, composed: true }));
  }

  /** Put the focus on the row of `path` of `repo` (the editor drawer closed). */
  focusFile(repo: string, path: string): void {
    const rows = this.renderRoot.querySelectorAll<HTMLButtonElement>("button.outf");
    [...rows].find((b) => b.dataset.repo === repo && b.dataset.path === path)?.focus();
  }

  /**
   * A repository's split button, here or in the editor's commit bar:
   * `create` opens Create PR, else an item of its menu (`prMenu`).
   */
  share(repo: string, value: string): void {
    const r = this.groups?.find((g) => g.repo === repo);
    if (!r) return;
    if (value === "create") this.prFor = { repo, draft: false };
    else void this.onGroupMenu(r, value);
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

  /** A title icon or a More menu item. */
  async onMenu(value: string): Promise<void> {
    const pane = this.pane;
    if (!pane) return;
    const name = pane.sandbox;
    switch (value) {
      case "restart":
        this.confirm = restartConfirm(name, this.row, () => this.restartFor(name)) ?? {
          title: `Restart ${name}?`,
          body: "The sandbox stops and starts again. What the agent is doing now ends; its files and conversations stay.",
          label: "Restart",
          run: () => this.restartFor(name)
        };
        return;
      case "pause":
      case "resume":
        await this.act(name, value);
        return;
      case "start":
        this.emit("start", pane.id);
        return;
      case "delete":
        await askDelete({ row: (n) => (this.row?.name === n ? this.row : null), ask: (c) => (this.confirm = c), track: (n, a, fn) => this.track(n, a, fn), source: "workspace-drawer" }, name);
        return;
      case "stop":
        this.confirm = {
          title: `Stop ${name}?`,
          body: `The sandbox shuts down and its terminal session ends. Its project clone and branch are kept; Start it again from Sandboxes.${snapshotLost(this.row)}`,
          ends: endsWith(this.row),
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
    if (!c || this.confirmRun.busy !== null) return;
    if (value === "confirm" && c.stay) {
      // The run may have asked something else (work that could not be saved).
      if ((await runStaying(c, (s) => (this.confirmRun = s))) && this.confirm === c) this.confirm = null;
      return;
    }
    this.confirm = null;
    this.confirmRun = CONFIRM_IDLE;
    const run = value === "confirm" ? c.run : value === "alt" ? c.alt?.run : undefined;
    if (!run) return;
    try {
      await run();
    } catch (err) {
      notifyError(failedTitle(c), err, { source: "workspace-drawer" });
    }
  }

  /** Run `fn`, its title action busy meanwhile. */
  private async track<T>(name: string, action: SandboxAction, fn: () => Promise<T>): Promise<T> {
    const mine = { name, action };
    this.acted = mine;
    try {
      return await fn();
    } finally {
      if (this.acted === mine) this.acted = null;
    }
  }

  /** Pause, Resume: at once; a failure is a notification. */
  private async act(name: string, action: "pause" | "resume"): Promise<void> {
    try {
      await this.track(name, action, () => sandboxAction(name, action));
    } catch (err) {
      notifyError(`Could not ${action} ${name}`, err, { source: "workspace-drawer" });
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

  /** What it is doing instead of running (its uptime is in Details). */
  private doing(): string | null {
    const row = this.row;
    if (!row || !(row.state === "paused" || snapshotted(row) || busyReason(row))) return null;
    return statusLine(row, null, 0)[0]?.text ?? null;
  }

  private menuItems(): MenuEntry[] {
    const row = this.row;
    const off = (control: Control) => {
      const why = row ? blocked(control, row) : null;
      return why ? { disabled: true, title: why } : {};
    };
    const stopped = row !== null && isStopped(row);
    return [
      // A stopped one's Kill closes its pane.
      { value: "kill", label: "Kill", icon: kitIcon("x"), danger: true, ...(stopped ? {} : off("kill")) },
      { separator: true },
      ...(this.has("snapshots") ? [{ value: "snapshots", label: "Snapshots", icon: kitIcon("snapshot") }] : []),
      { value: "sandboxes", label: "Open in Sandboxes", icon: kitIcon("open") },
      { value: "copy", label: "Copy name", icon: kitIcon("copy") }
    ];
  }

  /** The title's icons, by the state the sandbox is in, as in the web app: Pause or Resume, Restart, Stop, Delete; Start for a stopped one. */
  private titleActions(pane: Pane): { value: string; label: string; icon: BarIconName; off: string | null; busy: boolean }[] {
    const row = this.row;
    // A failed create has no sandbox to act on.
    if (createFailed(pane)) return [];
    const why = (control: Control) => (row ? blocked(control, row) : null);
    const busy = (action: SandboxAction) => this.acted?.name === pane.sandbox && this.acted.action === action;
    const item = (value: string, label: string, icon: BarIconName, control: SandboxAction, off = why(control)) => ({ value, label, icon, off, busy: busy(control) });
    const remove = item("delete", "Delete", "trash", "remove");
    if (row ? isStopped(row) : pane.status.kind === "Stopped") return [...(canStart(pane) ? [{ value: "start", label: "Start", icon: "play" as const, off: null, busy: false }] : []), remove];
    const paused = row?.state === "paused" || row?.state === "resuming";
    const pause = this.has("pause") ? why("pause") : "Pause needs a newer runtime";
    return [
      paused ? item("resume", "Resume", "play", "resume") : item("pause", "Pause", "pause", "pause", pause),
      item("restart", "Restart", "reset", "restart"),
      item("stop", "Stop", "stop", "stop"),
      remove
    ];
  }

  private renderTitleActions(pane: Pane) {
    return this.titleActions(pane).map(
      (a) => html`<nsb-icon-button size="sm" class="act" data-action=${a.value} label="${a.label} ${pane.sandbox}" tip=${a.label} ?disabled=${a.off !== null || a.busy} title=${a.off ?? nothing} @click=${() => void this.onMenu(a.value)}
        >${a.busy ? html`<nsb-progress circular plain size="14" label="${a.label}"></nsb-progress>` : barIcon(a.icon)}</nsb-icon-button
      >`
    );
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
    const doing = this.doing();
    const id = projectOf({ ...pane, name: pane.sandbox });
    const project = id ? projectName(id) : null;
    return html`<section class="summary" aria-label="Summary">
      <div class="line top">
        ${this.width < NARROW_PANEL ? nothing : html`<nsb-agent-icon .agent=${pane.agent ?? null}></nsb-agent-icon>`}
        <nsb-status-dot tone=${panelTone(pane, this.row)} label=${this.row?.state ?? pane.status.kind.toLowerCase()}></nsb-status-dot>
        <span class="name" title=${pane.sandbox}>${name}</span>
        <span class="acts">${this.renderTitleActions(pane)}</span>
        <nsb-menu label="Sandbox actions" align="end" .items=${this.menuItems()} @select=${(e: CustomEvent<{ value: string }>) => void this.onMenu(e.detail.value)}>
          <nsb-icon-button slot="trigger" size="sm" label="More actions for ${pane.sandbox}" tip="More">${barIcon("more")}</nsb-icon-button>
        </nsb-menu>
      </div>
      <div class="line where">
        ${project ? html`<span class="proj" title=${this.whereFrom(pane).join("\n")}>${project}</span>` : html`<span class="proj mono">${pane.sandbox}</span>`}
        ${this.renderWhere(pane)}
        ${pane.model ? html`<nsb-chip title=${pane.model}>${pane.model}</nsb-chip>` : nothing}
        ${pane.mode === "Headless" ? html`<nsb-chip>headless</nsb-chip>` : nothing}
        ${doing ? html`<span class="up">${doing}</span>` : nothing}
      </div>
      ${this.renderMeters()}
    </section>`;
  }

  /** The folders or repositories it works in. */
  private whereFrom(pane: Pane): readonly string[] {
    if (pane.folders.length > 0) return pane.folders;
    const several = this.row ? repositoriesOf(this.row) : [];
    return several.length > 0 ? several : [pane.project ?? ""];
  }

  /** The summary's second line after the project: its repositories, or its branch and what kind of place it is. */
  private renderWhere(pane: Pane) {
    const repos = (this.groups ?? []).filter((g) => g.kind !== "Files");
    if (repos.length > 1) return html`<span aria-hidden="true">·</span><span>${repos.length} repositories</span>`;
    const one = repos[0];
    if (pane.folders.length > 0) return html`<span aria-hidden="true">·</span><nsb-chip title=${pane.folders.join("\n")}>${pane.folders.length} folders</nsb-chip>`;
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

  /** An output's row: a click shows it beside the panel (sketch 3r). */
  private renderOutput(o: OutputFile, all: readonly OutputFile[]) {
    const on = this.openFile?.repo === o.repo && this.openFile.path === o.path && this.openFile.reference === null;
    const { name, folder } = outputName(o.path, all);
    const off = this.filesOff();
    return html`<div class="outr">
      <button class="outf ${on ? "on" : ""}" aria-pressed=${on ? "true" : "false"} data-repo=${o.repo} data-path=${o.path} title=${o.path} @click=${() => this.openOne(o.repo, o.path)}>
        ${barIcon("file")}<span class="nm">${name}</span>${folder ? html`<span class="in">${folder}</span>` : nothing}
      </button>
      <nsb-icon-button size="sm" label="Keep ${name} in the library" tip="Keep" ?disabled=${off !== null} title=${off ?? nothing} @click=${() => void this.keepOutput(o)}>${barIcon("bookmark")}</nsb-icon-button>
    </div>`;
  }

  /** A repository's actions: Open PR #n, else Create PR, with the menu of the rest. */
  private renderShare(r: RepoChanges) {
    return shareControl(r, { busy: this.pushing === r.repo, create: () => this.share(r.repo, "create"), menu: (value) => this.share(r.repo, value) });
  }

  /** A repository's row: its name, totals and Create PR; a click opens its Changes screen (sketch 3r). */
  private renderChange(r: RepoChanges) {
    const { add, del } = totals(r.added, r.removed);
    const tot = html`<span class="tot">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span>`;
    return html`<div class="group">
      <div class="brow repo ${this.width < NARROW_PANEL ? "narrow" : ""}">
        <button class="bmain" title=${groupTitle(r)} @click=${() => (this.screen = { repo: r.repo })}>
          ${barIcon("fork")}<span class="nm">${r.name}</span>${r.on_default ? html`<span class="on">On ${r.branch}</span>` : nothing}${tot}
        </button>
        ${r.error ? nothing : this.renderShare(r)}
      </div>
      ${r.error ? html`<p class="note" role="alert">${r.error}</p>` : nothing}
      ${rowNote(r) ? html`<p class="note why">${withCode(rowNote(r) ?? "")}</p>` : nothing}
    </div>`;
  }

  /** A top folder of a sandbox with no project (sketch 3l / 3m): its row with Save and where it is; its files are in the list of outputs. */
  private renderGuest(r: RepoChanges) {
    if (r.error) return html`<p class="note">${r.error}</p>`;
    if (r.files.length === 0 && r.repo === "") return html`<p class="note">${GUEST_NONE}</p>`;
    const { add, del } = totals(r.added, r.removed);
    const busy = this.saving.get(r.repo);
    const label = r.saved_to ? "Save again" : "Save";
    const items = r.saved_to
      ? [
          { value: "other", label: "Choose another folder" },
          { value: "reveal", label: revealLabel(isMac() ? "mac" : isWindows() ? "windows" : "linux") }
        ]
      : [];
    return html`<div class="group">
      <div class="brow repo onlyin ${this.width < NARROW_PANEL ? "narrow" : ""}">
        <span class="bmain" title=${r.name}>${barIcon("folder")}<span class="nm">${r.name}</span><span class="tot">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span></span>
        <span class="share">
          <nsb-button size="sm" class=${items.length > 0 ? "join" : ""} ?loading=${busy !== undefined} ?disabled=${busy !== undefined} title="Copy ${r.name} to a folder on this computer" @click=${() => void this.saveGroup(r, r.saved_to === null)}>${label}</nsb-button>
          ${items.length > 0
            ? html`<nsb-menu label="More ways to save ${r.name}" align="end" .items=${items} @select=${(e: CustomEvent<{ value: string }>) => void this.onSaveMenu(r, e.detail.value)}>
                <nsb-icon-button slot="trigger" size="sm" class="join" label="More ways to save" tip="More" title="More ways to save">${barIcon("chev")}</nsb-icon-button>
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
    </div>`;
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
      <nsb-button slot="actions" variant="filled" data-close="replace">Replace files</nsb-button>
    </nsb-dialog>`;
  }

  /** The Outputs section's rows: five, then Show more (N). */
  private renderOutputs(outputs: OutputFile[]) {
    const shown = this.allOutputs ? outputs : outputs.slice(0, OUTPUTS_SHOWN);
    const more = outputs.length - shown.length;
    return html`<div class="list">${shown.map((o) => this.renderOutput(o, outputs))}</div>
      ${more > 0 ? html`<button class="more" @click=${() => (this.allOutputs = true)}>Show more (${more})</button>` : nothing}`;
  }

  /** The panel's Outputs and Changes sections (sketch 3r); no groups yet: the plain list. */
  private renderFiles() {
    if (this.filesError) {
      return html`<section class="files chgs" aria-label="Changes">
        <nsb-disclosure quiet heading="Changes" .count=${0} persist="panel.changes">${kitIcon("pr", "icon")}
          <nsb-icon-button slot="actions" label="Refresh changes" @click=${() => void this.loadFiles(true)}>${barIcon("refresh")}</nsb-icon-button>
          <p class="note">${this.filesError}</p>
        </nsb-disclosure>
      </section>`;
    }
    const groups = this.groups;
    if (groups) {
      const { outputs, changes } = panelSections(groups);
      const guests = groups.filter((g) => g.kind === "Guest");
      const lone = groups.length === 1 && groups[0].kind === "Files" ? groups[0] : null;
      const refresh = (what: string) => html`<nsb-icon-button slot="actions" label="Refresh ${what}" tip="Refresh" @click=${() => void this.loadFiles(true)}>${barIcon("refresh")}</nsb-icon-button>`;
      const none = outputs.length === 0 && changes.length === 0;
      const cut = outputsNote(groups, outputs.length);
      return html`
        ${outputs.length > 0 || guests.length > 0 || lone
          ? html`<section class="files outs" aria-label="Outputs">
              <nsb-disclosure quiet heading="Outputs" .count=${outputs.length} persist="panel.outputs">${kitIcon("file", "icon")}
                ${refresh("outputs")} ${guests.map((g) => this.renderGuest(g))}
                ${outputs.length > 0 ? this.renderOutputs(outputs) : lone ? html`<p class="note">${FOLDER_NO_CHANGES}</p>` : nothing}
                ${cut ? html`<p class="note why">${cut}</p>` : nothing}
                ${lone?.pr_off ? html`<p class="note">${lone.pr_off}</p>` : nothing}
              </nsb-disclosure>
            </section>`
          : nothing}
        ${changes.length > 0
          ? html`<section class="files chgs" aria-label="Changes">
              <nsb-disclosure quiet heading="Changes" .count=${changes.length} persist="panel.changes">${kitIcon("pr", "icon")}
                ${refresh("changes")} ${changes.map((g) => this.renderChange(g))}
              </nsb-disclosure>
            </section>`
          : nothing}
        ${none && guests.length === 0 && !lone ? html`<section class="files"><p class="note">No changes yet.</p></section>` : nothing}
      `;
    }
    if (this.files.length === 0) return html`<section class="files"><p class="note">${this.pane?.folder ? FOLDER_NO_CHANGES : "No uncommitted changes."}</p></section>`;
    // Before the start of a clone is known: the files, not shown one by one yet.
    return html`<section class="files chgs" aria-label="Changes"><nsb-disclosure quiet heading="Changes" .count=${this.files.length} persist="panel.changes">${kitIcon("pr", "icon")}<nsb-icon-button slot="actions" label="Refresh changes" @click=${() => void this.loadFiles(true)}>${barIcon("refresh")}</nsb-icon-button><div class="list">
      ${this.files.map((f) => {
        const { add, del } = counts(f);
        return html`<div class="file plain">
          <span class="st ${f.status === "?" ? "Q" : f.status}" title=${statusName(f.status)} aria-label=${statusName(f.status)}>${f.status}</span>
          ${shortPath(f.path)}
          ${add || del ? html`<span class="delta">${add ? html`<span class="add">${add}</span>` : nothing}${add && del ? " " : ""}${del ? html`<span class="del">${del}</span>` : nothing}</span>` : nothing}
        </div>`;
      })}
    </div></nsb-disclosure></section>`;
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
    return html`<div class="bar ${this.width < NARROW_PANEL ? "narrow" : ""}" role="toolbar" aria-label="Sandbox actions">
      ${pane.folder
        ? this.renderAction("diff", "Diff", "Works directly in the folder: no clone to diff", () => undefined, true)
        : this.renderAction("diff", "Diff", "Show the diff of this sandbox's work", () => void this.viewDiff(pane.id))}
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
      ${RESTART_BODY}${restartEnds(endsWith(this.row))}${snapshotLost(this.row)} ${endsNote(endsWith(this.row))}
      <nsb-button slot="actions" data-close="later">Later</nsb-button>
      <nsb-button slot="actions" variant="filled" data-close="restart" ?disabled=${this.acting() !== null} title=${this.acting() ?? nothing}>Restart now</nsb-button>
    </nsb-dialog>`;
  }

  private renderConfirm() {
    return renderConfirmDialog(this, this.confirm, (_ok, value) => void this.confirmClosed(value), this.confirmRun);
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
          : html`<nsb-sandbox-skills class="skills" variant="panel" shared-bar .acting=${this.acting()} .sandbox=${pane.sandbox} .status=${pane.status.kind} .ends=${this.row?.ends_with_run ?? null} .active=${this.active}></nsb-sandbox-skills>
              <nsb-sandbox-mcp class="mcp" variant="panel" shared-bar .acting=${this.acting()} .sandbox=${pane.sandbox} .status=${pane.status.kind} .ends=${this.row?.ends_with_run ?? null} .active=${this.active}></nsb-sandbox-mcp>`}
        ${createFailed(pane)
          ? nothing
          : html`<nsb-sandbox-artifacts
              class="artifacts"
              .sandbox=${pane.sandbox}
              .blocked=${this.filesOff()}
              ?prompt=${pane.mode !== "Headless"}
              ?narrow=${this.width < NARROW_PANEL}
              .active=${this.active && this.screen === "panel"}
              @nsb-confirm=${(e: CustomEvent<Confirm>) => this.onConfirmRequest(e)}
            ></nsb-sandbox-artifacts>`}
        ${this.renderFiles()}
        ${createFailed(pane) ? nothing : html`<nsb-panel-details class="details" .sandbox=${pane.sandbox} .row=${this.row} .active=${this.active && this.screen === "panel"}></nsb-panel-details>`}
      </div>
      ${this.renderChanges(pane)} ${this.renderBar(pane)} ${this.renderSheets(pane)} ${this.renderConfirm()}
      ${this.renderRestart()} ${this.renderReplace()}
      <nsb-artifact-dialog class="keep"></nsb-artifact-dialog>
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
