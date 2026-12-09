import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { imageList, imagePrune, imagePull, imagePullCancel, imageRemove, toApiError } from "../ipc/client";
import type { ImageRow } from "../ipc/bindings/ImageRow";
import type { PullHandle } from "../ipc/bindings/PullHandle";
import { size } from "../drawer";
import {
  USED_BY_UNKNOWN_TITLE,
  applyPullEvent,
  imageSummary,
  newPull,
  pullTotals,
  pulledAgo,
  unusedImages,
  usedByLabel,
  validReference,
  type PullState
} from "../images";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";
import { confirmStyles, renderConfirm, type Confirm } from "./confirm";

/** Column widths (%) measured from the sketch's Images table (screen 5, 1118 px wide). */
export const IMAGE_COLUMNS = [37.49, 14.48, 12.7, 14.94, 12.18, 8.21] as const;

/**
 * Images view (sketch screen 5, upper half): head "Images · N cached · size"
 * with Pull image and Prune unused, then Image / Tag / Size / Used by /
 * Pulled / pull again (refresh) and remove (x). Without the runtime's `images` capability it shows the sketch's amber
 * "Preview — needs the images protocol capability" banner and lists nothing.
 */
export class NsbImages extends LitElement {
  static properties = {
    capabilities: { attribute: false },
    rows: { state: true },
    error: { state: true },
    note: { state: true },
    pulling: { state: true },
    reference: { state: true },
    pull: { state: true },
    confirm: { state: true },
    loaded: { state: true }
  };

  capabilities: string[] = [];
  rows: ImageRow[] = [];
  error: string | null = null;
  /** The last finished action's summary (pull done, prune result). */
  note: string | null = null;
  /** The Pull image form is open. */
  pulling = false;
  reference = "";
  /** The running or last pull. */
  pull: PullState | null = null;
  confirm: Confirm | null = null;
  loaded = false;
  private handle: PullHandle | null = null;
  /** Bumped per pull so a late event from an older pull is ignored. */
  private generation = 0;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${confirmStyles}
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
    .tablewrap {
      flex: 1;
      overflow: auto;
      padding: 0 4px;
      min-height: 0;
    }
    .banner {
      margin: 0 16px 10px;
      padding: 8px 12px;
      border: 1px solid rgba(252, 211, 77, 0.3);
      background: rgba(252, 211, 77, 0.06);
      border-radius: 8px;
      font-size: 12px;
      color: var(--warn);
    }
    .notice,
    .note,
    form {
      margin: 0 16px 10px;
    }
    form {
      display: flex;
      gap: 6px;
    }
    form input.field {
      flex: 1;
      max-width: 420px;
    }
    .empty {
      padding: 40px 16px;
    }
    table {
      table-layout: fixed;
    }
    td:nth-child(-n + 5) {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .rowact {
      gap: 4px;
    }
    .progress {
      display: flex;
      align-items: center;
      gap: 8px;
    }
    .meter {
      display: inline-block;
      width: 120px;
      height: 4px;
      border-radius: 2px;
      background: var(--border);
      overflow: hidden;
    }
    .meter i {
      display: block;
      height: 100%;
      background: var(--accent);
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
    // Leaving the page cancels a running pull (nothing partial is kept).
    void this.cancelPull();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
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
      this.error = toApiError(err).message;
    } finally {
      this.loaded = true;
    }
  }

  private async run(fn: () => Promise<unknown>): Promise<void> {
    try {
      await fn();
      this.error = null;
    } catch (err) {
      this.error = toApiError(err).message;
    }
  }

  /** Start pulling `reference` (Pull image submit, or Pull again on a row). */
  async startPull(reference: string): Promise<void> {
    const ref = reference.trim();
    if (!validReference(ref)) {
      this.error = `'${reference}' is not an image reference (e.g. alpine:3.20).`;
      return;
    }
    if (this.busy) return;
    const gen = ++this.generation;
    this.note = null;
    this.error = null;
    this.pull = newPull(ref);
    try {
      this.handle = await imagePull(ref, (ev) => {
        if (gen !== this.generation || !this.pull) return;
        this.pull = applyPullEvent(this.pull, ev);
        if (this.pull.ended) void this.finished(gen);
      });
      if (gen !== this.generation) void imagePullCancel(this.handle);
    } catch (err) {
      if (gen === this.generation) {
        this.pull = null;
        this.error = toApiError(err).message;
      }
    }
  }

