import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules, problem } from "../validation";
import {
  toApiError,
  volumeBrowse,
  volumeCopy,
  volumeCreate,
  volumeCreateShared,
  volumeList,
  volumeRemove,
  volumeRestore,
  volumeSave,
  volumeVersions
} from "../ipc/client";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { VolumeRow } from "../ipc/bindings/VolumeRow";
import type { VolumeVersion } from "../ipc/bindings/VolumeVersion";
import { lastSaved, sizeQuota, volumeBacking, volumeKind, volumeSummary } from "../drawer";
import { ago } from "../format";
import { projectName } from "../new-agent";
import { drawerStyles } from "./drawer.styles";
import { BAR_ICONS, barIcon, kitIcon } from "./icons";
import "@nanosandbox/ui/banner";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/skeleton";
import "@nanosandbox/ui/text-field";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { isStopped } from "../sandboxes";
import { bulkNotice, count, keepShown, listNames, nothingNotice, shortList, removable, runBulk, skippedLine, type BulkTarget, type Noun } from "../bulk";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import { CONFIRM_IDLE, renderConfirmDialog, runStaying, type Confirm, type ConfirmRun } from "./confirm-dialog";

const VOLUME: Noun = ["volume", "volumes"];

/** The running sandboxes that mount `v` (`mounted_in` is `sandbox:/guest/path`). */
export function runningMounts(v: VolumeRow, sandboxes: readonly SandboxRow[]): string[] {
  const running = new Set(sandboxes.filter((s) => !isStopped(s)).map((s) => s.name));
  return [...new Set(v.mounted_in.map((m) => m.split(":")[0]))].filter((n) => running.has(n));
}

/** Column widths (%) of the sketch's Volumes table (screen 5; the first is the bulk-delete checkbox). */
export const VOLUME_COLUMNS = [2.5, 21, 20, 15.5, 22, 10, 9] as const;

/** Why `name` cannot be created ("" when it can): empty, invalid, or a listed volume's name. */
export function volumeNameError(name: string, rows: readonly VolumeRow[]): string {
  if (name === "") return "Type a volume name";
  const shape = problem(name, RULES.name);
  if (shape !== "") return shape;
  if (rows.some((r) => r.name === name)) return `A volume named ${name} already exists`;
  return "";
}

/** How the backend says the reused helper predates `host_volumes` (volumes.rs `OLD_HELPER`). */
export const OLD_HELPER_PREFIX = "The running runtime helper is older than this app";

/** An older helper is expected state, not a failure: a warning, not an error. */
export function isOldHelper(err: ApiError): boolean {
  return err.code === "Conflict" && err.message.startsWith(OLD_HELPER_PREFIX);
}

/** Said when the helper has volumes but no shared ones. */
export const NO_SHARED_TEXT = "The running runtime helper is older than this app and has no shared volumes. Restart the runtime helper to update it.";

/** The size of a new shared volume (GB), as the runtime gives a sandbox's own disk. It takes room only as it fills. */
const DEFAULT_SIZE_GB = "16";

/** A free name for a copy of `name` that the Name field takes: `shop-copy`, `shop-copy-2`, … */
export function copyName(name: string, rows: readonly VolumeRow[]): string {
  const base = `${name.replace(/[^A-Za-z0-9._-]+/g, "-").replace(/-+$/, "").slice(0, 54)}-copy`;
  let free = base;
  for (let n = 2; volumeNameError(free, rows) !== ""; n++) free = `${base}-${n}`;
  return free;
}

/** What the Remove confirm says of `v`. */
export function removeBody(v: VolumeRow): string {
  if (v.kind !== "shared") {
    const mounted = v.mounted_in.length > 0 ? ` It is mounted in ${v.mounted_in.join(", ")}.` : "";
    return `The volume and the data it owns are deleted; an existing folder that backs it is left in place.${mounted} This cannot be undone.`;
  }
  const users = [...new Set(v.mounted_in.map((m) => m.split(":")[0]))];
  const used = users.length > 0 ? ` ${listNames(users)} cannot start without it.` : "";
  const home = v.home_of !== null ? ` The next sandbox of ${projectName(v.home_of)} starts with a new, empty home.` : "";
  return `Its files and all its saved versions are deleted.${used}${home} This cannot be undone.`;
}

