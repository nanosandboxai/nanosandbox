import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { paneFileCommit, paneFileHistory } from "../ipc/history";
import type { FileCommit } from "../ipc/bindings/FileCommit";
import type { FileContent } from "../ipc/bindings/FileContent";
import type { FileHistory } from "../ipc/bindings/FileHistory";
import type { ViewLine } from "../ipc/bindings/ViewLine";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { barIcon, barIconStyles } from "./icons";
import { ago } from "./nsb-branch-changes";
import type { FileTarget } from "./nsb-editor-view";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/sheet";

/** The most lines of a commit that are drawn. */
export const MAX_DRAWN = 2000;

/**
 * The history of the editor's file, in a sheet: the last commits that
 * touched it (`pane_file_history`), newest first; a click shows what that
 * commit did to it (`pane_file_commit`), Back lists them again. Read when
 * `open` is set. Fires `nsb-close`.
 */
export class NsbFileHistory extends LitElement {
  static properties = {
    open: { type: Boolean },
    target: { attribute: false },
    history: { state: true },
    shown: { state: true },
    change: { state: true },
    error: { state: true }
  };

  open = false;
  target: FileTarget | null = null;
  history: FileHistory | null = null;
  /** The commit whose change is shown. */
  shown: FileCommit | null = null;
  change: FileContent | null = null;
  error: string | null = null;
  /** Bumped by every read: only the latest one is applied. */
  private seq = 0;

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    nsb-sheet {
      --sheet-width: 640px;
    }
    ul {
      list-style: none;
      margin: 0;
      padding: 0;
    }
    button.commit {
      display: grid;
      gap: 2px;
      width: 100%;
      padding: 8px 10px;
      border: 0;
      border-radius: var(--radius-sm);
      background: transparent;
      color: var(--text);
      font: var(--fs-sm) var(--sans);
      text-align: left;
      cursor: pointer;
    }
    button.commit:hover {
      background: rgba(var(--text-rgb), 0.06);
    }
    button.commit:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: -2px;
    }
    .title {
      overflow-wrap: anywhere;
    }
    .meta,
    .note {
      color: var(--text-muted);
      font-size: var(--fs-xs);
    }
    .note {
      margin: 0;
      padding: 8px 10px;
      font-size: var(--fs-sm);
    }
    .one {
      display: flex;
      align-items: center;
      gap: 8px;
      margin-bottom: 10px;
    }
    .diff {
      overflow: auto;
      border: 1px solid var(--border-subtle);
      border-radius: var(--radius-sm);
      background: var(--bg-term);
      font: var(--fs-xs)/18px var(--mono);
      user-select: text;
    }
    .lines {
      width: max-content;
      min-width: 100%;
    }
    .line {
      display: grid;
      grid-template-columns: 5ch 5ch 2ch auto;
      padding-right: 10px;
      white-space: pre;
      tab-size: 4;
    }
    .line .n {
      padding-right: 1ch;
      color: var(--text-muted);
      text-align: right;
      user-select: none;
    }
    .line .s {
      text-align: center;
    }
    .line.add {
      background: color-mix(in srgb, var(--ok) 12%, transparent);
    }
    .line.del {
      background: color-mix(in srgb, var(--err) 12%, transparent);
    }
    .gap {
      padding: 0 10px;
      color: var(--text-muted);
      border-block: 1px solid var(--border-subtle);
    }
  `;

  protected willUpdate(changed: PropertyValues<this>): void {
    if (changed.has("open") && this.open) void this.load();
  }

  private async load(): Promise<void> {
    const t = this.target;
    const seq = ++this.seq;
    this.history = null;
    this.shown = null;
    this.change = null;
    this.error = null;
    if (!t) return;
    try {
      const history = await paneFileHistory(t.paneId, t.repo, t.path, t.reference);
      if (seq === this.seq) this.history = history;
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
  }

  private async show(commit: FileCommit): Promise<void> {
    const t = this.target;
    if (!t) return;
    const seq = ++this.seq;
    this.shown = commit;
    this.change = null;
    this.error = null;
    void this.focusOn(".back");
    try {
      const change = await paneFileCommit(t.paneId, t.repo, t.path, commit.id, t.reference);
      if (seq === this.seq) this.change = change;
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
  }

  private back(): void {
    const id = this.shown?.id;
    this.seq++;
    this.shown = null;
    this.change = null;
    this.error = null;
    void this.focusOn(`[data-id="${id}"]`);
  }

  /** The list and one commit replace each other: the focus goes with them. */
  private async focusOn(selector: string): Promise<void> {
    await this.updateComplete;
    this.renderRoot.querySelector<HTMLElement>(selector)?.focus();
  }

  private meta(c: FileCommit): string {
    return `${c.id.slice(0, 7)} · ${c.author} · ${ago(c.at_ms, Date.now())}`;
  }

  private renderList() {
    if (!this.history) return html`<p class="note" role="status">Reading the history…</p>`;
    const { commits, more } = this.history;
    if (commits.length === 0) return html`<p class="note">No commit has this file yet.</p>`;
    return html`<ul>
        ${commits.map(
          (c) =>
            html`<li>
              <button class="commit" data-id=${c.id} @click=${() => void this.show(c)}>
                <span class="title">${c.title || "No message"}</span>
                <span class="meta" title=${new Date(c.at_ms).toLocaleString()}>${this.meta(c)}</span>
              </button>
            </li>`
        )}
      </ul>
      ${more ? html`<p class="note">These are the last ${commits.length} commits.</p>` : nothing}`;
  }

  private renderLine(l: ViewLine) {
    if (l.kind === "@") return html`<div class="gap" aria-label="Lines left out"></div>`;
    const kind = l.kind === "+" ? "add" : l.kind === "-" ? "del" : "";
    return html`<div class="line ${kind}"><span class="n">${l.old ?? ""}</span><span class="n">${l.new ?? ""}</span><span class="s">${l.kind === "-" ? "−" : l.kind}</span><span>${l.text}</span></div>`;
  }

  private renderChange() {
    const c = this.change;
    if (!c) return html`<p class="note" role="status">Reading the commit…</p>`;
    if (c.type === "binary" || c.type === "picture") return html`<p class="note">It is not text, so its changes can't be shown.</p>`;
    if (c.type === "nothing") return html`<p class="note">${c.why}</p>`;
    if (c.lines.length === 0) return html`<p class="note">Its lines did not change here.</p>`;
    const cut = c.cut || c.lines.length > MAX_DRAWN;
    return html`<div class="diff" tabindex="0" role="region" aria-label="What this commit changed">
        <div class="lines">${c.lines.slice(0, MAX_DRAWN).map((l) => this.renderLine(l))}</div>
      </div>
      ${cut ? html`<p class="note">It is long: only its first lines are shown.</p>` : nothing}`;
  }

  render() {
    const c = this.shown;
    const name = this.target?.path.split("/").pop() ?? "";
    return html`<nsb-sheet
      heading=${`History of ${name}`}
      .open=${this.open}
      @close=${(e: Event) => e.target === e.currentTarget && this.dispatchEvent(new CustomEvent("nsb-close"))}
    >
      ${c
        ? html`<div class="one">
            <nsb-icon-button class="back" label="Back to the history" tip="Back" @click=${() => this.back()}>${barIcon("back")}</nsb-icon-button>
            <div>
              <div class="title">${c.title || "No message"}</div>
              <div class="meta">${this.meta(c)}</div>
            </div>
          </div>`
        : nothing}
      ${this.error ? html`<p class="note" role="alert">${this.error}</p>` : c ? this.renderChange() : this.renderList()}
    </nsb-sheet>`;
  }
}

customElements.define("nsb-file-history", NsbFileHistory);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-file-history": NsbFileHistory;
  }
}
