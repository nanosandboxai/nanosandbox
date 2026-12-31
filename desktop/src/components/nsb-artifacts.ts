import { LitElement, css, html, nothing } from "lit";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing, pageStyles } from "../styles/shared";
import { drawerStyles } from "./drawer.styles";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import { Pager, pagerStyles } from "./pager";
import { CONFIRM_IDLE, renderConfirmDialog, runStaying, type Confirm, type ConfirmRun } from "./confirm-dialog";
import { dropStyles, renderDropHere } from "./drop-here";
import { FileDrop } from "../file-drop";
import { ARTIFACT, ARTIFACTS_SOURCE, SIZE_HINT, deleteArtifactsBody, givenText, librarySummary } from "../artifacts";
import { ARTIFACTS_CHANGED_EVENT, type ArtifactsChangedDetail } from "../artifacts-sync";
import { artifactDelete, artifactExport, artifactsList } from "../ipc/artifacts";
import type { ArtifactEntry } from "../ipc/bindings/ArtifactEntry";
import type { ArtifactRow } from "../ipc/bindings/ArtifactRow";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { bulkNotice, count, keepShown, runBulk } from "../bulk";
import { fileSize } from "../drawer";
import { ago } from "../format";
import { errorText, notifyError } from "../errors";
import { notify } from "../notices";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import "./nsb-agent-icon";
import "./nsb-artifact-dialog";
import type { NsbArtifactDialog } from "./nsb-artifact-dialog";
import { barIcon } from "./icons";

/** Column widths (%): checkbox, Name, Size, Given to, Used by, Changed, actions. */
const COLUMNS = [2.5, 29, 10, 22, 11, 13, 12.5] as const;

/**
 * The Artifacts page: the library of files that sandboxes get in their
 * uploads folder. Upload (also by dropping files on the page), Download to a
 * folder, Edit and Delete, one or several. The list follows the sandboxes
 * (Used by) and changes made elsewhere.
 */
export class NsbArtifacts extends LitElement {
  static properties = {
    sandboxes: { attribute: false },
    rows: { state: true },
    loaded: { state: true },
    error: { state: true },
    picked: { state: true },
    confirm: { state: true },
    confirmRun: { state: true }
  };

  /** Every sandbox (the shell's list): a change reloads Used by. */
  sandboxes: SandboxRow[] = [];
  rows: ArtifactRow[] = [];
  loaded = false;
  error: string | null = null;
  /** Ids ticked for Delete. */
  picked: string[] = [];
  confirm: Confirm | null = null;
  confirmRun: ConfirmRun = CONFIRM_IDLE;

  private sandboxKey = "";
  private readonly pages = new Pager(this, "artifacts");
  private readonly drop: FileDrop = new FileDrop(this, {
    target: (): Element | null => (this.loaded && this.confirm === null && !this.dialog?.open ? this : null),
    onFiles: (paths) => void this.dialog?.openUpload(paths)
  });

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${bulkStyles}
    ${pageStyles}
    ${pagerStyles}
    ${dropStyles}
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
    td.name {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    td.given {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    button.link {
      max-width: 100%;
      padding: 0;
      border: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      background: transparent;
      color: var(--text);
      font: var(--fs-sm) var(--mono);
      cursor: pointer;
    }
    button.link:hover {
      text-decoration: underline;
      text-underline-offset: 3px;
    }
    button.link:focus-visible {
      outline: 1px solid var(--border-focus);
      outline-offset: 2px;
      border-radius: var(--radius-xs);
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(ARTIFACTS_CHANGED_EVENT, this.onChanged);
    void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(ARTIFACTS_CHANGED_EVENT, this.onChanged);
  }

  private readonly onChanged = (_e: Event & { detail?: ArtifactsChangedDetail }): void => void this.load();

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("rows") || changed.has("picked")) {
      this.picked = keepShown(
        this.picked,
        this.rows.map((r) => r.entry.id)
      );
    }
    const key = this.sandboxes
      .map((s) => s.name)
      .sort()
      .join("\n");
    const other = key !== this.sandboxKey;
    this.sandboxKey = key;
    if (this.loaded && other && changed.has("sandboxes")) void this.load();
  }

  private get dialog(): NsbArtifactDialog | null {
    return this.renderRoot.querySelector<NsbArtifactDialog>("nsb-artifact-dialog");
  }

  async load(): Promise<void> {
    try {
      this.rows = await artifactsList();
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.loaded = true;
    }
  }

  /** Copy a file out of the library into a folder the user chooses. */
  async download(e: ArtifactEntry): Promise<void> {
    try {
      const folder = await openDialog({ directory: true, multiple: false, title: `Save ${e.name} to a folder` });
      if (typeof folder !== "string") return;
      const path = await artifactExport(e.id, folder);
      notify({ tone: "success", title: `${e.name} downloaded`, detail: path, source: ARTIFACTS_SOURCE });
    } catch (err) {
      notifyError(`Could not download ${e.name}`, err, { source: ARTIFACTS_SOURCE });
    }
  }

