import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { live } from "lit/directives/live.js";
import { boxSizing, pageStyles } from "../styles/shared";
import { Pager, pagerStyles } from "./pager";
import "./nsb-agent-icon";
import { RULES, fieldRules } from "../validation";
import { imageList, imagePrune, imagePull, imagePullCancel, imageRemove } from "../ipc/client";
import type { ImageRow } from "../ipc/bindings/ImageRow";
import type { PullHandle } from "../ipc/bindings/PullHandle";
import { size } from "../drawer";
import {
  USED_BY_UNKNOWN_TITLE,
  applyPullEvent,
  imageSummary,
  newPull,
  normalizeReference,
  pulledAgo,
  pullLine,
  pullPercent,
  pullStatus,
  referenceError,
  splitReference,
  unusedImages,
  usedByLabel,
  type PullState
} from "../images";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";
import "./nsb-library";
import "./nsb-registries";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import { libraryPlaces } from "../place-library";
import type { Confirm } from "./confirm-dialog";
import { bulkNotice, count, keepShown, nothingNotice, shortList, removable, runBulk, skippedLine, type BulkTarget, type Noun } from "../bulk";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/segmented";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/text-field";

/**
 * Column widths (%) measured from the sketch's Images table (screen 5, 1118
 * px wide): the 28 px (2.5 %) bulk-delete checkbox column, then the columns'
 * earlier shares of the rest.
 */
export const IMAGE_COLUMNS = [2.5, 36.55, 14.12, 12.38, 14.57, 11.88, 8.0] as const;

type View = "images" | "registries";
const VIEWS: SegmentedOption[] = [
  { value: "images", label: "On this computer" },
  { value: "registries", label: "Registries" }
];

const IMAGE: Noun = ["image", "images"];

/** A destructive confirm of this page (Remove, Prune unused); its error stays in the dialog. */
interface ImageConfirm extends Confirm {
  error: string;
}

/**
 * Images view (sketch screen 5, upper half): head "Images · N cached · size"
 * with Pull image and Prune unused, then Image / Tag / Size / Used by /
 * Pulled / pull again (refresh) and remove (x). Pull image opens a dialog
 * (reference, progress while pulling; closing it keeps the pull running).
 * A running pull shows in its image's row (matched by the normalised
 * reference) where Pulled and the row actions are: a short status, a
 * progress bar and Cancel pull; a reference not in the table yet gets a
 * temporary row at the top until the pull ends. Remove and Prune unused ask
 * in a danger dialog. Without the runtime's `images` capability it shows the
 * sketch's amber "Preview — needs the images protocol capability" banner and
 * lists nothing. Its second view, Registries, has the logins for private
 * ones (`nsb-registries`).
 */
export class NsbImages extends LitElement {
  static properties = {
    capabilities: { attribute: false },
    places: { attribute: false },
    rows: { state: true },
    error: { state: true },
    pulling: { state: true },
    reference: { state: true },
    tried: { state: true },
    dialogError: { state: true },
    pull: { state: true },
    confirm: { state: true },
    asking: { state: true },
    confirmBusy: { state: true },
    starting: { state: true },
    loaded: { state: true },
    picked: { state: true },
    view: { state: true }
  };

  capabilities: string[] = [];
  /** The places of the add-on: those with registries of their own show them beside this computer's. */
  places: AddOnPlace[] = [];
  rows: ImageRow[] = [];
  /** A page-level error (the list, a pull started from a row). */
  error: string | null = null;
  /** The Pull image dialog is open. */
  pulling = false;
  reference = "";
  /** Pull was pressed: an empty reference is flagged too. */
  tried = false;
  /** The Pull image dialog's error (a failed start or a failed pull). */
  dialogError = "";
  /** The running or last pull. */
  pull: PullState | null = null;
  /** The last confirm asked (kept while its dialog fades out). */
  confirm: ImageConfirm | null = null;
  /** The confirm dialog is open. */
  asking = false;
  /** A pull was asked for and its handle has not arrived yet: it can't be cancelled until then. */
  starting = false;
  /** The confirmed action is running. */
  confirmBusy = false;
  loaded = false;
  /** References ticked for bulk delete. */
  picked: string[] = [];
  view: View = "images";
  private handle: PullHandle | null = null;
  /** Bumped per pull so a late event from an older pull is ignored. */
  private generation = 0;

