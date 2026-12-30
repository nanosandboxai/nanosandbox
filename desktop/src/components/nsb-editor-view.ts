import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { live } from "lit/directives/live.js";
import { unsafeHTML } from "lit/directives/unsafe-html.js";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { onPaneFiles, paneLookNow, toApiError } from "../ipc/client";
import { paneFileOpen, paneFileSave } from "../ipc/edit";
import { paneBranchOpen, paneFileView, paneRepos } from "../ipc/branch";
import type { OpenedFile } from "../ipc/bindings/OpenedFile";
import type { RepoChanges } from "../ipc/bindings/RepoChanges";
import { createEditor, type EditorHandle, type FileSetup } from "../editor/load";
import { SAFE_LINK, isMarkdown, markdownHtml } from "../editor/preview";
import { reportUnsaved } from "../quit-guard";
import { barIcon, barIconStyles } from "./icons";
import { boxSizing } from "../styles/shared";
import { isMac, isWindows } from "../keymap";
import { revealLabel } from "../changed-files";
import { shortPath } from "../path-parts";
import { pathStyles } from "./path.styles";
import type { NumberDetail } from "@nanosandbox/ui/slider";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/splitter";
import "./nsb-commit-bar";
import "./nsb-file-history";

/** What the editor drawer shows: a file of a group of the panel, or of an earlier branch (read-only). */
export interface FileTarget {
  paneId: number;
  repo: string;
  path: string;
  reference: string | null;
}

/** Its width: at least this, at most what the terminal has. */
export const FILE_VIEW_MIN = 320;
export const FILE_VIEW_DEFAULT = 560;
const WIDTH_KEY = "fileView.width";
const CHANGES_KEY = "editor.changes";
/** The core's word for a file that changed since it was opened (`edit_file::CHANGED`). */
const CHANGED = "changed since you opened it";
/** Why the file of a sandbox the app is removing is read-only (`edit_file::BEING_REMOVED`). */
export const BEING_REMOVED = "This sandbox is being deleted.";
/** Pictures: shown from their bytes (`pane_file_view`), never as text. */
const PICTURE = /\.(png|jpe?g|gif|webp|bmp|ico)$/i;

/** The saved width, or the default. */
export function savedWidth(store: Pick<Storage, "getItem"> = localStorage): number {
  const n = Number(store.getItem(WIDTH_KEY));
  return Number.isFinite(n) && n >= FILE_VIEW_MIN ? n : FILE_VIEW_DEFAULT;
}

/** Changes (the diff), unless *Whole file* was chosen. */
export function savedChanges(store: Pick<Storage, "getItem"> = localStorage): boolean {
  return store.getItem(CHANGES_KEY) !== "false";
}