/** When and why a version was saved, for its row and its Restore. */
export function versionReason(v: VolumeVersion): string {
  return v.kept ? "Stays until the volume is removed" : "Saved when a sandbox stopped";
}

const fullDate = (ms: number) => new Date(ms).toLocaleString();

/** The skeleton waits this long before showing (a fast first load shows nothing). */
export const SKELETON_DELAY_MS = 300;

type Backing = "shared" | "managed" | "external";

const BACKINGS: SegmentedOption[] = [
  { value: "managed", label: "Managed" },
  { value: "external", label: "Existing folder" }
];
/** (Three segments have no room for "Existing folder".) */
const WITH_SHARED: SegmentedOption[] = [
  { value: "shared", label: "Shared" },
  { value: "managed", label: "Managed" },
  { value: "external", label: "My folder" }
];

const BACKING_HELP: Readonly<Record<Backing, string>> = {
  shared: "A disk with saved versions, for one writing sandbox at a time",
  managed: "A folder the runtime keeps under its volumes directory",
  external: "A folder you choose; removing the volume leaves it in place"
};

/** The Create volume dialog's state. */
interface CreateForm {
  name: string;
  backing: Backing;
  /** Existing folder: the chosen host folder. */
  dir: string | null;
  /** Shared: the size of the disk (GB), as typed. */
  size: string;
  /** Create was pressed: an empty name is flagged too. */
  tried: boolean;
  /** A server error, or a missing folder. */
  error: string;
}

/** The Copy dialog's state. */
interface CopyForm {
  of: string;
  name: string;
  busy: boolean;
  /** A server error. */
  error: string;
}

/** `name:state` of every sandbox: a change can change "Mounted in". */
function sandboxKey(rows: readonly SandboxRow[]): string {
  return rows
    .map((r) => `${r.name}:${r.state}`)
    .sort()
    .join(",");
}

/**
 * Volumes view (sketch screen 5, lower half): head "Volumes · N volumes ·
 * size" (after a successful read) with Create volume, then Name / Kind /
 * Size / Mounted in / Last saved / actions. A shared volume says whose home it
 * is and who writes to it; its menu saves a version, lists the versions (a
 * sheet, with Restore) and copies it. A volume on this device has Browse. Loading shows skeleton rows,
 * nothing yet the empty state, a failed read an error banner with Retry (an
 * older runtime helper: a warning). Create volume and Remove open dialogs
 * whose errors stay in them. The list reloads when the sandboxes change.
 * Hidden behind a warning when the runtime lacks the `volumes` capability; one
 * without `shared_volumes` shows the rest and says so.
 */
export class NsbVolumes extends LitElement {
  static properties = {
    capabilities: { attribute: false },
    sandboxes: { attribute: false },
    rows: { state: true },
    loaded: { state: true },
    slow: { state: true },
    loadError: { state: true },
    form: { state: true },
    creating: { state: true },
    createBusy: { state: true },
    picked: { state: true },
    confirm: { state: true },
    confirmRun: { state: true },
    saving: { state: true },
    copying: { state: true },
    copyOpen: { state: true },
    versionsOf: { state: true },
    versionsOpen: { state: true },
    versions: { state: true },
    versionsError: { state: true }
  };

  capabilities: string[] = [];
  /** Every sandbox (the shell's list): a change reloads "Mounted in". */
  sandboxes: SandboxRow[] = [];
  rows: VolumeRow[] = [];
  /** A read finished (successfully or not). */
  loaded = false;
  /** The first read is taking over {@link SKELETON_DELAY_MS}. */
  slow = false;
  /** The last read failed. */
  loadError: ApiError | null = null;
  /** The last create form (kept while its dialog fades out). */
  form: CreateForm | null = null;
  /** The Create volume dialog is open. */
  creating = false;
  /** A create is running. */
  createBusy = false;
  /** Names ticked for bulk delete. */
  picked: string[] = [];
  /** The Remove or bulk delete waiting for its confirm (one dialog for both). */
  confirm: Confirm | null = null;
  /** The confirm's progress, or its error (a refusal stays in the dialog). */
  confirmRun: ConfirmRun = CONFIRM_IDLE;