  private async finished(gen: number): Promise<void> {
    const p = this.pull;
    this.handle = null;
    if (!p || gen !== this.generation) return;
    this.pull = null;
    // Reload first: `load` clears `error`, and the pull's outcome must stay.
    await this.load();
    if (p.error) this.error = `Pull of ${p.reference} failed: ${p.error}`;
    else if (p.cancelled) this.note = `Pull of ${p.reference} cancelled; nothing was kept.`;
    else {
      this.note = `Pulled ${p.reference}.`;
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
        this.error = toApiError(err).message;
      }
    }
  }

  private submitPull(e: Event): void {
    e.preventDefault();
    void this.startPull(this.reference);
  }

  private requestRemove(r: ImageRow): void {
    const used = r.used_by.length > 0;
    this.confirm = {
      title: `Remove image ${r.name}:${r.tag}?`,
      body: used
        ? `It is used by ${r.used_by.join(", ")}. The runtime refuses while any of them runs; a stopped one pulls it again on its next start. Layers no other image shares are deleted.`
        : "The cached image and the layers no other image shares are deleted. Pull it again to use it.",
      label: used ? "Remove anyway" : "Remove",
      run: async () => {
        await imageRemove(r.reference, used);
        this.note = `Removed ${r.reference}.`;
        await this.load();
      }
    };
  }

  private requestPrune(): void {
    const unused = unusedImages(this.rows);
    if (unused.length === 0) {
      this.error = null;
      this.note = "Every cached image is used by a sandbox; nothing to prune.";
      return;
    }
    const total = size(unused.reduce((n, r) => n + r.size_bytes, 0));
    this.confirm = {
      title: `Prune ${unused.length} unused image${unused.length === 1 ? "" : "s"}?`,
      body: `Removes ${unused.map((r) => `${r.name}:${r.tag}`).join(", ")} (${total}) — images no sandbox, running or stopped, uses. This cannot be undone.`,
      label: "Prune",
      run: async () => {
        const report = await imagePrune();
        this.note = `Removed ${report.removed.length} image${report.removed.length === 1 ? "" : "s"} · freed ${size(report.freed_bytes)}.`;
        await this.load();
      }
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (c) await this.run(c.run);
  }

  private renderPull() {
    const p = this.pull;
    if (!p) return nothing;
    const t = pullTotals(p);
    const pct = t.total > 0 ? Math.min(100, Math.round((100 * t.current) / t.total)) : 0;
    const layers = t.layers > 0 ? ` · ${t.done}/${t.layers} layers` : "";
    const bytes = t.total > 0 ? ` · ${size(t.current)} / ${size(t.total)}` : "";
    return html`<div class="note progress" role="status">
      <span>Pulling <span class="mono">${p.reference}</span>${layers}${bytes}</span>
      <span class="meter"><i style="width:${pct}%"></i></span>
      <button class="btn ghost" @click=${() => void this.cancelPull()}>Cancel</button>
    </div>`;
  }

  private renderTable() {
    if (!this.loaded) return nothing;
    if (this.rows.length === 0) return html`<div class="empty">${this.error ? "" : "No cached images. Pull one, or create a sandbox."}</div>`;
    const now = Date.now();
    return html`<table>
      <colgroup>${IMAGE_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead><tr><th>Image</th><th>Tag</th><th>Size</th><th>Used by</th><th>Pulled</th><th></th></tr></thead>
      <tbody>
        ${this.rows.map((r) => {
          const used = usedByLabel(r);
          return html`<tr>
            <td title=${r.reference}><b>${r.name}</b></td>
            <td class="mono" title=${r.digest}>${r.tag}</td>
            <td>${size(r.size_bytes)}</td>
            ${used
              ? html`<td class=${r.used_by.length === 0 ? "muted" : ""} title=${r.used_by_unknown ? USED_BY_UNKNOWN_TITLE : r.used_by.join(", ")}>${used}</td>`
              : html`<td class="muted">unused</td>`}
            <td>${pulledAgo(r.pulled_at_ms, now)}</td>
            <td>
              <span class="rowact">
                <button class="ib" aria-label="Pull ${r.reference} again" title="Pull again" ?disabled=${this.busy} @click=${() => void this.startPull(r.reference)}>${barIcon("refresh")}</button>
                <button class="ib" aria-label="Remove ${r.reference}" title="Remove" @click=${() => this.requestRemove(r)}>${barIcon("x")}</button>
              </span>
            </td>
          </tr>`;
        })}
      </tbody>
    </table>`;
  }

  render() {
    if (!this.supported) {
      return html`
        <div class="pagehead">
          <h2>Images</h2>
          <div class="r">
            <button class="btn" disabled>Pull image</button>
            <button class="btn" disabled>Prune unused</button>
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
          <button class="btn" ?disabled=${this.busy} @click=${() => (this.pulling = !this.pulling)}>Pull image</button>
          <button class="btn" ?disabled=${this.busy || !this.loaded} @click=${() => this.requestPrune()}>Prune unused</button>
        </div>
      </div>
      ${this.pulling
        ? html`<form @submit=${(e: Event) => this.submitPull(e)}>
            <input
              class="field"
              aria-label="Image reference"
              placeholder="image reference, e.g. alpine:3.20"
              autocomplete="off"
              spellcheck="false"
              ?disabled=${this.busy}
              .value=${this.reference}
              @input=${(e: Event) => (this.reference = (e.target as HTMLInputElement).value)}
            />
            <button class="btn primary" type="submit" ?disabled=${this.busy}>Pull</button>
            <button class="btn ghost" type="button" @click=${() => (this.pulling = false)}>Close</button>
          </form>`
        : nothing}
      ${this.renderPull()}
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.note && !this.busy ? html`<div class="note" role="status">${this.note}</div>` : nothing}
      <div class="tablewrap">${this.renderTable()}</div>
      ${renderConfirm(this.confirm, () => (this.confirm = null), () => void this.confirmed())}
    `;
  }
}

customElements.define("nsb-images", NsbImages);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-images": NsbImages;
  }
}