  requestDelete(rows: readonly ArtifactRow[]): void {
    if (rows.length === 0) return;
    const users = [...new Set(rows.flatMap((r) => r.used_by))];
    this.confirmRun = CONFIRM_IDLE;
    this.confirm = {
      title: `Delete ${rows.length === 1 ? rows[0].entry.name : count(rows.length, ARTIFACT)}?`,
      body: deleteArtifactsBody(rows.length, users),
      label: "Delete",
      stay: true,
      run: async (progress) => {
        if (rows.length === 1) {
          await artifactDelete(rows[0].entry.id);
          notify({ tone: "success", title: `${rows[0].entry.name} deleted`, source: ARTIFACTS_SOURCE });
          return;
        }
        const report = await runBulk(
          rows.map((r) => ({ label: r.entry.name, item: r.entry.id, skip: null })),
          artifactDelete,
          progress
        );
        this.picked = [];
        notify(bulkNotice(report, ARTIFACT, ARTIFACTS_SOURCE));
      }
    };
  }

  private async confirmed(): Promise<void> {
    const c = this.confirm;
    if (!c || this.confirmRun.busy !== null) return;
    if (await runStaying(c, (r) => (this.confirmRun = r))) this.confirm = null;
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  private renderUpload(filled = false) {
    return html`<nsb-button class="upload" variant=${filled ? "filled" : nothing} @click=${() => void this.dialog?.openUpload()}>${barIcon("upload")}Upload</nsb-button>`;
  }

  private renderRow(r: ArtifactRow) {
    const e = r.entry;
    const n = r.used_by.length;
    const edit = () => void this.dialog?.openEdit(e);
    return html`<tr
      class="pickable ${this.picked.includes(e.id) ? "picked" : ""}"
      data-id=${e.id}
      tabindex="0"
      @keydown=${(ev: KeyboardEvent) => rowKeydown(ev, e.id, this.picked, this.setPicked)}
    >
      <td class="pk">${renderRowBox(e.id, e.name, this.picked, this.setPicked)}</td>
      <td class="name"><button class="link" title=${e.name} @click=${edit}>${e.name}</button></td>
      <td>${fileSize(e.size)}</td>
      <td class="given" title=${e.given.to === "projects" ? e.given.paths.join("\n") : nothing}>${givenText(e.given)}</td>
      ${n === 0 ? html`<td class="used muted">—</td>` : html`<td class="used" title=${r.used_by.join(", ")}>${n}</td>`}
      <td title=${new Date(e.changed_ms).toLocaleString()}>${ago(e.changed_ms, Date.now())}</td>
      <td>
        <span class="rowact">
          <nsb-icon-button label="Download ${e.name}" tip="Download" @click=${() => void this.download(e)}>${barIcon("download")}</nsb-icon-button>
          <nsb-icon-button label="Edit ${e.name}" tip="Edit" @click=${edit}>${barIcon("edit")}</nsb-icon-button>
          <nsb-icon-button label="Delete ${e.name}" tip="Delete" @click=${() => this.requestDelete([r])}>${barIcon("x")}</nsb-icon-button>
        </span>
      </td>
    </tr>`;
  }

  private renderBody() {
    if (!this.loaded || (this.error !== null && this.rows.length === 0)) return nothing;
    if (this.rows.length === 0) {
      return html`<div class="blank"><nsb-agent-icon></nsb-agent-icon>
        <h3>No artifacts yet</h3>
        <p>Keep files that your agents need again and again, such as a style guide or test data. A sandbox finds the ones it gets in its uploads folder.</p>
        ${this.renderUpload(true)}
      </div>`;
    }
    const shown = this.pages.rows(this.rows);
    const ids = shown.map((r) => r.entry.id);
    return html`<table aria-label="Artifacts" @keydown=${(e: KeyboardEvent) => tableKeydown(e, ids, this.setPicked)}>
      <colgroup class="pick">${COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead>
        <tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, ARTIFACT[1])}</th><th>Name</th><th>Size</th><th>Given to</th><th>Used by</th><th>Changed</th><th></th></tr>
      </thead>
      <tbody>${shown.map((r) => this.renderRow(r))}</tbody>
    </table>`;
  }

  render() {
    const picked = this.rows.filter((r) => this.picked.includes(r.entry.id));
    return html`
      <div class="pagehead">
        <h2>Artifacts</h2>
        ${this.rows.length > 0 ? html`<span class="sub">${librarySummary(this.rows.map((r) => r.entry))}</span>` : nothing}
        <div class="r">
          ${renderSelectBar(
            picked.length,
            () => this.requestDelete(picked),
            () => (this.picked = [])
          )}
          ${this.rows.length > 0 ? this.renderUpload() : nothing}
        </div>
      </div>
      ${this.error !== null ? html`<div class="notice" role="alert">Could not load the artifacts: ${this.error}</div>` : nothing}
      <section class="panel"><div class="tablewrap">${this.renderBody()}</div>${this.pages.render()}</section>
      ${this.drop.over ? renderDropHere("Drop to keep it in the library", SIZE_HINT) : nothing}
      <nsb-artifact-dialog></nsb-artifact-dialog>
      ${renderConfirmDialog(this, this.confirm, (ok) => (ok ? void this.confirmed() : (this.confirm = null)), this.confirmRun)}
    `;
  }
}

customElements.define("nsb-artifacts", NsbArtifacts);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-artifacts": NsbArtifacts;
  }
}