  /** Shared volumes a version is being saved of. */
  saving: string[] = [];
  /** The Copy dialog (kept while it fades out). */
  copying: CopyForm | null = null;
  copyOpen = false;
  /** The volume of the Versions sheet (kept while it slides out). */
  versionsOf: string | null = null;
  versionsOpen = false;
  /** Its versions, newest first; null until read. */
  versions: VolumeVersion[] | null = null;
  versionsError = "";

  private seenSandboxes: string | null = null;
  private slowTimer: ReturnType<typeof setTimeout> | undefined;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${bulkStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
      align-self: stretch;
      justify-self: stretch;
      position: relative;
    }
    .pagehead {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 14px 16px 10px;
    }
    h2 {
      margin: 0;
      font-size: 16px;
      font-weight: 600;
    }
    .sub {
      color: var(--text-muted);
      font-size: 12px;
    }
    .pagehead .r {
      margin-left: auto;
      display: flex;
      gap: 8px;
    }
    nsb-banner {
      margin: 0 16px 10px;
      border-radius: 8px;
    }
    .tablewrap {
      flex: 1;
      overflow: auto;
      padding: 0 4px;
      min-height: 0;
    }
    table {
      table-layout: fixed;
    }
    td:nth-child(n + 2):nth-child(-n + 6) {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .rowact {
      gap: 2px;
    }
    /* A second line in a cell: whose home it is, who writes to it. */
    .more {
      display: block;
      overflow: hidden;
      text-overflow: ellipsis;
      color: var(--text-muted);
      font-size: 11.5px;
    }
    .more.live {
      color: var(--ok);
    }
    nsb-sheet {
      --sheet-width: 440px;
    }
    .version {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 10px 0;
      border-bottom: 1px solid var(--border-subtle);
      font-size: 12.5px;
    }
    .version > div {
      flex: 1;
      min-width: 0;
    }
    .version .warn {
      color: var(--warn);
    }
    .sheet-note {
      margin: 0 0 8px;
      color: var(--text-muted);
      font-size: 12px;
    }
    .skel {
      padding: 6px 12px;
    }
    .skel .r {
      display: flex;
      gap: 24px;
      padding: 13px 0;
      border-bottom: 1px solid var(--border-subtle);
    }
    .skel nsb-skeleton:nth-child(1) {
      width: 12%;
    }
    .skel nsb-skeleton:nth-child(2) {
      width: 14%;
    }
    .skel nsb-skeleton:nth-child(3) {
      width: 10%;
    }
    .skel nsb-skeleton:nth-child(4) {
      width: 26%;
    }
    .blank {
      padding: 56px 16px;
      text-align: center;
      color: var(--text-muted);
      font-size: 12.5px;
    }
    .blank h3 {
      margin: 0 0 4px;
      color: var(--text);
      font-size: 15px;
      font-weight: 600;
    }
    .blank p {
      margin: 0 auto 14px;
      max-width: 420px;
    }
    nsb-dialog.create {
      --dialog-width: 560px;
    }
    .under {
      display: flex;
      justify-content: flex-end;
      padding: 0 0 8px;
    }
    .notice.in-form {
      margin-top: 8px;
    }
    svg.i[slot="icon"] {
      width: 14px;
      height: 14px;
    }
  `;

  get supported(): boolean {
    return this.capabilities.includes("volumes");
  }

  /** The helper has shared volumes. */
  get shares(): boolean {
    return this.capabilities.includes("shared_volumes");
  }

  connectedCallback(): void {
    super.connectedCallback();
    if (this.supported) void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    clearTimeout(this.slowTimer);
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("rows") || changed.has("picked")) {
      this.picked = keepShown(
        this.picked,
        this.rows.map((r) => r.name)
      );
    }
    if (changed.has("capabilities") && changed.get("capabilities") !== undefined && this.supported && !this.loaded) {
      void this.load();
    }
    if (changed.has("sandboxes")) {
      const key = sandboxKey(this.sandboxes);
      const was = this.seenSandboxes;
      this.seenSandboxes = key;
      // A sandbox started, stopped or went away: "Mounted in" may differ.
      if (was !== null && was !== key && this.supported && this.loaded) void this.load();
    }
  }

  /** Read the list; the first read shows skeleton rows once it takes over 300 ms. */
  async load(): Promise<void> {
    if (!this.loaded) {
      clearTimeout(this.slowTimer);
      this.slowTimer = setTimeout(() => (this.slow = true), SKELETON_DELAY_MS);
    }
    try {
      this.rows = await volumeList();
      this.loadError = null;
    } catch (err) {
      this.rows = [];
      this.loadError = toApiError(err);
    } finally {
      clearTimeout(this.slowTimer);
      this.slow = false;
      this.loaded = true;
    }
  }

  /** Open the Create volume dialog with a fresh form. */
  openCreate(): void {
    this.form = { name: "", backing: this.shares ? "shared" : "managed", dir: null, size: DEFAULT_SIZE_GB, tried: false, error: "" };
    this.creating = true;
  }

  /** Change the open Create volume form. */
  patchForm(p: Partial<CreateForm>): void {
    if (this.form) this.form = { ...this.form, ...p };
  }

  /** Existing folder: pick the host folder with the system folder picker. */
  async chooseFolder(): Promise<void> {
    if (this.createBusy) return;
    try {
      const picked = await openDialog({ directory: true, multiple: false, title: "Choose the folder that backs the volume" });
      if (typeof picked === "string") this.patchForm({ dir: picked, error: "" });
    } catch (err) {
      this.patchForm({ error: errorText(err) });
    }
  }

  /** Send the form once; errors stay in the dialog, success closes it. */
  async submitCreate(): Promise<void> {
    const f = this.form;
    if (!f || this.createBusy) return;
    const name = f.name.trim();
    if (volumeNameError(name, this.rows) !== "") {
      // The field shows why (an empty name only once Create was pressed).
      this.patchForm({ tried: true, error: "" });
      return;
    }
    if (f.backing === "shared" && problem(f.size, RULES.volumeSizeGb) !== "") return;
    const dir = f.backing === "external" ? f.dir : null;
    if (f.backing === "external" && dir === null) {
      this.patchForm({ error: "Choose the folder that backs the volume" });
      return;
    }
    this.createBusy = true;
    try {
      if (f.backing === "shared") await volumeCreateShared(name, Number(f.size));
      else await volumeCreate(name, null, dir);
      this.creating = false;
      const detail = f.backing === "shared" ? `Shared, ${f.size} GB` : dir === null ? "Managed by Nanosandbox" : `Backed by ${dir}`;
      notify({ tone: "success", title: `Volume ${name} created`, detail, source: "volumes" });
      await this.load();
    } catch (err) {
      this.patchForm({ error: errorText(err) });
    } finally {
      this.createBusy = false;
    }
  }

  /** Ask before removing `v`; a refusal (mounted by a running sandbox) stays in the dialog. */
  requestRemove(v: VolumeRow): void {
    this.ask({
      title: `Remove volume ${v.name}?`,
      body: removeBody(v),
      label: "Remove",
      stay: true,
      run: async () => {
        await volumeRemove(v.name);
        notify({ tone: "success", title: `Volume ${v.name} removed`, source: "volumes" });
        await this.load();
      }
    });
  }

  /** Save a version of a shared volume now; a sandbox that uses it goes on. */
  async save(name: string): Promise<void> {
    if (this.saving.includes(name)) return;
    this.saving = [...this.saving, name];
    try {
      const v = await volumeSave(name);
      notify({ tone: v.notice === null ? "success" : "warning", title: `Version of ${name} saved`, detail: v.notice ?? undefined, source: "volumes" });
      await this.reload(name);
    } catch (err) {
      notifyError(`Could not save a version of ${name}`, err, { source: "volumes" });
    } finally {
      this.saving = this.saving.filter((n) => n !== name);
    }
  }

  /** Something of `name` changed: read the list, and its versions when they are shown. */
  private async reload(name: string): Promise<void> {
    await Promise.all([this.load(), this.versionsOpen && this.versionsOf === name ? this.loadVersions(name) : undefined]);
  }

  /** Show the saved versions of a shared volume. */
  async openVersions(name: string): Promise<void> {
    this.versionsOf = name;
    this.versions = null;
    this.versionsOpen = true;
    await this.loadVersions(name);
  }

  private async loadVersions(name: string): Promise<void> {
    try {
      const versions = await volumeVersions(name);
      if (this.versionsOf !== name) return;
      this.versions = versions;
      this.versionsError = "";
    } catch (err) {
      if (this.versionsOf !== name) return;
      this.versions = [];
      this.versionsError = errorText(err);
    }
  }

  /** Ask before `name` goes back to `v`; what it holds now is saved first. */
  requestRestore(name: string, v: VolumeVersion): void {
    this.ask({
      title: `Restore ${name}?`,
      body: `${name} goes back to the version of ${fullDate(v.saved_at_ms)}. What it holds now is saved as a version first, so you can come back to it.`,
      label: "Restore",
      stay: true,
      run: async () => {
        await volumeRestore(name, v.id);
        notify({ tone: "success", title: `Volume ${name} restored`, detail: `To the version of ${fullDate(v.saved_at_ms)}`, source: "volumes" });
        await this.reload(name);
      }
    });
  }

  openCopy(name: string): void {
    this.copying = { of: name, name: copyName(name, this.rows), busy: false, error: "" };
    this.copyOpen = true;
  }

  private patchCopy(p: Partial<CopyForm>): void {
    if (this.copying) this.copying = { ...this.copying, ...p };
  }

  /** Make the copy; errors stay in the dialog, success closes it. */
  async submitCopy(): Promise<void> {
    const c = this.copying;
    if (!c || c.busy) return;
    const name = c.name.trim();
    if (volumeNameError(name, this.rows) !== "") return;
    this.patchCopy({ busy: true, error: "" });
    try {
      await volumeCopy(c.of, name);
      this.copyOpen = false;
      notify({ tone: "success", title: `Volume ${name} created`, detail: `A copy of ${c.of}`, source: "volumes" });
      await this.load();
    } catch (err) {
      this.patchCopy({ error: errorText(err) });
    } finally {
      this.patchCopy({ busy: false });
    }
  }

  private onMenu(v: VolumeRow, action: string): void {
    if (action === "save") void this.save(v.name);
    else if (action === "versions") void this.openVersions(v.name);
    else if (action === "copy") this.openCopy(v.name);
  }

  private ask(c: Confirm): void {
    this.confirmRun = CONFIRM_IDLE;
    this.confirm = c;
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /** Confirm, then remove every ticked volume no running sandbox mounts; one notification says how it went. */
  requestBulkDelete(): void {
    const targets: BulkTarget<VolumeRow>[] = this.rows
      .filter((v) => this.picked.includes(v.name))
      .map((v) => {
        const users = runningMounts(v, this.sandboxes);
        return { label: v.name, item: v, skip: users.length > 0 ? `mounted in running ${listNames(users)}` : null };
      });
    const go = removable(targets);
    const skipped = targets.filter((t) => t.skip !== null).map((t) => ({ label: t.label, reason: t.skip ?? "" }));
    if (go.length === 0) {
      if (targets.length > 0) notify(nothingNotice(skipped, VOLUME, "volumes"));
      return;
    }
    const skip = skippedLine(skipped, true);
    const versions = go.some((t) => t.item.kind === "shared") ? " Saved versions of shared volumes are deleted too." : "";
    this.ask({
      title: `Delete ${count(go.length, VOLUME)}?`,
      body: `Removes ${shortList(go.map((t) => t.label))} and the data ${go.length === 1 ? "it owns" : "they own"}; an existing folder that backs one is left in place.${versions}${skip ? ` ${skip}` : ""} This cannot be undone.`,
      label: "Delete",
      stay: true,
      run: async (progress) => {
        this.picked = [];
        const report = await runBulk(targets, (v) => volumeRemove(v.name), progress);
        notify(bulkNotice(report, VOLUME, "volumes"));
        await this.load();
      }
    });
  }

  /** Run the confirmed Remove or bulk delete; the dialog stays busy until it ends. */
  async confirmed(): Promise<void> {
    const c = this.confirm;
    if (!c || this.confirmRun.busy !== null) return;
    if (await runStaying(c, (r) => (this.confirmRun = r))) this.confirm = null;
  }

  private async browse(v: VolumeRow): Promise<void> {
    try {
      await volumeBrowse(v.name);
    } catch (err) {
      notifyError(`Could not open ${v.name} in the file manager`, err, { source: "volumes" });
    }
  }

  /** Enter in the name field sends the form (the input lives in the field's shadow root). */
  private enter(e: KeyboardEvent, send: () => Promise<void> = () => this.submitCreate()): void {
    if (e.key !== "Enter") return;
    e.preventDefault();
    void send();
  }

  private renderBanner() {
    const err = this.loadError;
    if (err) {
      const old = isOldHelper(err);
      return html`<nsb-banner tone=${old ? "warning" : "error"} details=${old ? "" : `${err.code}: ${err.message}`}>
        ${old ? err.message : html`<b>Could not load volumes.</b> ${errorText(err)}`}
        <nsb-button slot="actions" size="sm" variant="ghost" @click=${() => void this.load()}>Retry</nsb-button>
      </nsb-banner>`;
    }
    return this.loaded && !this.shares ? html`<nsb-banner tone="warning">${NO_SHARED_TEXT}</nsb-banner>` : nothing;
  }

  private renderSkeleton() {
    return html`<div class="skel" aria-busy="true" aria-label="Loading volumes">
      ${[0, 1, 2].map(
        () => html`<div class="r"><nsb-skeleton></nsb-skeleton><nsb-skeleton></nsb-skeleton><nsb-skeleton></nsb-skeleton><nsb-skeleton></nsb-skeleton></div>`
      )}
    </div>`;
  }

  private renderBody() {
    if (!this.loaded) return this.slow ? this.renderSkeleton() : nothing;
    if (this.loadError) return nothing;
    if (this.rows.length === 0) {
      return html`<div class="blank">
        <h3>No volumes yet</h3>
        <p>A volume keeps files on this device that sandboxes mount, so the files are there again in the next run.</p>
        <nsb-button variant="filled" @click=${() => this.openCreate()}>Create volume</nsb-button>
      </div>`;
    }
    const ids = this.rows.map((v) => v.name);
    return html`<table @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
      <colgroup>${VOLUME_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead><tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "volumes")}</th><th>Name</th><th>Kind</th><th>Size / quota</th><th>Mounted in</th><th>Last saved</th><th></th></tr></thead>
      <tbody>${this.rows.map((v) => this.renderRow(v))}</tbody>
    </table>`;
  }

  private renderRow(v: VolumeRow) {
    const shared = v.kind === "shared";
    const mounted = v.mounted_in.join(", ");
    return html`<tr
      class="pickable ${this.picked.includes(v.name) ? "picked" : ""}"
      tabindex="0"
      @keydown=${(e: KeyboardEvent) => rowKeydown(e, v.name, this.picked, this.setPicked)}
    >
      <td class="pk">${renderRowBox(v.name, v.name, this.picked, this.setPicked)}</td>
      <td title=${v.name}><b>${v.name}</b>${v.home_of !== null ? html`<span class="more" title=${v.home_of}>Home of ${projectName(v.home_of)}</span>` : nothing}</td>
      <td title=${v.host_path ?? ""}>${volumeKind(v)}${shared ? nothing : html` <span class="muted">· ${volumeBacking(v)}</span>`}</td>
      <td title=${sizeQuota(v)}>${sizeQuota(v)}</td>
      ${mounted === "" ? html`<td class="muted">—</td>` : html`<td title=${mounted}>${mounted}${v.written_by !== null ? html`<span class="more live">${v.written_by} writes to it</span>` : nothing}</td>`}
      ${this.renderSaved(v)}
      <td>
        <span class="rowact">
          ${shared
            ? html`<nsb-menu
                align="end"
                label="Actions for ${v.name}"
                .items=${[
                  { value: "save", label: "Save a version", icon: kitIcon("snapshot"), disabled: this.saving.includes(v.name) },
                  { value: "versions", label: "Versions", icon: kitIcon("reset") },
                  { value: "copy", label: "Copy", icon: kitIcon("copy") }
                ]}
                @select=${(e: CustomEvent<{ value: string }>) => this.onMenu(v, e.detail.value)}
                ><nsb-icon-button slot="trigger" label="More for ${v.name}">${barIcon("more")}</nsb-icon-button></nsb-menu
              >`
            : html`<nsb-icon-button label="Browse ${v.name}" @click=${() => void this.browse(v)}>${barIcon("folder")}</nsb-icon-button>`}
          <nsb-icon-button label="Remove ${v.name}" @click=${() => this.requestRemove(v)}>${barIcon("x")}</nsb-icon-button>
        </span>
      </td>
    </tr>`;
  }

  private renderSaved(v: VolumeRow) {
    if (this.saving.includes(v.name)) return html`<td class="muted">Saving…</td>`;
    const saved = lastSaved(v, Date.now());
    const title = v.versions_error ?? (v.saved_at_ms !== null ? fullDate(v.saved_at_ms) : "");
    return html`<td class=${v.saved_at_ms === null ? "muted" : ""} title=${title}>${saved ?? "—"}</td>`;
  }

  /** The saved versions of a shared volume, each with Restore (off while a sandbox writes to it). */
  private renderVersions() {
    const name = this.versionsOf ?? "";
    const by = this.rows.find((r) => r.name === name)?.written_by ?? null;
    const saving = this.saving.includes(name);
    return html`<nsb-sheet heading="Versions of ${name}" .open=${this.versionsOpen} @close=${(e: Event) => e.target === e.currentTarget && (this.versionsOpen = false)}>
      <nsb-button slot="actions" size="sm" variant="outline" ?loading=${saving} ?disabled=${saving} @click=${() => void this.save(name)}>Save a version</nsb-button>
      ${by !== null ? html`<p class="sheet-note">${by} writes to this volume. Stop it to restore a version.</p>` : nothing}
      ${this.versionsError !== "" ? html`<div class="notice" role="alert">${this.versionsError}</div>` : nothing}
      ${this.versions !== null && this.versions.length === 0 && this.versionsError === ""
        ? html`<p class="sheet-note">No versions yet. One is saved each time a sandbox that uses the volume stops.</p>`
        : nothing}
      ${(this.versions ?? []).map((v) => {
        const when = ago(v.saved_at_ms, Date.now()) ?? "";
        return html`<div class="version">
          <div>
            <b title=${fullDate(v.saved_at_ms)}>${when.charAt(0).toUpperCase()}${when.slice(1)}</b> <span class="muted">${fullDate(v.saved_at_ms)}</span>
            <span class="more">${versionReason(v)}</span>
            ${v.notice !== null ? html`<span class="warn">${v.notice}</span>` : nothing}
          </div>
          <nsb-button size="sm" variant="outline" label="Restore the version of ${fullDate(v.saved_at_ms)}" ?disabled=${by !== null} @click=${() => this.requestRestore(name, v)}>Restore</nsb-button>
        </div>`;
      })}
    </nsb-sheet>`;
  }

  private renderCopy() {
    const c = this.copying;
    const nameError = c ? volumeNameError(c.name.trim(), this.rows) : "";
    const busy = c?.busy === true;
    return html`<nsb-dialog class="create copy" heading="Copy ${c?.of ?? ""}" ?persistent=${busy} .open=${this.copyOpen} @close=${() => (this.copyOpen = false)}>
      The copy has the files as they are now. Later changes to one do not reach the other.
      <div slot="body">
        <nsb-row label="Name" help="Letters, digits, . _ and -">
          <nsb-text-field
            mono
            autofocus
            ${fieldRules({ ...RULES.name, validate: (v) => volumeNameError(v, this.rows) })}
            .value=${live(c?.name ?? "")}
            .error=${this.copyOpen ? nameError : ""}
            @input=${(e: CustomEvent<{ value: string }>) => this.patchCopy({ name: e.detail.value, error: "" })}
            @keydown=${(e: KeyboardEvent) => this.enter(e, () => this.submitCopy())}
          ></nsb-text-field>
        </nsb-row>
        ${c?.error ? html`<div class="notice in-form" role="alert">${c.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${busy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${busy} ?disabled=${nameError !== ""} @click=${() => void this.submitCopy()}>Copy</nsb-button>
    </nsb-dialog>`;
  }

