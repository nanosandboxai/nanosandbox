import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { boxSizing } from "../styles/shared";
import { errorText, notifyError } from "../errors";
import { notify } from "../notices";
import { fileSize, percent } from "../drawer";
import { count } from "../bulk";
import { ARTIFACT, ARTIFACTS_SOURCE, artifactAbout, artifactState } from "../artifacts";
import { ARTIFACTS_CHANGED_EVENT, type ArtifactsChangedDetail } from "../artifacts-sync";
import { putArtifacts } from "../artifacts-put";
import { FS_PREVIEW_BYTES, fsRead } from "../ipc/client";
import { artifactsList, sandboxArtifactRemove, sandboxArtifactUpdate, sandboxArtifacts } from "../ipc/artifacts";
import type { ArtifactEntry } from "../ipc/bindings/ArtifactEntry";
import type { FsPreview } from "../ipc/bindings/FsPreview";
import type { SandboxArtifact } from "../ipc/bindings/SandboxArtifact";
import type { UploadProgress } from "../ipc/bindings/UploadProgress";
import { requestConfirm } from "./confirm-dialog";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/sheet";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "./nsb-artifact-dialog";
import type { NsbArtifactDialog } from "./nsb-artifact-dialog";
import { barIcon, barIconStyles, kitIcon } from "./icons";
import { PANEL_SECTIONS } from "../panel-sections";
import { panelSection } from "./panel-parts";

/** `nsb-type-paths` (bubbling, composed): type guest paths into the sandbox's terminal, without an Enter. The Workspace sets `typed`. */
export interface TypePathsDetail {
  sandbox: string;
  paths: string[];
  typed: boolean;
}

export const TYPE_PATHS_EVENT = "nsb-type-paths";

/** An open file: its text once read, or why it can't be shown. */
interface Shown {
  file: SandboxArtifact;
  preview: FsPreview | null;
  error: string;
}

/** What a file's icons say; their names have the file in them. */
const TIPS = { term: "Insert path", refresh: "Update", undo: "Add again", bookmark: "Keep", trash: "Delete", x: "Remove" } as const;

/**
 * The panel section **Artifacts**: the files this sandbox was given, from
 * the library or only here. *Choose* takes files of the library, *Upload*
 * files of this computer (only for this sandbox). A row opens the file and
 * has: insert its path into the prompt (never an Enter), take the library's
 * newer version (a copy changed here is replaced only after a question) or
 * put a missing file back, keep one that is only here in the library, and
 * remove.
 *
 * Properties: `sandbox`, `blocked` (why nothing can be put in or read now,
 * else null), `prompt` (it has a terminal to type into), `active`.
 */
export class NsbSandboxArtifacts extends LitElement {
  static properties = {
    sandbox: {},
    blocked: { attribute: false },
    prompt: { type: Boolean },
    narrow: { type: Boolean },
    active: { type: Boolean },
    files: { state: true },
    error: { state: true },
    upload: { state: true },
    working: { state: true },
    library: { state: true },
    choosing: { state: true },
    ticked: { state: true },
    shown: { state: true },
    showing: { state: true }
  };

  sandbox = "";
  blocked: string | null = null;
  prompt = false;
  /** The panel is narrow: Choose and Upload are icons, so the title keeps its room. */
  narrow = false;
  active = true;
  files: SandboxArtifact[] | null = null;
  error = "";
  /** Files on their way: their progress (null: none). */
  upload: Pick<UploadProgress, "sent" | "total"> | null = null;
  /** The file an action works on. */
  working: string | null = null;
  /** The library, while Choose is open. */
  library: ArtifactEntry[] = [];
  choosing = false;
  ticked: string[] = [];
  /** The file in the sheet (kept while it slides out). */
  shown: Shown | null = null;
  showing = false;

