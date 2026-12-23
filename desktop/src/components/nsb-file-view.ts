import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onPaneFiles, paneLookNow, toApiError } from "../ipc/client";
import { paneBranchOpen, paneFileView } from "../ipc/branch";
import type { FileView } from "../ipc/bindings/FileView";
import type { ViewLine } from "../ipc/bindings/ViewLine";
import { counts, statusName } from "../changed-files";
import { barIcon, barIconStyles } from "./icons";
import { boxSizing } from "../styles/shared";
import { shortPath } from "../path-parts";
import { pathStyles } from "./path.styles";
import type { NumberDetail } from "@nanosandbox/ui/slider";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/splitter";

/** What the file view shows: a file of a group of the panel, or of an earlier branch. */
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
const WHOLE_KEY = "fileView.whole";
/** Lines drawn in one block; a block out of sight is laid out only when it comes near. */
const BLOCK = 400;

/** The saved width, or the default. */
export function savedWidth(store: Pick<Storage, "getItem"> = localStorage): number {
  const n = Number(store.getItem(WIDTH_KEY));
  return Number.isFinite(n) && n >= FILE_VIEW_MIN ? n : FILE_VIEW_DEFAULT;
}

/** Whole file, unless *Changes only* was chosen. */
export function savedWhole(store: Pick<Storage, "getItem"> = localStorage): boolean {
  return store.getItem(WHOLE_KEY) !== "false";
}

/** Where the changes start: the indexes of the first line of each run of added or removed lines. */
export function changeStarts(lines: ViewLine[]): number[] {
  const out: number[] = [];
  lines.forEach((l, i) => {
    const changed = l.kind === "+" || l.kind === "-";
    const before = i > 0 && (lines[i - 1].kind === "+" || lines[i - 1].kind === "-");
    if (changed && !before) out.push(i);
  });
  return out;
}

/** How many lines are left out at the gap `at` (null: not known). */
export function skipped(lines: ViewLine[], at: number): number | null {
  const before = lines.slice(0, at).reverse().find((l) => l.new !== null)?.new ?? null;
  const after = lines.slice(at + 1).find((l) => l.new !== null)?.new ?? null;
  return before !== null && after !== null ? Math.max(0, after - before - 1) : null;
}

/** Where Previous / Next stand: "Change 2 of 5", the last one said so. */
export function changeText(at: number, of: number): string {
  if (at < 0) return `${of} ${of === 1 ? "change" : "changes"}`;
  return at === of - 1 ? `Change ${at + 1} of ${of}, the last` : `Change ${at + 1} of ${of}`;
}

/** A size in words. */
export function sizeText(n: number | null): string {
  if (n === null) return "";
  if (n < 1024) return `${n} bytes`;
  if (n < 1 << 20) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1 << 20)).toFixed(1)} MB`;
}

/**
 * A changed file beside the sandbox panel (sketch 3q): the whole file or its
 * changes (`pane_file_view`), added lines green and removed ones red where
 * they were, old and new line numbers. Head: status, path, +/−, previous and
 * next change, Open in editor, More (Copy path, Show in Finder), Close
 * (`nsb-file-close`, also Esc). Its left edge drags (`FILE_VIEW_MIN` to
 * `max`); width and *Whole file* / *Changes only* are remembered. `cover`:
 * the window is too narrow for both, so it covers the panel and has a back
 * arrow. It follows the file live (`app://pane-files`) and keeps its place.
 * A picture is drawn from its bytes as an image; nothing else as markup.
 */
export class NsbFileView extends LitElement {
  static properties = {
    target: { attribute: false },
    max: { type: Number },
    cover: { type: Boolean, reflect: true },
    width: { state: true },
    whole: { state: true },
    view: { state: true },
    error: { state: true },
    at: { state: true }
  };