  private renderCreate() {
    const f = this.form;
    const name = f?.name.trim() ?? "";
    // Validated as typed; an empty name only once Create was pressed.
    const nameError = f && (name !== "" || f.tried) ? volumeNameError(name, this.rows) : "";
    const backing = f?.backing ?? "managed";
    const external = backing === "external";
    const shared = backing === "shared";
    const invalid = nameError !== "" || (shared && problem(f?.size ?? "", RULES.volumeSizeGb) !== "");
    return html`<nsb-dialog
      class="create"
      heading="Create volume"
      ?persistent=${this.createBusy}
      .open=${this.creating}
      @close=${() => (this.creating = false)}
    >
      Sandboxes mount it to keep files across runs.
      <div slot="body">
        <nsb-row label="Name" help="Letters, digits, . _ and -">
          <nsb-text-field
            mono
            placeholder="npm-cache"
            autofocus
            ${fieldRules({ ...RULES.name, validate: (v) => volumeNameError(v, this.rows) })}
            .value=${live(f?.name ?? "")}
            .error=${nameError}
            @input=${(e: CustomEvent<{ value: string }>) => this.patchForm({ name: e.detail.value, error: "" })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Backing" help=${BACKING_HELP[backing]}>
          <nsb-segmented
            label="Backing"
            .options=${this.shares ? WITH_SHARED : BACKINGS}
            .value=${live(backing)}
            @change=${(e: CustomEvent<{ value: Backing }>) => this.patchForm({ backing: e.detail.value, error: "" })}
          ></nsb-segmented>
        </nsb-row>
        ${external
          ? html`<nsb-row label="Folder" help="Created if it does not exist">
                <!-- free text: read-only, shows the folder Choose folder picked -->
                <nsb-text-field mono readonly placeholder="No folder chosen" .value=${live(f?.dir ?? "")}></nsb-text-field>
              </nsb-row>
              <div class="under">
                <nsb-button size="sm" variant="outline" ?disabled=${this.createBusy} @click=${() => void this.chooseFolder()}>Choose folder</nsb-button>
              </div>`
          : nothing}
        ${shared
          ? html`<nsb-row label="Size" help="Space is taken only as it fills; the size can't change later">
              <nsb-text-field
                type="number"
                ${fieldRules(RULES.volumeSizeGb)}
                .value=${live(f?.size ?? "")}
                @input=${(e: CustomEvent<{ value: string }>) => this.patchForm({ size: e.detail.value, error: "" })}
                @keydown=${(e: KeyboardEvent) => this.enter(e)}
                ><span slot="suffix">GB</span></nsb-text-field
              >
            </nsb-row>`
          : html`<nsb-row label="Quota" help="Not supported in this build">
              <nsb-text-field type="number" disabled placeholder="No quota" ${fieldRules(RULES.quotaGb)}><span slot="suffix">GB</span></nsb-text-field>
            </nsb-row>`}
        ${f?.error ? html`<div class="notice in-form" role="alert">${f.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.createBusy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.createBusy} ?disabled=${invalid} @click=${() => void this.submitCreate()}>Create</nsb-button>
    </nsb-dialog>`;
  }

  render() {
    if (!this.supported) {
      return html`<div class="pagehead"><h2>Volumes</h2></div>
        <nsb-banner tone="warning">This runtime does not advertise the <span class="mono">volumes</span> capability.</nsb-banner>`;
    }
    const read = this.loaded && this.loadError === null;
    return html`
      <div class="pagehead">
        <h2>Volumes</h2>
        ${read ? html`<span class="sub">${volumeSummary(this.rows)}</span>` : nothing}
        <div class="r">
          ${read ? renderSelectBar(this.picked.length, () => this.requestBulkDelete(), () => (this.picked = [])) : nothing}
          <nsb-button @click=${() => this.openCreate()}
            ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Create volume</nsb-button
          >
        </div>
      </div>
      ${this.renderBanner()}
      <div class="tablewrap">${this.renderBody()}</div>
      ${this.renderCreate()} ${this.renderCopy()} ${this.renderVersions()}
      ${renderConfirmDialog(
        this,
        this.confirm,
        (ok) => {
          if (ok) void this.confirmed();
          else {
            this.confirm = null;
            this.confirmRun = CONFIRM_IDLE;
          }
        },
        this.confirmRun
      )}
    `;
  }
}

customElements.define("nsb-volumes", NsbVolumes);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-volumes": NsbVolumes;
  }
}
