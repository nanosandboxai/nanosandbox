import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules, problem } from "../validation";
import { toApiError, volumeBrowse, volumeCreate, volumeList, volumeRemove } from "../ipc/client";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { VolumeRow } from "../ipc/bindings/VolumeRow";
import { sizeQuota, volumeSummary } from "../drawer";
import { drawerStyles } from "./drawer.styles";
import { BAR_ICONS, barIcon } from "./icons";
import "@nanosandbox/ui/banner";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/skeleton";
import "@nanosandbox/ui/text-field";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { isStopped } from "../sandboxes";
import { bulkNotice, count, keepShown, listNames, nothingNotice, shortList, removable, runBulk, skippedLine, type BulkTarget, type Noun } from "../bulk";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import { failedTitle, renderConfirmDialog, type Confirm } from "./confirm-dialog";

const VOLUME: Noun = ["volume", "volumes"];

/** The running sandboxes that mount `v` (`mounted_in` is `sandbox:/guest/path`). */
export function runningMounts(v: VolumeRow, sandboxes: readonly SandboxRow[]): string[] {
  const running = new Set(sandboxes.filter((s) => !isStopped(s)).map((s) => s.name));
  return [...new Set(v.mounted_in.map((m) => m.split(":")[0]))].filter((n) => running.has(n));
}

/** Column widths (%) measured from the sketch's Volumes table (screen 5, 1120 px wide). */
export const VOLUME_COLUMNS = [15.95, 21.5, 18.21, 30.48, 13.85] as const;

/** A volume name the runtime accepts (no path separators, not `.`/`..`). */
export function validVolumeName(name: string): boolean {
  return name !== "" && problem(name, RULES.name) === "";
}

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

/** The skeleton waits this long before showing (a fast first load shows nothing). */
export const SKELETON_DELAY_MS = 300;

type Backing = "managed" | "external";

const BACKINGS: SegmentedOption[] = [
  { value: "managed", label: "Managed" },
  { value: "external", label: "Existing folder" }
];

/** The Create volume dialog's state. */
interface CreateForm {
  name: string;
  backing: Backing;
  /** Existing folder: the chosen host folder. */
  dir: string | null;
  /** Create was pressed: an empty name is flagged too. */
  tried: boolean;
  /** A server error, or a missing folder. */
  error: string;
}