  private reading = 0;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: block;
        flex: none;
        min-width: 0;
        font-size: var(--fs-sm);
      }
      .list {
        display: flex;
        flex-direction: column;
      }
      .it {
        display: flex;
        align-items: center;
        gap: 2px;
        min-width: 0;
        padding: 5px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .it:first-child {
        border-top: 0;
      }
      .lab {
        flex: 1;
        min-width: 0;
        margin-right: 6px;
      }
      .lab button {
        display: block;
        max-width: 100%;
        padding: 0;
        border: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        background: transparent;
        color: var(--text);
        font: var(--fs-sm) var(--mono);
        text-align: left;
        cursor: pointer;
      }
      .lab button:disabled {
        cursor: default;
      }
      .lab button:hover:not(:disabled) {
        text-decoration: underline;
        text-underline-offset: 3px;
      }
      .lab button:focus-visible {
        outline: 1px solid var(--border-focus);
        outline-offset: 2px;
        border-radius: var(--radius-xs);
      }
      small {
        display: block;
        color: var(--text-muted);
        font-size: var(--fs-xs);
      }
      small.state {
        color: var(--accent-ink);
      }
      .note {
        margin: 0;
        padding: 6px 0;
        color: var(--text-muted);
        overflow-wrap: anywhere;
      }
      .up {
        display: grid;
        gap: 6px;
        padding: 6px 0;
      }
      .up .note {
        padding: 0;
      }
      nsb-dialog {
        --dialog-width: 520px;
      }
      .choices {
        display: grid;
        max-height: 46vh;
        overflow-y: auto;
        scrollbar-width: thin;
      }
      .choices label {
        display: flex;
        align-items: center;
        gap: 10px;
        min-width: 0;
        padding: 8px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .choices label:first-child {
        border-top: 0;
      }
      .choices .nm {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font: var(--fs-sm) var(--mono);
        color: var(--text);
      }
      .choices .sz {
        flex: none;
        color: var(--text-muted);
        font-size: var(--fs-xs);
      }
      nsb-sheet {
        --sheet-width: 640px;
      }
      pre {
        margin: 0;
        white-space: pre-wrap;
        overflow-wrap: anywhere;
        font: var(--fs-sm) / 1.55 var(--mono);
        color: var(--text);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(ARTIFACTS_CHANGED_EVENT, this.onChanged);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(ARTIFACTS_CHANGED_EVENT, this.onChanged);
  }

  private readonly onChanged = (e: Event): void => {
    const { sandbox } = (e as CustomEvent<ArtifactsChangedDetail>).detail;
    if (sandbox === null || sandbox === this.sandbox) void this.load();
  };

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("sandbox")) {
      this.files = null;
      this.error = "";
      this.upload = null;
      this.working = null;
      this.choosing = false;
      this.showing = false;
    }
    if (this.sandbox && this.active && (changed.has("sandbox") || changed.has("active") || changed.has("blocked"))) void this.load();
  }

  async load(): Promise<void> {
    const { sandbox } = this;
    const turn = ++this.reading;
    try {
      const files = await sandboxArtifacts(sandbox, this.blocked === null);
      if (turn !== this.reading) return;
      this.files = files;
      this.error = "";
    } catch (err) {
      if (turn !== this.reading) return;
      this.files ??= [];
      this.error = errorText(err);
    }
  }

  private get dialog(): NsbArtifactDialog | null {
    return this.renderRoot.querySelector<NsbArtifactDialog>("nsb-artifact-dialog");
  }

  /** Put files in; the section shows how far it is. */
  async put(ids: string[], paths: string[]): Promise<void> {
    const n = ids.length + paths.length;
    if (n === 0 || this.upload !== null) return;
    const { sandbox } = this;
    const here = () => this.sandbox === sandbox;
    this.upload = { sent: 0, total: 0 };
    try {
      await putArtifacts(sandbox, ids, paths, (p) => here() && (this.upload = p));
      if (!here()) notify({ tone: "success", title: `${count(n, ARTIFACT)} put into ${sandbox}`, source: ARTIFACTS_SOURCE });
    } catch (err) {
      notifyError(`Could not put ${n === 1 ? "the file" : "the files"} into ${sandbox}`, err, { source: ARTIFACTS_SOURCE });
    } finally {
      if (here()) this.upload = null;
    }
  }

  private async pickFiles(): Promise<void> {
    try {
      const picked = await openDialog({ multiple: true, directory: false, title: `Files for ${this.sandbox}` });
      if (picked !== null) await this.put([], Array.isArray(picked) ? picked : [picked]);
    } catch (err) {
      notifyError("Could not choose files", err, { source: ARTIFACTS_SOURCE });
    }
  }

  /** The library's files this sandbox does not have (or no longer). */
  private async openChoose(): Promise<void> {
    try {
      const rows = await artifactsList();
      const here = new Set((this.files ?? []).filter((f) => !f.missing).map((f) => f.library));
      this.library = rows.map((r) => r.entry).filter((e) => !here.has(e.id));
      this.ticked = [];
      this.choosing = true;
    } catch (err) {
      notifyError("Could not read the Artifacts library", err, { source: ARTIFACTS_SOURCE });
    }
  }

  private chosen(value: string): void {
    this.choosing = false;
    if (value === "add") void this.put(this.ticked, []);
  }

  private typePath(a: SandboxArtifact): void {
    const detail: TypePathsDetail = { sandbox: this.sandbox, paths: [a.path], typed: false };
    this.dispatchEvent(new CustomEvent<TypePathsDetail>(TYPE_PATHS_EVENT, { detail, bubbles: true, composed: true }));
    if (!detail.typed) notify({ tone: "warning", title: "The path was not typed", detail: `The terminal of ${this.sandbox} is not connected.`, source: ARTIFACTS_SOURCE });
  }

  private async openFile(a: SandboxArtifact): Promise<void> {
    this.shown = { file: a, preview: null, error: "" };
    this.showing = true;
    const same = () => this.shown?.file === a;
    try {
      const preview = await fsRead(this.sandbox, a.path, FS_PREVIEW_BYTES);
      if (same()) this.shown = { file: a, preview, error: "" };
    } catch (err) {
      if (same()) this.shown = { file: a, preview: null, error: errorText(err) };
    }
  }

  private async act(a: SandboxArtifact, doing: string, run: () => Promise<unknown>): Promise<void> {
    if (this.working !== null) return;
    this.working = a.name;
    try {
      await run();
    } catch (err) {
      notifyError(`Could not ${doing} ${a.name}`, err, { source: ARTIFACTS_SOURCE });
    } finally {
      this.working = null;
    }
  }

  private askReplace(a: SandboxArtifact): void {
    const { sandbox } = this;
    requestConfirm(this, {
      title: `Replace ${a.name}?`,
      body: `The file in ${sandbox} was changed there. Its changes are lost, and the library's version takes its place.`,
      label: "Replace",
      run: () => this.act(a, "replace", () => sandboxArtifactUpdate(sandbox, a.name, true))
    });
  }

  /** Take the library's version, or put a missing file back; a changed copy is asked about first. */
  private async take(a: SandboxArtifact): Promise<void> {
    if (a.changed && !a.missing) return this.askReplace(a);
    await this.act(a, a.missing ? "put back" : "update", async () => {
      if ((await sandboxArtifactUpdate(this.sandbox, a.name, false)) === "changed") this.askReplace(a);
    });
  }

  private askRemove(a: SandboxArtifact): void {
    const { sandbox } = this;
    const run = () => this.act(a, "remove", () => sandboxArtifactRemove(sandbox, a.name));
    // The library still has it as it was: nothing is lost.
    if (a.missing || (a.library !== null && !a.changed)) {
      void run();
      return;
    }
    const why = a.library === null ? `It is only in ${sandbox}, so it is gone then.` : `It was changed in ${sandbox}. The library keeps its own version.`;
    requestConfirm(this, { title: `Delete ${a.name}?`, body: `${why} This cannot be undone.`, label: "Delete", run });
  }

  private renderRow(a: SandboxArtifact) {
    const off = this.blocked !== null || this.working === a.name;
    const why = this.blocked ?? nothing;
    const state = artifactState(a);
    const button = (icon: keyof typeof TIPS, label: string, run: () => void) =>
      html`<nsb-icon-button size="sm" label=${label} tip=${TIPS[icon]} title=${why} ?disabled=${off} @click=${run}>${barIcon(icon)}</nsb-icon-button>`;
    return html`<div class="it" data-name=${a.name}>
      <div class="lab">
        <button title=${a.path} ?disabled=${off || a.missing} @click=${() => void this.openFile(a)}>${a.name}</button>
        <small>${artifactAbout(a)}</small>${state ? html`<small class="state">${state}</small>` : nothing}
      </div>
      ${this.prompt && !a.missing ? button("term", `Insert the path of ${a.name} into the prompt`, () => this.typePath(a)) : nothing}
      ${a.library !== null && a.missing ? button("undo", `Put ${a.name} back`, () => void this.take(a)) : nothing}
      ${a.library !== null && !a.missing && a.newer ? button("refresh", `Update ${a.name} to the library's version`, () => void this.take(a)) : nothing}
      ${a.library === null && !a.missing ? button("bookmark", `Keep ${a.name} in the library`, () => void this.dialog?.openKeep(this.sandbox, a.path)) : nothing}
      ${a.library === null && !a.missing ? button("trash", `Delete ${a.name}`, () => this.askRemove(a)) : button("x", `Remove ${a.name} from ${this.sandbox}`, () => this.askRemove(a))}
    </div>`;
  }

  private renderUpload() {
    const u = this.upload;
    if (!u) return nothing;
    const pct = percent(u.sent, u.total);
    return html`<div class="up">
      <p class="note" role="status">Putting files into the sandbox ${pct}%</p>
      <nsb-progress .value=${pct} label="Putting files into the sandbox"></nsb-progress>
    </div>`;
  }

  private renderChoose() {
    return html`<nsb-dialog class="choose" heading="Choose artifacts" .open=${this.choosing} @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.chosen(e.detail.value)}>
      ${this.library.length > 0 ? `They are put into ${this.sandbox} at once.` : "Every file of your library is in this sandbox already, or the library is empty. Upload files here, or on the Artifacts page."}
      <div slot="body" class="choices">
        ${this.library.map(
          (e) => html`<label data-id=${e.id}>
            <nsb-checkbox
              label="Take ${e.name}"
              .checked=${live(this.ticked.includes(e.id))}
              @change=${(ev: Event) => (this.ticked = (ev.currentTarget as NsbCheckbox).checked ? [...this.ticked, e.id] : this.ticked.filter((id) => id !== e.id))}
            ></nsb-checkbox>
            <span class="nm" title=${e.name}>${e.name}</span><span class="sz">${fileSize(e.size)}</span>
          </label>`
        )}
      </div>
      <nsb-button slot="actions" data-close="cancel">${this.library.length > 0 ? "Cancel" : "Close"}</nsb-button>
      ${this.library.length > 0
        ? html`<nsb-button slot="actions" variant="filled" data-close="add" ?disabled=${this.ticked.length === 0}>${this.ticked.length > 1 ? `Add ${count(this.ticked.length, ARTIFACT)}` : "Add"}</nsb-button>`
        : nothing}
    </nsb-dialog>`;
  }

  private renderFile() {
    const s = this.shown;
    const p = s?.preview ?? null;
    return html`<nsb-sheet heading=${s?.file.name ?? ""} sub=${s ? `${s.file.path}${p?.truncated ? " · the first 1 MB" : ""}` : ""} .open=${this.showing} @close=${(e: Event) => e.target === e.currentTarget && (this.showing = false)}>
      ${s?.error ? html`<p class="note" role="alert">${s.error}</p>` : p === null ? html`<p class="note" role="status">Opening…</p>` : p.binary ? html`<p class="note">This file is not text, so it can't be shown here.</p>` : html`<pre tabindex="0">${p.text}</pre>`}
    </nsb-sheet>`;
  }

  render() {
    const files = this.files;
    const off = this.blocked !== null || this.upload !== null;
    // The dialogs stay outside the folding body: a hidden parent keeps a modal from showing.
    return html`<section aria-label="Artifacts">
      ${panelSection("artifacts", {
        count: files?.length ?? 0,
        actions: html`
        <nsb-button class="choose" slot="actions" size="sm" variant="ghost" label="Choose artifacts" ?icon-only=${this.narrow} title=${this.blocked ?? (this.narrow ? "Choose artifacts" : nothing)} ?disabled=${off} @click=${() => void this.openChoose()}>${this.narrow ? kitIcon("plus", "icon") : "Choose"}</nsb-button>
        <nsb-button class="upload" slot="actions" size="sm" variant="ghost" label="Upload files for the agent" ?icon-only=${this.narrow} title=${this.blocked ?? (this.narrow ? "Upload files for the agent" : nothing)} ?disabled=${off} @click=${() => void this.pickFiles()}>${this.narrow ? kitIcon("upload", "icon") : "Upload"}</nsb-button>`,
        rows: html`${this.error ? html`<p class="note" role="alert">${this.error}</p>` : nothing} ${this.renderUpload()}
        ${files === null
          ? nothing
          : files.length > 0
            ? html`<div class="list">${files.map((f) => this.renderRow(f))}</div>`
            : this.error || this.upload
              ? nothing
              : html`<p class="note">${PANEL_SECTIONS.artifacts.empty} Upload files for the agent${this.prompt ? ", or drop them on its terminal" : ""}.</p>`}`
      })}
      ${this.renderChoose()} ${this.renderFile()}
      <nsb-artifact-dialog></nsb-artifact-dialog>
    </section>`;
  }
}

customElements.define("nsb-sandbox-artifacts", NsbSandboxArtifacts);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-artifacts": NsbSandboxArtifacts;
  }
}
