import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { toApiError, volumeBrowse, volumeCreate, volumeList, volumeRemove } from "../ipc/client";
import type { VolumeRow } from "../ipc/bindings/VolumeRow";
import { sizeQuota, volumeSummary } from "../drawer";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";
import { confirmStyles, renderConfirm, type Confirm } from "./confirm";

/** Column widths (%) measured from the sketch's Volumes table (screen 5, 1120 px wide). */
export const VOLUME_COLUMNS = [15.95, 21.5, 18.21, 30.48, 13.85] as const;

/** A volume name the runtime accepts (no path separators, not `.`/`..`). */
export function validVolumeName(name: string): boolean {
  return /^[A-Za-z0-9][A-Za-z0-9_.-]*$/.test(name) && name !== "." && name !== "..";
}

/**
 * Volumes view (sketch screen 5, lower half): head "Volumes · N · size" with
 * Create, then Name / Backing / Size·quota / Mounted in / Browse, Remove.
 * Hidden behind a notice when the runtime lacks the `volumes` capability.
 */
export class NsbVolumes extends LitElement {
  static properties = {
    capabilities: { attribute: false },
    rows: { state: true },
    error: { state: true },
    creating: { state: true },
    name: { state: true },
    confirm: { state: true },
    loaded: { state: true }
  };

  capabilities: string[] = [];
  rows: VolumeRow[] = [];
  error: string | null = null;
  /** The Create form is open. */
  creating = false;
  name = "";
  confirm: Confirm | null = null;
  loaded = false;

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
    .notice,
    form {
      margin: 0 16px 10px;
    }
    form {
      display: flex;
      gap: 6px;
    }
    .empty {
      padding: 40px 16px;
    }
    table {
      table-layout: fixed;
    }
    td:nth-child(-n + 4) {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .rowact {
      gap: 4px;
    }
  `;

  get supported(): boolean {
    return this.capabilities.includes("volumes");
  }

  connectedCallback(): void {
    super.connectedCallback();
    if (this.supported) void this.load();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("capabilities") && changed.get("capabilities") !== undefined && this.supported && !this.loaded) {
      void this.load();
    }
  }

  async load(): Promise<void> {
    try {
      this.rows = await volumeList();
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

  async create(e?: Event): Promise<void> {
    e?.preventDefault();
    const name = this.name.trim();
    if (!validVolumeName(name)) {
      this.error = `'${name}' is not a valid volume name (letters, digits, . _ -).`;
      return;
    }
    await this.run(async () => {
      await volumeCreate(name, null);
      this.name = "";
      this.creating = false;
    });
    await this.load();
  }

  private requestRemove(v: VolumeRow): void {
    const mounted = v.mounted_in.length > 0 ? ` It is mounted in ${v.mounted_in.join(", ")}.` : "";
    this.confirm = {
      title: `Remove volume ${v.name}?`,
      body: `The volume and the data it owns are deleted; an external backing directory is left in place.${mounted} This cannot be undone.`,
      label: "Remove",
      run: async () => {
        await volumeRemove(v.name);
        await this.load();
      }
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    this.confirm = null;
    if (c) await this.run(c.run);
  }

  private renderTable() {
    if (!this.loaded) return nothing;
    if (this.rows.length === 0) return html`<div class="empty">${this.error ? "" : "No volumes yet."}</div>`;
    return html`<table>
      <colgroup>${VOLUME_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead><tr><th>Name</th><th>Backing</th><th>Size / quota</th><th>Mounted in</th><th></th></tr></thead>
      <tbody>
        ${this.rows.map(
          (v) => html`<tr>
            <td><b>${v.name}</b></td>
            <td>${v.backing}</td>
            <td>${sizeQuota(v)}</td>
            ${v.mounted_in.length > 0 ? html`<td>${v.mounted_in.join(", ")}</td>` : html`<td class="muted">—</td>`}
            <td>
              <span class="rowact">
                <button title=${v.host_path ?? "Show the backing directory"} @click=${() => void this.run(() => volumeBrowse(v.name))}>Browse</button>
                <button class="ib" aria-label="Remove ${v.name}" title="Remove" @click=${() => this.requestRemove(v)}>${barIcon("x")}</button>
              </span>
            </td>
          </tr>`
        )}
      </tbody>
    </table>`;
  }

  render() {
    if (!this.supported) {
      return html`<div class="pagehead"><h2>Volumes</h2></div>
        <div class="notice" role="alert">This runtime does not advertise the <span class="mono">volumes</span> capability.</div>`;
    }
    return html`
      <div class="pagehead">
        <h2>Volumes</h2>
        <span class="sub">${volumeSummary(this.rows)}</span>
        <div class="r"><button class="btn" @click=${() => (this.creating = !this.creating)}>${barIcon("plus")}Create</button></div>
      </div>
      ${this.creating
        ? html`<form @submit=${(e: Event) => void this.create(e)}>
            <input
              class="field"
              aria-label="Volume name"
              placeholder="name"
              autocomplete="off"
              spellcheck="false"
              .value=${this.name}
              @input=${(e: Event) => (this.name = (e.target as HTMLInputElement).value)}
            />
            <button class="btn primary" type="submit">Create</button>
            <button class="btn ghost" type="button" @click=${() => (this.creating = false)}>Cancel</button>
          </form>`
        : nothing}
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      <div class="tablewrap">${this.renderTable()}</div>
      ${renderConfirm(this.confirm, () => (this.confirm = null), () => void this.confirmed())}
    `;
  }
}

customElements.define("nsb-volumes", NsbVolumes);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-volumes": NsbVolumes;
  }
}