/** The Remove dialog's state. */
interface RemoveForm {
  row: VolumeRow;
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
 * size" (after a successful read) with Create volume, then Name / Backing /
 * Size·quota / Mounted in / Browse, Remove. Loading shows skeleton rows,
 * nothing yet the empty state, a failed read an error banner with Retry (an
 * older runtime helper: a warning). Create volume and Remove open dialogs
 * whose errors stay in them. The list reloads when the sandboxes change.
 * Hidden behind a warning when the runtime lacks the `volumes` capability.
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
    removing: { state: true },
    asking: { state: true },
    createBusy: { state: true },
    removeBusy: { state: true },
    picked: { state: true },
    confirm: { state: true }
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
  /** Browse failed. */
  /** The last create form (kept while its dialog fades out). */
  form: CreateForm | null = null;
  /** The Create volume dialog is open. */
  creating = false;
  /** The last remove asked (kept while its dialog fades out). */
  removing: RemoveForm | null = null;
  /** The Remove dialog is open. */
  asking = false;
  /** A create is running. */
  createBusy = false;
  /** A remove is running. */
  removeBusy = false;
  /** Names ticked for bulk delete. */
  picked: string[] = [];
  /** The bulk delete waiting for its confirm. */
  confirm: Confirm | null = null;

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
    td:nth-child(-n + 4) {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .rowact {
      gap: 2px;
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
    this.form = { name: "", backing: "managed", dir: null, tried: false, error: "" };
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
    const dir = f.backing === "external" ? f.dir : null;
    if (f.backing === "external" && dir === null) {
      this.patchForm({ error: "Choose the folder that backs the volume" });
      return;
    }
    this.createBusy = true;
    try {
      await volumeCreate(name, null, dir);
      this.creating = false;
      notify({ tone: "success", title: `Volume ${name} created`, detail: dir === null ? "Managed by Nanosandbox" : `Backed by ${dir}`, source: "volumes" });
      await this.load();
    } catch (err) {
      this.patchForm({ error: errorText(err) });
    } finally {
      this.createBusy = false;
    }
  }

  requestRemove(v: VolumeRow): void {
    this.removing = { row: v, error: "" };
    this.asking = true;
  }

  /** Remove the asked volume; a refusal (mounted by a running sandbox) stays in the dialog. */
  async confirmRemove(): Promise<void> {
    const r = this.removing;
    if (!r || this.removeBusy) return;
    this.removeBusy = true;
    try {
      await volumeRemove(r.row.name);
      this.asking = false;
      notify({ tone: "success", title: `Volume ${r.row.name} removed`, source: "volumes" });
      await this.load();
    } catch (err) {
      this.removing = { ...r, error: errorText(err) };
    } finally {
      this.removeBusy = false;
    }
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
    this.confirm = {
      title: `Delete ${count(go.length, VOLUME)}?`,
      body: `Removes ${shortList(go.map((t) => t.label))} and the data ${go.length === 1 ? "it owns" : "they own"}; an existing folder that backs one is left in place.${skip ? ` ${skip}` : ""} This cannot be undone.`,
      label: "Delete",
      run: async () => {
        this.picked = [];
        const report = await runBulk(targets, (v) => volumeRemove(v.name));
        notify(bulkNotice(report, VOLUME, "volumes"));
        await this.load();
      }
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (!c) return;
    try {
      await c.run();
    } catch (err) {
      notifyError(failedTitle(c), err, { source: "volumes" });
    }
  }

  private async browse(v: VolumeRow): Promise<void> {
    try {
      await volumeBrowse(v.name);
    } catch (err) {
      notifyError(`Could not open ${v.name} in the file manager`, err, { source: "volumes" });
    }
  }

  /** Enter in the name field sends the form (the input lives in the field's shadow root). */
  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter") return;
    e.preventDefault();
    void this.submitCreate();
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
    return nothing;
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
        <p>A volume is a named folder on this computer that sandboxes mount to keep data across runs and share it between them.</p>
        <nsb-button variant="filled" @click=${() => this.openCreate()}>Create volume</nsb-button>
      </div>`;
    }
    const ids = this.rows.map((v) => v.name);
    return html`<table @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
      <colgroup>${VOLUME_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead><tr><th>${renderHeadBox(ids, this.picked, this.setPicked, "volumes")}Name</th><th>Backing</th><th>Size / quota</th><th>Mounted in</th><th></th></tr></thead>
      <tbody>
        ${this.rows.map(
          (v) => html`<tr
            class="pickable ${this.picked.includes(v.name) ? "picked" : ""}"
            tabindex="0"
            @keydown=${(e: KeyboardEvent) => rowKeydown(e, v.name, this.picked, this.setPicked)}
          >
            <td>${renderRowBox(v.name, v.name, this.picked, this.setPicked)}<b>${v.name}</b></td>
            <td class="mono" title=${v.host_path ?? ""}>${v.backing}</td>
            <td>${sizeQuota(v)}</td>
            ${v.mounted_in.length > 0 ? html`<td title=${v.mounted_in.join(", ")}>${v.mounted_in.join(", ")}</td>` : html`<td class="muted">—</td>`}
            <td>
              <span class="rowact">
                <nsb-icon-button label="Browse ${v.name}" @click=${() => void this.browse(v)}>${barIcon("folder")}</nsb-icon-button>
                <nsb-icon-button label="Remove ${v.name}" @click=${() => this.requestRemove(v)}>${barIcon("x")}</nsb-icon-button>
              </span>
            </td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  private renderCreate() {
    const f = this.form;
    const name = f?.name.trim() ?? "";
    // Validated as typed; an empty name only once Create was pressed.
    const nameError = f && (name !== "" || f.tried) ? volumeNameError(name, this.rows) : "";
    const external = f?.backing === "external";
    return html`<nsb-dialog
      class="create"
      heading="Create volume"
      ?persistent=${this.createBusy}
      .open=${this.creating}
      @close=${() => (this.creating = false)}
    >
      A named folder sandboxes mount to keep data across runs.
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
        <nsb-row label="Backing" help=${external ? "A folder you choose; removing the volume leaves it in place" : "A folder the runtime keeps under its volumes directory"}>
          <nsb-segmented
            label="Backing"
            .options=${BACKINGS}
            .value=${live(f?.backing ?? "managed")}
            @change=${(e: CustomEvent<{ value: string }>) => this.patchForm({ backing: e.detail.value === "external" ? "external" : "managed", error: "" })}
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
        <nsb-row label="Quota" help="Not supported in this build">
          <nsb-text-field type="number" disabled placeholder="No quota" ${fieldRules(RULES.quotaGb)}><span slot="suffix">GB</span></nsb-text-field>
        </nsb-row>
        ${f?.error ? html`<div class="notice in-form" role="alert">${f.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.createBusy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.createBusy} ?disabled=${nameError !== ""} @click=${() => void this.submitCreate()}>Create</nsb-button>
    </nsb-dialog>`;
  }

  private renderRemove() {
    const r = this.removing;
    const v = r?.row;
    const mounted = v && v.mounted_in.length > 0 ? ` It is mounted in ${v.mounted_in.join(", ")}.` : "";
    return html`<nsb-dialog
      class="remove"
      tone="danger"
      heading=${v ? `Remove volume ${v.name}?` : ""}
      ?persistent=${this.removeBusy}
      .open=${this.asking}
      @close=${() => (this.asking = false)}
    >
      The volume and the data it owns are deleted; an existing folder that backs it is left in place.${mounted} This cannot be undone.
      <div slot="body">${r?.error ? html`<div class="notice" role="alert">${r.error}</div>` : nothing}</div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.removeBusy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="danger" solid ?loading=${this.removeBusy} @click=${() => void this.confirmRemove()}>Remove</nsb-button>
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
      ${this.renderCreate()} ${this.renderRemove()}
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)))}
    `;
  }
}

customElements.define("nsb-volumes", NsbVolumes);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-volumes": NsbVolumes;
  }
}