/** The file's name (its last path part). */
export function fileName(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

/** "1 change", "3 changes". */
export function changeCount(n: number): string {
  return `${n} ${n === 1 ? "change" : "changes"}`;
}

/** The leave dialog's answer. */
type Leave = "save" | "discard" | "cancel";

/**
 * The editor drawer beside the sandbox panel (sketch 3s / 3t / 3u): one file
 * in CodeMirror (`src/editor/`, its own chunk, fetched on the first open),
 * opened with `pane_file_open`. Head: path (· repository), an unsaved dot,
 * *Changes | Whole file* when the file has a base (the diff against the
 * branch's start or the folder's earlier copy), Save (⌘S / Ctrl+S), Close
 * (Esc when there is nothing unsaved; `nsb-editor-close`). Save sends the
 * hash the file was opened with: a file that changed meanwhile asks
 * Reload / Overwrite. It follows the file (`app://pane-files`): reopened
 * when nothing is unsaved, else the *Changed by the agent* banner with
 * Reload / Keep mine. Closing with unsaved edits asks Save / Discard /
 * Cancel ({@link requestClose}; Discard puts the text back), and the view
 * tells of unsaved edits (`nsb-editor-dirty`, for ⌘Q). While the app removes
 * its sandbox (`removing`) it is read-only and says so. A read-only file says why and offers no
 * Save; a picture is drawn from its bytes. In Changes mode each block of
 * the diff has "↶ Undo" (it edits the text; Save writes it). A file of a
 * repository the app cloned has the commit bar under it (`nsb-commit-bar`,
 * its group read with `pane_repos`), and one of any repository has History
 * (`nsb-file-history`). Its left edge drags
 * (`FILE_VIEW_MIN` to `max`, `nsb-editor-width`, remembered); `cover`: the
 * window is too narrow for both, so it covers the panel with a back arrow.
 */
export class NsbEditorView extends LitElement {
  static properties = {
    target: { attribute: false },
    max: { type: Number },
    width: { type: Number },
    cover: { type: Boolean, reflect: true },
    removing: { type: Boolean },
    opened: { state: true },
    error: { state: true },
    dirty: { state: true },
    changes: { state: true },
    saving: { state: true },
    conflict: { state: true },
    agentChanged: { state: true },
    leave: { state: true },
    picture: { state: true },
    stats: { state: true },
    group: { state: true },
    tracked: { state: true },
    past: { state: true },
    preview: { state: true },
    previewHtml: { state: true }
  };

  target: FileTarget | null = null;
  /** The most it may be wide (the terminal's width). */
  max = 2000;
  width = savedWidth();
  cover = false;
  /** The app is removing the pane's sandbox: read-only, saying so. */
  removing = false;
  /** The file as opened or last saved (its `sha256` is what Save sends). */
  opened: OpenedFile | null = null;
  error: string | null = null;
  /** The text differs from what was opened or saved. */
  dirty = false;
  /** Changes mode (the diff), when the file has a base. */
  changes = savedChanges();
  saving = false;
  /** Save found the file changed: Reload / Overwrite. */
  conflict = false;
  /** The agent wrote a newer version while edits were unsaved: the banner. */
  agentChanged: OpenedFile | null = null;
  /** Closing with unsaved edits: Save / Discard / Cancel. */
  leave = false;
  picture: { mime: string; data: string } | null = null;
  stats = { chunks: 0, added: 0, removed: 0 };
  /** The file's repository when the app cloned it (`RepoChanges.commit`): the commit bar. */
  group: RepoChanges | null = null;
  /** It is in a repository: History is offered. */
  tracked = false;
  /** Its history is open. */
  past = false;
  /** A Markdown file shows as a page (Preview), else in the editor (Edit); kept while the drawer is open (sketch 3v). */
  preview = true;
  /** The preview's HTML (`editor/markdown`: nothing in it runs or loads); null until drawn. */
  previewHtml: string | null = null;
  private previewSeq = 0;

  private handle: EditorHandle | null = null;
  /** CodeMirror's parent: one node for the view's life, so a render never drops it. */
  private readonly host = document.createElement("div");
  /** The text as opened or last saved. */
  private clean = "";
  /** The newest hash known on disk (a change the user already answered is not asked again). */
  private disk = "";
  private gen = 0;
  /** Bumped by every read of the group: only the latest one is applied. */
  private groupSeq = 0;
  /** Bumped by every save: a read of the file that started before it is stale. */
  private saveSeq = 0;
  /** Bumped by every follow: only the latest one's read is applied. */
  private followSeq = 0;
  /** Bumped by every connect and disconnect: a late `onPaneFiles` from an earlier connect is dropped. */
  private subscription = 0;
  /** A file change came during a save: look again after it. */
  private recheck = false;
  private leaving: ((ok: boolean) => void) | null = null;
  private unlisten: UnlistenFn | null = null;

  /**
   * Esc closes it only when it comes from inside the view, from the row of
   * its file or from nowhere (nothing focused), and only with nothing unsaved; an Esc in a terminal is the
   * agent's (it interrupts Claude Code), the search panel's is its own.
   */
  private readonly onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || e.defaultPrevented || this.hidden || document.querySelector("nsb-dialog[open], nsb-sheet[open]")) return;
    if (this.conflict || this.leave) return;
    const path = e.composedPath();
    const inView = path.includes(this);
    const onRow = path.some((n) => n instanceof HTMLElement && n.matches("button.file.on, button.outf.on"));
    // Nothing has the focus (WebKit does not focus a clicked button): not a terminal's Esc either.
    const idle = e.target === document.body || e.target === document.documentElement;
    if (!inView && !onRow && !idle) return;
    if (inView && this.handle?.searchOpen()) return;
    // With unsaved edits Esc stays the editor's (it simplifies the selection).
    if (this.dirty) return;
    // Before the Changes screen's own Esc (which goes back).
    e.preventDefault();
    this.close(true);
  };
  /** ⌘S / Ctrl+S inside the view saves. */
  private readonly onOwnKey = (e: KeyboardEvent) => {
    if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
    const key = e.key.toLowerCase();
    if (key === "e" && this.markdown()) {
      // ⌘E / Ctrl+E: Preview ⇄ Edit.
      e.preventDefault();
      this.setPreview(!this.preview);
      return;
    }
    if (key !== "s") return;
    e.preventDefault();
    if (this.canSave()) void this.save();
  };
  /** A link in the preview opens in the browser (only the web and mail are links there). */
  private readonly onPreviewClick = (e: MouseEvent) => {
    const a = e.composedPath().find((n): n is HTMLAnchorElement => n instanceof HTMLAnchorElement);
    if (!a) return;
    e.preventDefault();
    const href = a.getAttribute("href") ?? "";
    if (SAFE_LINK.test(href)) void openUrl(href).catch((err: unknown) => notifyError("Could not open the link", err, { source: "editor" }));
  };

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    ${pathStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-width: 0;
      min-height: 0;
      background: var(--bg-surface);
      border: 1px solid var(--border);
      border-right: 0;
      border-radius: var(--radius-md) 0 0 var(--radius-md);
      box-shadow: var(--shadow-2);
      position: relative;
      font-size: var(--fs-sm);
    }
    :host([hidden]) {
      display: none;
    }
    :host([cover]) {
      border-radius: 0;
    }
    nsb-splitter {
      position: absolute;
      left: -4px;
      top: 0;
      bottom: 0;
      z-index: 1;
    }
    .head {
      flex: none;
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 6px 8px 6px 14px;
      min-height: 41px;
      border-bottom: 1px solid var(--border-subtle);
      font: var(--fs-sm) var(--mono);
      color: var(--text-muted);
      min-width: 0;
    }
    .where {
      display: flex;
      align-items: baseline;
      min-width: 0;
      margin-right: auto;
      white-space: nowrap;
    }
    .where .path {
      min-width: 0;
    }
    .where .path b {
      color: var(--text);
      font-weight: 600;
    }
    .where .repo {
      flex: none;
    }
    /* Covering the panel, the path gets its own line: the name stays whole. */
    :host([cover]) .head {
      flex-wrap: wrap;
    }
    :host([cover]) .where {
      order: 9;
      flex: 1 0 100%;
    }
    .dirty {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: var(--accent);
      flex: none;
      align-self: center;
      margin-left: 8px;
    }
    .head nsb-segmented {
      --nsb-control-width: 180px;
      flex: none;
    }
    .edtool {
      flex: none;
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 8px 14px;
      border-bottom: 1px solid var(--border-subtle);
      color: var(--text-muted);
    }
    .add {
      color: var(--ok);
    }
    .del {
      color: var(--err);
    }
    .edbn {
      flex: none;
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 6px 14px;
      border-bottom: 1px solid var(--border-subtle);
      background: color-mix(in srgb, var(--warn) 8%, transparent);
      color: var(--warn);
    }
    .edbn .acts {
      display: flex;
      gap: 6px;
      margin-left: auto;
    }
    .why {
      flex: none;
      margin: 0;
      padding: 8px 14px;
      color: var(--text-muted);
      border-bottom: 1px solid var(--border-subtle);
    }
    .body {
      flex: 1;
      min-height: 0;
      display: flex;
      flex-direction: column;
      background: var(--bg-term);
    }
    .body > div {
      flex: 1;
      min-height: 0;
    }
    .body[hidden] {
      display: none;
    }
    /* Sketch 3v: the Markdown file as a page, in the app's fonts and colours. */
    .md {
      flex: 1;
      min-height: 0;
      overflow: auto;
      padding: 18px 26px;
      font: var(--fs-md)/1.6 var(--sans);
      color: var(--text);
      background: var(--bg-surface);
      overflow-wrap: anywhere;
      user-select: text;
    }
    .md:focus-visible {
      outline: 2px solid var(--accent);
      outline-offset: -2px;
    }
    .md > :first-child {
      margin-top: 0;
    }
    .md h1,
    .md h2,
    .md h3,
    .md h4,
    .md h5,
    .md h6 {
      margin: 18px 0 6px;
      font-weight: 600;
      line-height: 1.3;
    }
    .md h1 {
      font-size: var(--fs-xl);
      padding-bottom: 8px;
      border-bottom: 1px solid var(--border-subtle);
      margin-bottom: 10px;
    }
    .md h2 {
      font-size: var(--fs-lg);
    }
    .md h3 {
      font-size: var(--fs-md);
    }
    .md h4,
    .md h5,
    .md h6 {
      font-size: var(--fs-md);
    }
    .md p,
    .md ul,
    .md ol,
    .md blockquote,
    .md table,
    .md pre {
      margin: 0 0 10px;
    }
    .md ul,
    .md ol {
      padding-left: 22px;
    }
    .md li:has(> input[type="checkbox"]) {
      list-style: none;
      margin-left: -20px;
    }
    .md input[type="checkbox"] {
      margin: 0 8px 0 0;
      vertical-align: -2px;
      accent-color: var(--accent);
    }
    .md a {
      color: var(--accent-ink);
      text-decoration: underline;
      text-underline-offset: 2px;
      cursor: pointer;
    }
    .md code {
      font: var(--fs-sm) var(--mono);
      background: var(--bg-elevated);
      border-radius: var(--radius-xs);
      padding: 1px 5px;
    }
    .md pre {
      font: var(--fs-sm)/18px var(--mono);
      background: var(--bg-term);
      border: 1px solid var(--border-subtle);
      border-radius: var(--radius-sm);
      padding: 10px 12px;
      overflow: auto;
    }
    .md pre code {
      background: none;
      padding: 0;
    }
    .md blockquote {
      padding: 2px 12px;
      border-left: 3px solid var(--border);
      color: var(--text-muted);
    }
    .md table {
      border-collapse: collapse;
      font-size: var(--fs-sm);
      display: block;
      overflow: auto;
    }
    .md th,
    .md td {
      border: 1px solid var(--border-subtle);
      padding: 4px 10px;
      text-align: left;
    }
    .md th {
      background: var(--bg-elevated);
      font-weight: 600;
    }
    .md hr {
      border: 0;
      border-top: 1px solid var(--border-subtle);
      margin: 14px 0;
    }
    .md .img {
      display: block;
      padding: 14px;
      border: 1px dashed var(--border);
      border-radius: var(--radius-sm);
      color: var(--text-muted);
      font-size: var(--fs-sm);
      text-align: center;
    }
    .md .wait {
      color: var(--text-muted);
    }
    .note {
      margin: 0;
      padding: 8px 14px;
      color: var(--text-muted);
    }
    .pic {
      flex: 1;
      min-height: 0;
      overflow: auto;
      padding: 14px;
      display: flex;
      align-items: flex-start;
      justify-content: center;
      background: var(--bg-term);
    }
    .pic img {
      max-width: 100%;
    }
  `;

  constructor() {
    super();
    this.host.className = "cm-host";
  }

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey, true);
    this.addEventListener("keydown", this.onOwnKey);
    this.unlisten?.();
    this.unlisten = null;
    const token = ++this.subscription;
    void onPaneFiles((id) => {
      if (id !== this.target?.paneId || this.target.reference !== null) return;
      void this.follow();
      void this.loadGroup();
    })
      .then((un) => {
        if (this.isConnected && token === this.subscription) this.unlisten = un;
        else un();
      })
      .catch((err: unknown) => console.warn(`nanosb: the editor does not follow the file: ${toApiError(err).message}`));
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey, true);
    this.removeEventListener("keydown", this.onOwnKey);
    this.subscription++;
    this.unlisten?.();
    this.unlisten = null;
    this.handle?.destroy();
    this.handle = null;
    this.leaving?.(false);
    this.leaving = null;
    // Closed with its edits (they were saved, discarded or said to be lost).
    if (this.dirty) reportUnsaved(false);
  }

  protected willUpdate(changed: PropertyValues<this>): void {
    if (changed.has("target")) {
      const before = changed.get("target") as FileTarget | null | undefined;
      const t = this.target;
      const same = before && t && before.paneId === t.paneId && before.repo === t.repo && before.path === t.path && before.reference === t.reference;
      if (!same) void this.load();
    }
  }

  protected updated(changed: PropertyValues<this>): void {
    if (changed.has("removing") && changed.get("removing") !== undefined) this.handle?.setReadOnly(!this.editable());
    // The shell tells the core (⌘Q asks then: `quit-guard.ts`).
    if (changed.has("dirty") && (changed.get("dirty") !== undefined || this.dirty)) {
      this.dispatchEvent(new CustomEvent<boolean>("nsb-editor-dirty", { detail: this.dirty, bubbles: true, composed: true }));
    }
  }

  /** Whether it may save now. */
  private canSave(): boolean {
    return this.editable() && this.handle !== null && !this.saving;
  }

  private editable(): boolean {
    return this.opened?.editable === true && this.target?.reference === null && !this.removing;
  }

  private name(): string {
    return fileName(this.target?.path ?? "");
  }

  private setupOf(o: OpenedFile): FileSetup {
    const readOnly = !(o.editable && this.target?.reference === null && !this.removing);
    return { text: o.text ?? "", base: o.base, changes: this.changes && o.base !== null, readOnly };
  }

  /** Open the target anew (a new file: a new editor). */
  async load(): Promise<void> {
    const t = this.target;
    const gen = ++this.gen;
    this.handle?.destroy();
    this.handle = null;
    this.opened = null;
    this.error = null;
    this.dirty = false;
    this.conflict = false;
    this.agentChanged = null;
    // A save of the file before goes on, but this one's Save is free.
    this.saving = false;
    this.recheck = false;
    this.picture = null;
    this.stats = { chunks: 0, added: 0, removed: 0 };
    this.group = null;
    // An earlier branch is always one of a repository.
    this.tracked = t !== null && t.reference !== null;
    this.past = false;
    this.previewHtml = null;
    this.previewSeq++;
    if (!t) return;
    void this.loadGroup();
    try {
      // Asked for by a click: the clone is read now, also after a slow read.
      await paneLookNow(t.paneId);
      const o = await paneFileOpen(t.paneId, t.repo, t.path, t.reference);
      if (gen !== this.gen) return;
      this.opened = o;
      this.clean = o.text ?? "";
      this.disk = o.sha256;
      if (o.text === null) {
        if (PICTURE.test(t.path)) await this.loadPicture(t, gen);
        return;
      }
      await this.updateComplete;
      const handle = await createEditor(this.host, { ...this.setupOf(o), language: o.language, onChange: () => this.edited() });
      if (gen !== this.gen) {
        handle.destroy();
        return;
      }
      this.handle = handle;
      this.stats = handle.stats();
      void this.drawPreview();
    } catch (err) {
      if (gen === this.gen) this.error = errorText(err);
    }
  }

  /** The open file's repository, when the app cloned it (else no commit bar). */
  async loadGroup(): Promise<void> {
    const t = this.target;
    const seq = ++this.groupSeq;
    if (!t || t.reference !== null) {
      this.group = null;
      return;
    }
    try {
      const all = await paneRepos(t.paneId);
      if (seq !== this.groupSeq) return;
      const group = all.find((g) => g.repo === t.repo);
      this.group = group && group.commit !== null ? group : null;
      this.tracked = group?.kind === "Repository" || group?.kind === "Worktree";
    } catch (err) {
      // The bar keeps what it showed.
      console.info(`nanosb: the commit bar of ${t.path} not read: ${toApiError(err).message}`);
    }
  }

  private async loadPicture(t: FileTarget, gen: number): Promise<void> {
    try {
      const v = await paneFileView(t.paneId, t.repo, t.path, true, t.reference);
      if (gen === this.gen && v.content.type === "picture") this.picture = { mime: v.content.mime, data: v.content.data_base64 };
    } catch (err) {
      console.warn(`nanosb: could not draw ${t.path}: ${toApiError(err).message}`);
    }
  }

  private edited(): void {
    const h = this.handle;
    if (!h) return;
    this.dirty = h.text() !== this.clean;
    this.stats = h.stats();
  }

  /** Show `o`, a newer version of the open file, in place of the text (edits dropped). */
  private take(o: OpenedFile): void {
    this.opened = o;
    this.clean = o.text ?? "";
    this.disk = o.sha256;
    this.agentChanged = null;
    if (o.text === null || !this.handle) {
      void this.load();
      return;
    }
    this.handle.reset(this.setupOf(o));
    this.dirty = false;
    this.stats = this.handle.stats();
    void this.drawPreview();
  }

  /** The banner's answer: take the agent's version, or keep the edits; the focus goes back to the text. */
  private answerAgent(reload: boolean): void {
    const next = this.agentChanged;
    this.agentChanged = null;
    if (reload && next) this.take(next);
    this.handle?.focus();
  }

  /**
   * The file changed on disk (`app://pane-files`): reopen it when nothing is
   * unsaved, else the banner. A read that a save or a newer follow overtook
   * is dropped (it may hold what the file was before them).
   */
  private async follow(): Promise<void> {
    const t = this.target;
    if (!t || !this.opened) return;
    if (this.saving) {
      this.recheck = true;
      return;
    }
    const gen = this.gen;
    const seq = ++this.followSeq;
    const saves = this.saveSeq;
    let next: OpenedFile;
    try {
      next = await paneFileOpen(t.paneId, t.repo, t.path, t.reference);
    } catch (err) {
      // A live read that fails keeps what is shown.
      console.warn(`nanosb: could not read ${t.path} again: ${toApiError(err).message}`);
      return;
    }
    if (gen !== this.gen || seq !== this.followSeq || !this.opened) return;
    if (saves !== this.saveSeq) {
      // A save came between: read again once it is over.
      if (this.saving) this.recheck = true;
      else void this.follow();
      return;
    }
    if (next.sha256 === this.opened.sha256 || next.sha256 === this.disk) return;
    this.disk = next.sha256;
    if (this.dirty) this.agentChanged = next;
    else this.take(next);
  }

  /** Reopen the file and drop the edits. */
  private async reload(): Promise<void> {
    const t = this.target;
    if (!t) return;
    const gen = this.gen;
    try {
      const o = await paneFileOpen(t.paneId, t.repo, t.path, t.reference);
      if (gen === this.gen) this.take(o);
    } catch (err) {
      notifyError(`Could not reload ${this.name()}`, err, { source: "editor" });
    }
  }

  /** Save the text (`force`: whatever the file holds now); whether it was saved. */
  async save(force = false): Promise<boolean> {
    const t = this.target;
    const o = this.opened;
    const h = this.handle;
    if (!t || !o || !h || !this.editable() || this.saving) return false;
    const text = h.text();
    const gen = this.gen;
    const name = this.name();
    this.saveSeq++;
    this.saving = true;
    try {
      const saved = await paneFileSave(t.paneId, t.repo, t.path, text, o.sha256, force);
      if (gen !== this.gen) return false;
      this.opened = { ...o, text, sha256: saved.sha256 };
      this.clean = text;
      this.disk = saved.sha256;
      this.agentChanged = null;
      this.dirty = h.text() !== text;
      notify({ tone: "success", title: `Saved ${name}`, source: "editor" });
      return true;
    } catch (err) {
      const e = toApiError(err);
      if (e.code === "Conflict" && e.message.includes(CHANGED)) {
        if (gen === this.gen) this.conflict = true;
      } else notifyError(`Could not save ${name}`, err, { source: "editor" });
      return false;
    } finally {
      // Another file opened meanwhile has its own Save state.
      if (gen === this.gen) {
        this.saving = false;
        if (this.recheck) {
          this.recheck = false;
          void this.follow();
        }
      }
    }
  }

  /** Open the file with the system's app for it, or show it in the file manager (`reveal`). */
  private async openOutside(reveal: boolean): Promise<void> {
    const t = this.target;
    if (!t) return;
    try {
      await paneBranchOpen(t.paneId, t.path, reveal, t.repo);
    } catch (err) {
      notifyError(reveal ? `Could not show ${t.path}` : `Could not open ${t.path}`, err, { source: "editor" });
    }
  }

  private async onMenu(value: string): Promise<void> {
    const t = this.target;
    if (!t) return;
    if (value === "reveal") return this.openOutside(true);
    try {
      await navigator.clipboard.writeText(t.path);
      notify({ tone: "success", title: "Path copied", source: "editor" });
    } catch (err) {
      notifyError("Could not copy the path", err, { source: "editor" });
    }
  }

  private onConflict(value: string): void {
    this.conflict = false;
    if (value === "overwrite") void this.save(true);
    else if (value === "reload") void this.reload();
  }

  /** Whether it may close: nothing unsaved, or saved / discarded after asking. */
  requestClose(): Promise<boolean> {
    if (!this.dirty) return Promise.resolve(true);
    this.leaving?.(false);
    this.leave = true;
    return new Promise((resolve) => (this.leaving = resolve));
  }

  private async onLeave(value: string): Promise<void> {
    this.leave = false;
    const done = this.leaving;
    this.leaving = null;
    const answer = (["save", "discard"].includes(value) ? value : "cancel") as Leave;
    if (answer === "discard") this.discard();
    done?.(answer === "discard" ? true : answer === "save" ? await this.save() : false);
  }

  /** Drop the edits: the text as opened or last saved. */
  discard(): void {
    const o = this.opened;
    if (!o || !this.handle) return;
    this.handle.reset({ ...this.setupOf(o), text: this.clean });
    this.dirty = false;
    this.stats = this.handle.stats();
    void this.drawPreview();
  }

  /** Close (asks first with unsaved edits); `refocus`: the focus goes back to the file's row. */
  async closeAsked(refocus = true): Promise<void> {
    if (await this.requestClose()) this.close(refocus);
  }

  /** Close now. */
  close(refocus = true): void {
    this.dispatchEvent(new CustomEvent<{ refocus: boolean }>("nsb-editor-close", { detail: { refocus }, bubbles: true, composed: true }));
  }

  /** The open file is Markdown, shown as text (Preview | Edit is offered). */
  private markdown(): boolean {
    const o = this.opened;
    return o !== null && o.text !== null && isMarkdown(this.target?.path ?? "", o.language);
  }

  private previewing(): boolean {
    return this.preview && this.markdown();
  }

  /** Preview or Edit, asked for: the focus goes with it (so ⌘E / Ctrl+E switches back). */
  private setPreview(on: boolean): void {
    this.preview = on;
    if (on) void this.drawPreview();
    void this.updateComplete.then(() => {
      if (this.preview !== on) return;
      if (on) this.renderRoot.querySelector<HTMLElement>(".md")?.focus();
      else this.handle?.focus();
    });
  }

  /** Draw the preview of the text as it is now (unsaved edits included). */
  private async drawPreview(): Promise<void> {
    if (!this.previewing()) return;
    const seq = ++this.previewSeq;
    const text = this.handle?.text() ?? this.opened?.text ?? "";
    try {
      const html = await markdownHtml(text);
      if (seq === this.previewSeq) this.previewHtml = html;
    } catch (err) {
      if (seq === this.previewSeq) {
        this.preview = false;
        notifyError("Could not show the preview", err, { source: "editor" });
      }
    }
  }

  private setChanges(on: boolean): void {
    this.changes = on;
    localStorage.setItem(CHANGES_KEY, String(on));
    this.handle?.setChanges(on);
    if (this.handle) this.stats = this.handle.stats();
  }

  private setWidth(width: number, save: boolean): void {
    this.width = Math.max(FILE_VIEW_MIN, Math.min(width, this.max));
    if (save) localStorage.setItem(WIDTH_KEY, String(this.width));
    this.dispatchEvent(new CustomEvent<number>("nsb-editor-width", { detail: this.width, bubbles: true, composed: true }));
  }

  private renderHead() {
    const t = this.target;
    const o = this.opened;
    const repo = t && t.repo !== "" && t.repo !== "." ? fileName(t.repo) : "";
    const diff = o?.base !== null && o?.base !== undefined;
    const own = t?.reference === null;
    const menu = [{ value: "copy", label: "Copy path" }, ...(own ? [{ value: "reveal", label: revealLabel(isMac() ? "mac" : isWindows() ? "windows" : "linux") }] : [])];
    const nav = diff && this.changes && this.handle !== null && !this.previewing();
    return html`<div class="head">
      ${this.cover ? html`<nsb-icon-button label="Back to the sandbox panel" tip="Back" @click=${() => void this.closeAsked()}>${barIcon("back")}</nsb-icon-button>` : nothing}
      <span class="where">${shortPath(t?.path ?? "", true)}${repo ? html`<span class="repo">&nbsp;· ${repo}</span>` : nothing}${this.dirty
          ? html`<span class="dirty" title="Unsaved changes" role="img" aria-label="Unsaved changes"></span>`
          : nothing}</span>
      ${this.markdown()
        ? html`<nsb-segmented
            class="mode"
            label="Preview or edit"
            title=${`Preview or edit (${isMac() ? "⌘E" : "Ctrl+E"})`}
            .options=${[
              { value: "preview", label: "Preview" },
              { value: "edit", label: "Edit" }
            ]}
            .value=${this.preview ? "preview" : "edit"}
            @change=${(e: CustomEvent<{ value: string }>) => this.setPreview(e.detail.value === "preview")}
          ></nsb-segmented>`
        : nothing}
      ${diff
        ? html`<nsb-segmented
            label="Show"
            .options=${[
              { value: "changes", label: "Changes" },
              { value: "whole", label: "Whole file" }
            ]}
            .value=${this.changes ? "changes" : "whole"}
            @change=${(e: CustomEvent<{ value: string }>) => this.setChanges(e.detail.value === "changes")}
          ></nsb-segmented>`
        : nothing}
      ${nav
        ? html`<nsb-icon-button label="Previous change" title="Previous change" ?disabled=${this.stats.chunks === 0} @click=${() => this.handle?.go(-1)}>${barIcon("chevUp")}</nsb-icon-button>
            <nsb-icon-button label="Next change" title="Next change" ?disabled=${this.stats.chunks === 0} @click=${() => this.handle?.go(1)}>${barIcon("chev")}</nsb-icon-button>`
        : nothing}
      ${this.editable()
        ? html`<nsb-button size="sm" variant=${this.dirty ? "filled" : "outline"} ?loading=${this.saving} ?disabled=${!this.handle} @click=${() => void this.save()}>Save</nsb-button>`
        : nothing}
      ${this.tracked ? html`<nsb-icon-button label="History" @click=${() => (this.past = true)}>${barIcon("snapshot")}</nsb-icon-button>` : nothing}
      ${own ? html`<nsb-icon-button label="Open in editor" @click=${() => void this.openOutside(false)}>${barIcon("open")}</nsb-icon-button>` : nothing}
      <nsb-menu label="File actions" align="end" .items=${menu} @select=${(e: CustomEvent<{ value: string }>) => void this.onMenu(e.detail.value)}>
        <nsb-icon-button slot="trigger" label="More">${barIcon("more")}</nsb-icon-button>
      </nsb-menu>
      ${this.cover ? nothing : html`<nsb-icon-button label="Close" title="Close (Esc)" @click=${() => void this.closeAsked()}>${barIcon("x")}</nsb-icon-button>`}
    </div>`;
  }

  private renderTool() {
    if (!this.changes || !this.opened?.base || !this.handle || this.previewing()) return nothing;
    const s = this.stats;
    return html`<div class="edtool">
      <span>${s.chunks === 0 ? "No changes" : changeCount(s.chunks)}</span>
      ${s.added > 0 ? html`<span class="add">+${s.added}</span>` : nothing}
      ${s.removed > 0 ? html`<span class="del">−${s.removed}</span>` : nothing}
    </div>`;
  }

  private renderBanner() {
    if (!this.agentChanged) return nothing;
    return html`<div class="edbn" role="status">
      ${barIcon("info")}<span>Changed by the agent</span>
      <span class="acts">
        <nsb-button size="sm" @click=${() => this.answerAgent(true)}>Reload</nsb-button>
        <nsb-button size="sm" @click=${() => this.answerAgent(false)}>Keep mine</nsb-button>
      </span>
    </div>`;
  }

  private renderContent() {
    if (this.error) return html`<p class="note" role="alert">${this.error}</p>`;
    const o = this.opened;
    if (!o) return html`<p class="note" role="status">Reading the file…</p>`;
    // A file of an earlier branch is read-only whatever the core says; so is one of a sandbox being removed.
    const why = this.target?.reference !== null ? (o.why ?? "It is on an earlier branch.") : this.removing && o.editable ? BEING_REMOVED : o.why;
    if (o.text === null) {
      return this.picture
        ? html`<div class="pic"><img alt=${o.path} src=${`data:${this.picture.mime};base64,${this.picture.data}`} /></div>`
        : html`<p class="note">${why ?? "It can't be shown as text."}</p>`;
    }
    // The editor stays (hidden) under the preview: its edits and undo are kept.
    const preview = this.previewing();
    return html`${why && !this.editable() ? html`<p class="why">${why}</p>` : nothing}
      ${preview
        ? html`<div class="md" role="document" tabindex="0" aria-label=${`Preview of ${this.name()}`} @click=${this.onPreviewClick}>
            ${this.previewHtml === null ? html`<p class="wait">Drawing the preview…</p>` : unsafeHTML(this.previewHtml)}
          </div>`
        : nothing}
      <div class="body" ?hidden=${preview}>${this.host}</div>`;
  }

  private renderCommit() {
    const t = this.target;
    if (!t || !this.group?.commit) return nothing;
    return html`<nsb-commit-bar .paneId=${t.paneId} .group=${this.group} .path=${t.path} ?dirty=${this.dirty} @nsb-committed=${() => void this.loadGroup()}></nsb-commit-bar>`;
  }

  private renderDialogs() {
    const name = this.name();
    return html`<nsb-file-history .target=${this.target} .open=${this.past} @nsb-close=${() => (this.past = false)}></nsb-file-history>
      <nsb-dialog
        class="conflict"
        heading=${`${name} changed since you opened it`}
        .open=${live(this.conflict)}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.onConflict(e.detail.value)}
      >
        The agent saved a newer version. Reload to see it and drop your edits, or overwrite it with yours.
        <nsb-button slot="actions" data-close="reload">Reload</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="overwrite">Overwrite</nsb-button>
      </nsb-dialog>
      <nsb-dialog
        class="leave"
        heading=${`Save the changes to ${name}?`}
        .open=${live(this.leave)}
        @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && void this.onLeave(e.detail.value)}
      >
        Your edits are lost if you don't save them.
        <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
        <nsb-button slot="actions" variant="danger" data-close="discard">Discard</nsb-button>
        <nsb-button slot="actions" variant="filled" data-close="save">Save</nsb-button>
      </nsb-dialog>`;
  }

  render() {
    return html`${this.cover
        ? nothing
        : html`<nsb-splitter
            reverse
            label="Resize the editor"
            title="Drag to resize"
            .value=${this.width}
            .min=${FILE_VIEW_MIN}
            .max=${Math.max(FILE_VIEW_MIN, this.max)}
            @input=${(e: CustomEvent<NumberDetail>) => this.setWidth(e.detail.value, false)}
            @change=${(e: CustomEvent<NumberDetail>) => this.setWidth(e.detail.value, true)}
          ></nsb-splitter>`}
      ${this.renderHead()} ${this.renderBanner()} ${this.renderTool()} ${this.renderContent()} ${this.renderCommit()} ${this.renderDialogs()}`;
  }
}

customElements.define("nsb-editor-view", NsbEditorView);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-editor-view": NsbEditorView;
  }
}