  private readonly pages = new Pager(this, "images");

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${bulkStyles}
    ${pageStyles}
    ${pagerStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
      align-self: stretch;
      justify-self: stretch;
      gap: 14px;
      position: relative;
    }
    .banner {
      margin: 0;
      padding: 8px 12px;
      border: 1px solid rgba(var(--warn-rgb), 0.45);
      background: rgba(var(--warn-rgb), 0.12);
      border-radius: var(--radius-md);
      font-size: var(--fs-sm);
      color: var(--warn);
    }
    .notice,
    .note {
      margin: 0;
    }
    .empty {
      padding: 40px 16px;
    }
    td:nth-child(n + 2):nth-child(-n + 6) {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    td.rowpull {
      padding-top: 0;
      padding-bottom: 0;
    }
    .rowpull .inrow {
      display: flex;
      align-items: center;
      justify-content: flex-end;
      gap: 8px;
      min-width: 0;
      font-size: var(--fs-sm);
      color: var(--text-subtle);
    }
    .rowpull .status {
      flex: 0 1 auto;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
      min-width: 0;
    }
    .rowpull nsb-progress {
      flex: 1 1 0;
      min-width: 32px;
      max-width: 96px;
    }
    nsb-dialog.pull {
      --dialog-width: 560px;
    }
    .pulling {
      display: flex;
      flex-direction: column;
      gap: 6px;
      padding: 8px 0 0;
      font-size: var(--fs-sm);
      color: var(--text-subtle);
    }
    .pulling .muted {
      color: var(--text-muted);
    }
    .notice.in-form {
      margin: 8px 0 0;
    }
    .dialog-error {
      margin: 0;
    }
  `;

  get supported(): boolean {
    return this.capabilities.includes("images");
  }

  /** A pull is running. */
  get busy(): boolean {
    return this.pull !== null && !this.pull.ended;
  }

  connectedCallback(): void {
    super.connectedCallback();
    if (this.supported) void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    // Leaving the page cancels a running pull (nothing partial is kept); a
    // pull still starting is cancelled when its handle arrives.
    this.generation++;
    void this.cancelPull();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("rows") || changed.has("picked")) {
      this.picked = keepShown(
        this.picked,
        this.rows.map((r) => r.reference)
      );
    }
    if (changed.has("capabilities") && changed.get("capabilities") !== undefined && this.supported && !this.loaded) {
      void this.load();
    }
  }

  async load(): Promise<void> {
    try {
      this.rows = await imageList();
      this.error = null;
    } catch (err) {
      this.rows = [];
      this.error = errorText(err);
    } finally {
      this.loaded = true;
    }
  }

  /** Open the Pull image dialog (while a pull runs it shows that pull's progress). */
  openPull(reference = ""): void {
    if (!this.busy) {
      this.reference = reference;
      this.tried = false;
      this.dialogError = "";
    }
    this.pulling = true;
  }

  /** A pull's failure goes to the dialog while it is open, else to a notification. */
  private fail(ref: string, message: string, cause: unknown): void {
    if (this.pulling) this.dialogError = message;
    else notifyError(`Could not pull ${ref}`, cause, { source: "images" });
  }

  /** Start pulling `reference` (the dialog's Pull, or Pull again on a row). */
  async startPull(reference: string): Promise<void> {
    const ref = reference.trim();
    const why = referenceError(ref);
    if (why !== "") {
      this.fail(ref, why, { code: "Conflict", message: why });
      return;
    }
    if (this.busy) return;
    const gen = ++this.generation;
    this.dialogError = "";
    this.pull = newPull(ref);
    this.starting = true;
    try {
      const handle = await imagePull(ref, (ev) => {
        if (gen !== this.generation || !this.pull) return;
        this.pull = applyPullEvent(this.pull, ev);
        if (this.pull.ended) void this.finished(gen);
      });
      if (gen !== this.generation) void imagePullCancel(handle);
      // Unless it already ended (a pull that fails at once).
      else if (this.pull && !this.pull.ended) this.handle = handle;
    } catch (err) {
      if (gen === this.generation) {
        this.pull = null;
        this.fail(ref, errorText(err), err);
      }
    } finally {
      this.starting = false;
    }
  }

  private async finished(gen: number): Promise<void> {
    const p = this.pull;
    this.handle = null;
    if (!p || gen !== this.generation) return;
    this.pull = null;
    await this.load();
    if (p.error) this.fail(p.reference, `Pull of ${p.reference} failed: ${p.error}`, { code: "Internal", message: p.error });
    else if (p.cancelled) notify({ tone: "info", title: `Pull of ${p.reference} cancelled`, detail: "Nothing was kept.", source: "images" });
    else {
      notify({ tone: "success", title: `Pulled ${p.reference}`, source: "images" });
      this.pulling = false;
      this.reference = "";
    }
  }

  /** Cancel the running pull, if any. */
  async cancelPull(): Promise<void> {
    const h = this.handle;
    this.handle = null;
    if (h) {
      try {
        await imagePullCancel(h);
      } catch (err) {
        notifyError("Could not cancel the pull", err, { source: "images" });
      }
    }
  }

  /** The dialog's Pull: validate, then start (a running pull is not started twice). */
  async submitPull(): Promise<void> {
    if (this.busy || this.starting) return;
    this.tried = true;
    if (referenceError(this.reference) !== "") return;
    await this.startPull(this.reference);
  }

  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter") return;
    e.preventDefault();
    void this.submitPull();
  }

  private ask(c: Confirm): void {
    this.confirm = { ...c, error: "" };
    this.asking = true;
  }

  private requestRemove(r: ImageRow): void {
    const used = r.used_by.length > 0;
    this.ask({
      title: `Remove image ${r.name}:${r.tag}?`,
      body: used
        ? `It is used by ${r.used_by.join(", ")}. The runtime refuses while any of them runs; a stopped one pulls it again on its next start. Layers no other image shares are deleted.`
        : "The cached image and the layers no other image shares are deleted. Pull it again to use it.",
      label: used ? "Remove anyway" : "Remove",
      run: async () => {
        await imageRemove(r.reference, used);
        notify({ tone: "success", title: `Removed ${r.reference}`, source: "images" });
        await this.load();
      }
    });
  }

  private requestPrune(): void {
    const unused = unusedImages(this.rows);
    if (unused.length === 0) {
      notify({ tone: "info", title: "Nothing to prune", detail: "Every cached image is used by a sandbox.", source: "images" });
      return;
    }
    const total = size(unused.reduce((n, r) => n + r.size_bytes, 0));
    this.ask({
      title: `Prune ${unused.length} unused image${unused.length === 1 ? "" : "s"}?`,
      body: `Removes ${unused.map((r) => `${r.name}:${r.tag}`).join(", ")} (${total}) — images no sandbox, running or stopped, uses. This cannot be undone.`,
      label: "Prune",
      run: async () => {
        const report = await imagePrune();
        notify({
          tone: "success",
          title: `Removed ${report.removed.length} image${report.removed.length === 1 ? "" : "s"}`,
          detail: `Freed ${size(report.freed_bytes)}.`,
          source: "images"
        });
        await this.load();
      }
    });
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /** A ticked image and why it is left alone: used by a sandbox, or being pulled. */
  private target(r: ImageRow): BulkTarget<ImageRow> {
    const p = this.running;
    const pulling = p !== null && normalizeReference(p.reference) === normalizeReference(r.reference);
    const skip = r.used_by.length > 0 ? `used by ${r.used_by.join(", ")}` : pulling ? "being pulled" : null;
    return { label: `${r.name}:${r.tag}`, item: r, skip };
  }

  /** Confirm, then remove every ticked image no sandbox uses; one notification says how it went. */
  requestBulkDelete(): void {
    const targets = this.rows.filter((r) => this.picked.includes(r.reference)).map((r) => this.target(r));
    const go = removable(targets);
    const skipped = targets.filter((t) => t.skip !== null).map((t) => ({ label: t.label, reason: t.skip ?? "" }));
    if (go.length === 0) {
      if (targets.length > 0) notify(nothingNotice(skipped, IMAGE, "images"));
      return;
    }
    const skip = skippedLine(skipped, true);
    this.ask({
      title: `Delete ${count(go.length, IMAGE)}?`,
      body: `Removes ${shortList(go.map((t) => t.label))} and the layers no other image shares.${skip ? ` ${skip}` : ""} This cannot be undone.`,
      label: "Delete",
      run: async () => {
        this.picked = [];
        const report = await runBulk(targets, (r) => imageRemove(r.reference, false));
        notify(bulkNotice(report, IMAGE, "images"));
        await this.load();
      }
    });
  }

  /** Run the confirmed action; close on success, keep the error in the dialog otherwise. */
  async confirmed(): Promise<void> {
    const c = this.confirm;
    if (!c || this.confirmBusy) return;
    this.confirmBusy = true;
    try {
      await c.run();
      this.error = null;
      this.asking = false;
    } catch (err) {
      this.confirm = { ...c, error: errorText(err) };
    } finally {
      this.confirmBusy = false;
    }
  }

  /** The running pull, if any. */
  private get running(): PullState | null {
    return this.pull && !this.pull.ended ? this.pull : null;
  }

  /** The Pulled + actions cells of the pulling row: status, bar, Cancel pull. */
  private renderRowPull(p: PullState) {
    return html`<td class="rowpull" colspan="2">
      <span class="inrow" role="status">
        <span class="status" title=${pullLine(p)}>${pullStatus(p)}</span>
        <nsb-progress .value=${pullPercent(p)} label="Pulling ${p.reference}"></nsb-progress>
        <nsb-icon-button label="Cancel pull" ?disabled=${this.starting} @click=${() => void this.cancelPull()}>${barIcon("x")}</nsb-icon-button>
      </span>
    </td>`;
  }

  /** A pull of a reference not in the table yet: a temporary row at the top. */
  private renderPullRow(p: PullState) {
    const { name, tag } = splitReference(p.reference);
    return html`<tr class="pulling-row">
      <td class="pk"></td>
      <td title=${p.reference}><b>${name}</b></td>
      <td class="mono">${tag}</td>
      <td class="muted">—</td>
      <td class="muted">—</td>
      ${this.renderRowPull(p)}
    </tr>`;
  }

  private renderTable() {
    if (!this.loaded) return nothing;
    const p = this.running;
    const key = p ? normalizeReference(p.reference) : null;
    const inTable = key !== null && this.rows.some((r) => normalizeReference(r.reference) === key);
    if (this.rows.length === 0 && !p) return (this.error ? nothing : html`<div class="blank"><nsb-agent-icon></nsb-agent-icon><h3>No cached images</h3><p>Pull an image, or create a sandbox.</p></div>`);
    const now = Date.now();
    const shown = this.pages.rows(this.rows);
    const ids = shown.map((r) => r.reference);
    return html`<table @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
      <colgroup class="pick">${IMAGE_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead><tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "images")}</th><th>Image</th><th>Tag</th><th>Size</th><th>Used by</th><th>Pulled</th><th></th></tr></thead>
      <tbody>
        ${p && !inTable ? this.renderPullRow(p) : nothing}
        ${shown.map((r) => {
          const used = usedByLabel(r);
          const pulling = p !== null && normalizeReference(r.reference) === key;
          const picked = this.picked.includes(r.reference);
          return html`<tr
            class="pickable ${picked ? "picked" : ""}"
            tabindex="0"
            @keydown=${(e: KeyboardEvent) => rowKeydown(e, r.reference, this.picked, this.setPicked)}
          >
            <td class="pk">${renderRowBox(r.reference, `${r.name}:${r.tag}`, this.picked, this.setPicked)}</td>
            <td title=${r.reference}><b>${r.name}</b></td>
            <td class="mono" title=${r.digest}>${r.tag}</td>
            <td>${size(r.size_bytes)}</td>
            ${used
              ? html`<td class=${r.used_by.length === 0 ? "muted" : ""} title=${r.used_by_unknown ? USED_BY_UNKNOWN_TITLE : r.used_by.join(", ")}>${used}</td>`
              : html`<td class="muted">unused</td>`}
            ${pulling && p
              ? this.renderRowPull(p)
              : html`<td>${pulledAgo(r.pulled_at_ms, now)}</td>
            <td>
              <span class="rowact">
                <nsb-icon-button label="Pull ${r.reference} again" tip="Pull again" ?disabled=${this.busy} @click=${() => void this.startPull(r.reference)}
                  >${barIcon("refresh")}</nsb-icon-button
                >
                <nsb-icon-button label="Remove ${r.reference}" tip="Remove" @click=${() => this.requestRemove(r)}>${barIcon("trash")}</nsb-icon-button>
              </span>
            </td>`}
          </tr>`;
        })}
      </tbody>
    </table>`;
  }

  private renderPullDialog() {
    const p = this.pull;
    const running = p !== null && !p.ended;
    const typed = this.reference.trim();
    // Validated as typed; an empty reference only once Pull was pressed.
    const refError = typed !== "" || this.tried ? referenceError(this.reference) : "";
    return html`<nsb-dialog class="pull" heading="Pull image" .open=${this.pulling} @close=${() => (this.pulling = false)}>
      Download an image into the shared cache, ready for new sandboxes.
      <div slot="body">
        <nsb-row label="Image reference" help="Docker Hub names like alpine:3.20 work too">
          <nsb-text-field
            mono
            placeholder="ghcr.io/org/image:tag"
            autofocus
            ?disabled=${running}
            ${fieldRules(RULES.imageRef)}
            .value=${live(running && p ? p.reference : this.reference)}
            .error=${refError}
            @input=${(e: CustomEvent<{ value: string }>) => {
              this.reference = e.detail.value;
              this.dialogError = "";
            }}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        ${running && p
          ? html`<div class="pulling" role="status">
              <span>${pullLine(p)}</span>
              <nsb-progress .value=${pullPercent(p)} label="Pulling ${p.reference}"></nsb-progress>
              <span class="muted">Closing this keeps the pull running.</span>
            </div>`
          : nothing}
        ${this.dialogError ? html`<div class="notice in-form dialog-error" role="alert">${this.dialogError}</div>` : nothing}
      </div>
      ${running
        ? html`<nsb-button slot="actions" variant="ghost" ?disabled=${this.starting} @click=${() => void this.cancelPull()}>Cancel pull</nsb-button>
            <nsb-button slot="actions" data-close="close">Close</nsb-button>`
        : html`<nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
            <nsb-button slot="actions" variant="filled" ?loading=${this.starting} ?disabled=${typed !== "" && refError !== ""} @click=${() => void this.submitPull()}>Pull</nsb-button>`}
    </nsb-dialog>`;
  }

  private renderConfirm() {
    const c = this.confirm;
    return html`<nsb-dialog
      class="confirm"
      tone="danger"
      heading=${c?.title ?? ""}
      ?persistent=${this.confirmBusy}
      .open=${this.asking}
      @close=${() => (this.asking = false)}
    >
      ${c?.body ?? ""}
      <div slot="body">${c?.error ? html`<div class="notice dialog-error" role="alert">${c.error}</div>` : nothing}</div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.confirmBusy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="danger" solid ?loading=${this.confirmBusy} @click=${() => void this.confirmed()}>${c?.label ?? ""}</nsb-button>
    </nsb-dialog>`;
  }

  private renderViews() {
    return html`<nsb-segmented
      label="Show"
      .options=${VIEWS}
      .value=${this.view}
      @change=${(e: CustomEvent<{ value: string }>) => (this.view = e.detail.value as View)}
    ></nsb-segmented>`;
  }

  private renderRegistries() {
    const add = html`<nsb-button @click=${() => this.renderRoot.querySelector("nsb-registries")?.edit()}>Add registry</nsb-button>`;
    const here = html`<nsb-registries @nsb-try-registry=${(e: CustomEvent<string>) => this.openPull(`${e.detail}/`)}></nsb-registries>`;
    // (With a place, "Add registry" stands beside the list that it adds to.)
    const alone = libraryPlaces(this.places, "registries").length === 0;
    return html`
      <div class="pagehead">
        <h2>Images</h2>
        <div class="r">${this.renderViews()} ${alone ? add : nothing}</div>
      </div>
      ${alone
        ? here
        : html`<nsb-library kind="registries" .places=${this.places}>
            <div class="pagehead"><h2>Registries</h2><div class="r">${add}</div></div>
            ${here}
          </nsb-library>`}
      ${this.renderPullDialog()}
    `;
  }

  render() {
    if (this.supported && this.view === "registries") return this.renderRegistries();
    if (!this.supported) {
      return html`
        <div class="pagehead">
          <h2>Images</h2>
          <div class="r">
            <nsb-button disabled>Pull image</nsb-button>
            <nsb-button disabled>Prune unused</nsb-button>
          </div>
        </div>
        <div class="banner" role="alert">
          Preview — needs the <span class="mono">images</span> protocol capability. This runtime does not advertise it,
          so no images are listed; update nanosb-runtime to pull, remove and prune them here.
        </div>
      `;
    }
    return html`
      <div class="pagehead">
        <h2>Images</h2>
        <span class="sub">${imageSummary(this.rows)}</span>
        <div class="r">
          ${this.renderViews()}
          ${renderSelectBar(this.picked.length, () => this.requestBulkDelete(), () => (this.picked = []))}
          <nsb-button @click=${() => this.openPull()}>Pull image</nsb-button>
          <nsb-button ?disabled=${this.busy || !this.loaded} @click=${() => this.requestPrune()}>Prune unused</nsb-button>
        </div>
      </div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      <section class="panel"><div class="tablewrap">${this.renderTable()}</div>${this.pages.render()}</section>
      ${this.renderPullDialog()} ${this.renderConfirm()}
    `;
  }
}

customElements.define("nsb-images", NsbImages);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-images": NsbImages;
  }
}