  target: FileTarget | null = null;
  /** The most it may be wide (the terminal's width). */
  max = 2000;
  cover = false;
  width = savedWidth();
  whole = savedWhole();
  view: FileView | null = null;
  error: string | null = null;
  /** The change shown last by Previous / Next. */
  at = -1;
  private gen = 0;
  private unlisten: UnlistenFn | null = null;
  /**
   * Esc closes it only when it comes from inside the view or from the row of
   * its file: an Esc in a terminal is the agent's (it interrupts Claude Code).
   */
  private readonly onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || e.defaultPrevented || document.querySelector("nsb-dialog[open], nsb-sheet[open]")) return;
    const path = e.composedPath();
    const inView = path.includes(this);
    const onRow = path.some((n) => n instanceof HTMLElement && n.matches("button.file.on, button.outf.on"));
    if (!inView && !onRow) return;
    e.preventDefault();
    this.close(true);
  };
  /** Alt+↓ / Alt+↑ inside the view: the next / previous change. */
  private readonly onOwnKey = (e: KeyboardEvent) => {
    if (!e.altKey || (e.key !== "ArrowDown" && e.key !== "ArrowUp")) return;
    e.preventDefault();
    this.go(e.key === "ArrowDown" ? 1 : -1);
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
      border-left: 1px solid var(--border-subtle);
      box-shadow: var(--shadow-2);
      position: relative;
      font-size: 12px;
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
      gap: 6px;
      padding: 8px 8px 8px 14px;
      border-bottom: 1px solid var(--border-subtle);
      font: 12px var(--mono);
      color: var(--text-muted);
      min-width: 0;
    }
    .head .st {
      font-weight: 600;
    }
    .st.M,
    .st.R {
      color: var(--warn);
    }
    .st.A,
    .st.Q {
      color: var(--ok);
    }
    .st.D {
      color: var(--err);
    }
    .head .path {
      flex: 0 1 auto;
    }
    /* Covering the panel, the path gets its own line: the name stays whole. */
    :host([cover]) .head {
      flex-wrap: wrap;
    }
    :host([cover]) .head .path {
      order: 9;
      flex: 1 0 100%;
    }
    .head .path b {
      color: var(--text);
      font-weight: 600;
    }
    .head .r {
      margin-right: auto;
      white-space: nowrap;
    }
    .add {
      color: var(--ok);
    }
    .del {
      color: var(--err);
    }
    .bar {
      flex: none;
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      gap: 6px 10px;
      padding: 8px 14px;
      color: var(--text-muted);
    }
    .bar nsb-segmented {
      --nsb-control-width: 220px;
    }
    .bar span {
      white-space: nowrap;
    }
    .live {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
    .note {
      margin: 0;
      padding: 8px 14px;
      color: var(--text-muted);
    }
    .note.warn {
      color: var(--warn);
    }
    .code {
      flex: 1;
      min-height: 0;
      overflow: auto;
      font: 12px/18px var(--mono);
      background: var(--bg-term);
      color: var(--text-subtle);
    }
    .rows {
      width: max-content;
      min-width: 100%;
    }
    .block {
      content-visibility: auto;
    }
    .l {
      display: grid;
      grid-template-columns: 44px 44px 16px max-content;
      white-space: pre;
    }
    .l i {
      font-style: normal;
      text-align: right;
      padding-right: 8px;
      color: var(--text-muted);
      opacity: 0.7;
      user-select: none;
    }
    .l b {
      font-weight: 400;
      user-select: none;
    }
    .l.p {
      background: rgba(var(--ok-rgb), 0.12);
      color: var(--text);
    }
    .l.p b {
      color: var(--ok);
    }
    .l.m {
      background: rgba(var(--err-rgb), 0.12);
      color: var(--text);
    }
    .l.m b {
      color: var(--err);
    }
    .l.gap {
      color: var(--text-muted);
      background: rgba(var(--accent-rgb), 0.05);
      border: 0;
      width: 100%;
      font: inherit;
      text-align: left;
      cursor: pointer;
      padding: 0;
    }
    .l.gap:hover,
    .l.gap:focus-visible {
      background: rgba(var(--accent-rgb), 0.1);
      outline: none;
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
      image-rendering: auto;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    // Before the Changes screen's own Esc (which goes back).
    window.addEventListener("keydown", this.onKey, true);
    this.addEventListener("keydown", this.onOwnKey);
    void onPaneFiles((id) => {
      if (id === this.target?.paneId && this.target.reference === null) void this.load(true);
    })
      .then((un) => {
        if (this.isConnected) this.unlisten = un;
        else un();
      })
      .catch((err: unknown) => console.warn(`nanosb: the file view does not follow the file: ${toApiError(err).message}`));
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey, true);
    this.removeEventListener("keydown", this.onOwnKey);
    this.unlisten?.();
    this.unlisten = null;
  }

  protected willUpdate(changed: PropertyValues<this>): void {
    if (changed.has("target")) {
      const before = changed.get("target") as FileTarget | null | undefined;
      const same = before && this.target && before.paneId === this.target.paneId && before.repo === this.target.repo && before.path === this.target.path && before.reference === this.target.reference;
      if (!same) void this.load(false);
    }
  }

  /** Read the file; `keep` keeps where it was scrolled (a live change). */
  async load(keep: boolean): Promise<void> {
    const t = this.target;
    const gen = ++this.gen;
    if (!t) return;
    const code = this.renderRoot.querySelector<HTMLElement>(".code");
    const top = keep ? (code?.scrollTop ?? 0) : 0;
    if (!keep) {
      this.view = null;
      this.error = null;
      this.at = -1;
    }
    try {
      // Asked for by a click: the clone is read now, also after a slow read.
      if (!keep) await paneLookNow(t.paneId);
      const view = await paneFileView(t.paneId, t.repo, t.path, this.whole, t.reference);
      if (gen !== this.gen) return;
      this.view = view;
      this.error = null;
      await this.updateComplete;
      const now = this.renderRoot.querySelector<HTMLElement>(".code");
      // A file just opened shows its first change; a live read keeps its place.
      if (!keep) this.go(1);
      else if (now) now.scrollTop = top;
    } catch (err) {
      if (gen !== this.gen) return;
      // A live read that fails keeps what is shown.
      if (!keep || !this.view) this.error = errorText(err);
    }
  }

  /** Close; `refocus`: the focus goes back to the file's row. */
  close(refocus = true): void {
    this.dispatchEvent(new CustomEvent<{ refocus: boolean }>("nsb-file-close", { detail: { refocus }, bubbles: true, composed: true }));
  }

  private setWhole(whole: boolean): void {
    this.whole = whole;
    localStorage.setItem(WHOLE_KEY, String(whole));
    void this.load(false);
  }

  private setWidth(width: number, save: boolean): void {
    this.width = Math.max(FILE_VIEW_MIN, Math.min(width, this.max));
    if (save) localStorage.setItem(WIDTH_KEY, String(this.width));
    this.dispatchEvent(new CustomEvent<number>("nsb-file-width", { detail: this.width, bubbles: true, composed: true }));
  }

  private lines(): ViewLine[] {
    const c = this.view?.content;
    return c?.type === "text" ? c.lines : [];
  }

  /** Scroll to the previous (`-1`) or next (`1`) change. */
  go(step: 1 | -1): void {
    const starts = changeStarts(this.lines());
    if (starts.length === 0) return;
    const next = this.at < 0 ? (step === 1 ? 0 : starts.length - 1) : Math.max(0, Math.min(starts.length - 1, this.at + step));
    this.at = next;
    const row = this.renderRoot.querySelector<HTMLElement>(`[data-line="${starts[next]}"]`);
    row?.scrollIntoView({ block: "center" });
  }

  private async open(reveal: boolean): Promise<void> {
    const t = this.target;
    if (!t) return;
    try {
      await paneBranchOpen(t.paneId, t.path, reveal, t.repo);
    } catch (err) {
      notifyError(reveal ? `Could not show ${t.path}` : `Could not open ${t.path}`, err, { source: "file-view" });
    }
  }

  private async onMenu(value: string): Promise<void> {
    const t = this.target;
    if (!t) return;
    if (value === "reveal") return this.open(true);
    try {
      await navigator.clipboard.writeText(t.path);
      notify({ tone: "success", title: "Path copied", source: "file-view" });
    } catch (err) {
      notifyError("Could not copy the path", err, { source: "file-view" });
    }
  }

  private renderHead() {
    const t = this.target;
    const v = this.view;
    const path = t?.path ?? "";
    const { add, del } = v ? counts(v) : { add: null, del: null };
    const status = v?.status ?? "";
    const own = t?.reference === null && status !== "D";
    const menu = [{ value: "copy", label: "Copy path" }, ...(own ? [{ value: "reveal", label: "Show in Finder" }] : [])];
    return html`<div class="head">
      ${this.cover ? html`<nsb-icon-button label="Back to the sandbox panel" title="Back to the sandbox panel (Esc)" @click=${() => this.close()}>${barIcon("back")}</nsb-icon-button>` : nothing}
      ${status ? html`<span class="st ${status === "?" ? "Q" : status}" title=${statusName(status)} aria-label=${statusName(status)}>${status}</span>` : nothing}
      ${shortPath(path, true)}
      <span class="r">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span>
      <nsb-icon-button label="Previous change" title="Previous change" ?disabled=${this.lines().length === 0} @click=${() => this.go(-1)}>${barIcon("chevUp")}</nsb-icon-button>
      <nsb-icon-button label="Next change" title="Next change" ?disabled=${this.lines().length === 0} @click=${() => this.go(1)}>${barIcon("chev")}</nsb-icon-button>
      ${own ? html`<nsb-icon-button label="Open in editor" title="Open in editor" @click=${() => void this.open(false)}>${barIcon("open")}</nsb-icon-button>` : nothing}
      <nsb-menu label="File actions" align="end" .items=${menu} @select=${(e: CustomEvent<{ value: string }>) => void this.onMenu(e.detail.value)}>
        <nsb-icon-button slot="trigger" label="More" title="More: Copy path, Show in Finder">${barIcon("more")}</nsb-icon-button>
      </nsb-menu>
      ${this.cover ? nothing : html`<nsb-icon-button label="Close" title="Close (Esc)" @click=${() => this.close()}>${barIcon("x")}</nsb-icon-button>`}
    </div>`;
  }

  private renderBar() {
    const c = this.view?.content;
    const text = c?.type === "text";
    const n = text ? c.lines.filter((l) => l.kind !== "@").length : 0;
    const starts = text ? changeStarts(c.lines) : [];
    return html`<div class="bar">
      <nsb-segmented
        label="Show"
        .options=${[
          { value: "whole", label: "Whole file" },
          { value: "changes", label: "Changes only" }
        ]}
        .value=${this.whole ? "whole" : "changes"}
        @change=${(e: CustomEvent<{ value: string }>) => this.setWhole(e.detail.value === "whole")}
      ></nsb-segmented>
      ${text ? html`<span>${n} ${n === 1 ? "line" : "lines"}</span>` : nothing}
      ${starts.length > 0 ? html`<span class="at" title="Next and previous change: Alt+↓ and Alt+↑">${changeText(this.at, starts.length)}</span>` : nothing}
    </div>
    <p class="live" role="status" aria-live="polite">${this.view ? `${this.view.path}, ${starts.length} ${starts.length === 1 ? "change" : "changes"}` : ""}</p>`;
  }

  private renderText(lines: ViewLine[]) {
    const blocks: ViewLine[][] = [];
    for (let i = 0; i < lines.length; i += BLOCK) blocks.push(lines.slice(i, i + BLOCK));
    return html`<div class="code" role="region" aria-label="Lines of ${this.target?.path ?? "the file"}" tabindex="0"><div class="rows">
      ${blocks.map(
        (b, n) => html`<div class="block" style="contain-intrinsic-size: auto ${b.length * 18}px">
          ${b.map((l, i) =>
            l.kind === "@"
              ? this.renderGap(lines, n * BLOCK + i)
              : html`<div class="l ${l.kind === "+" ? "p" : l.kind === "-" ? "m" : ""}" data-line=${n * BLOCK + i}>
                  <i>${l.old ?? ""}</i><i>${l.new ?? ""}</i><b>${l.kind === " " ? "" : l.kind === "-" ? "−" : "+"}</b><span>${l.text}</span>
                </div>`
          )}
        </div>`
      )}
    </div></div>`;
  }

  /** The lines left out between two changes: named, and a click shows the whole file. */
  private renderGap(lines: ViewLine[], at: number) {
    const left = skipped(lines, at);
    const label = left === null ? "Lines left out: show the whole file" : `${left} ${left === 1 ? "line" : "lines"} left out: show the whole file`;
    return html`<button class="l gap" aria-label=${label} title=${label} @click=${() => this.setWhole(true)}><i></i><i></i><b></b><span>${barIcon("more")}</span></button>`;
  }

  private renderContent() {
    if (this.error) return html`<p class="note" role="alert">${this.error}</p>`;
    const v = this.view;
    if (!v) return html`<p class="note" role="status">Reading the file…</p>`;
    const note = v.note ? html`<p class="note">${v.note}</p>` : nothing;
    const c = v.content;
    switch (c.type) {
      case "text":
        return html`${note}
          ${c.too_large ? html`<p class="note warn">The file is too large to show whole: its changes only.</p>` : nothing}
          ${c.cut ? html`<p class="note warn">Only the first ${c.lines.length} lines are shown.</p>` : nothing}
          ${c.lines.length === 0 ? html`<p class="note">No line changes.</p>` : this.renderText(c.lines)}`;
      case "picture":
        return html`${note}<div class="pic"><img alt=${v.path} src=${`data:${c.mime};base64,${c.data_base64}`} /></div>`;
      case "binary":
        return html`${note}<p class="note">${c.what}${c.size !== null ? `, ${sizeText(c.size)}` : ""}: it can't be shown as text.</p>`;
      case "nothing":
        return html`${note}<p class="note">${c.why}</p>`;
    }
  }

  render() {
    return html`${this.cover
        ? nothing
        : html`<nsb-splitter
            reverse
            label="Resize the file view"
            title="Drag to resize"
            .value=${this.width}
            .min=${FILE_VIEW_MIN}
            .max=${Math.max(FILE_VIEW_MIN, this.max)}
            @input=${(e: CustomEvent<NumberDetail>) => this.setWidth(e.detail.value, false)}
            @change=${(e: CustomEvent<NumberDetail>) => this.setWidth(e.detail.value, true)}
          ></nsb-splitter>`}
      ${this.renderHead()} ${this.renderBar()} ${this.renderContent()}`;
  }
}

customElements.define("nsb-file-view", NsbFileView);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-file-view": NsbFileView;
  }
}
