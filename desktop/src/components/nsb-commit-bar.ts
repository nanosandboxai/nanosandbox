import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { notifyError } from "../errors";
import { paneCommit } from "../ipc/edit";
import type { RepoChanges } from "../ipc/bindings/RepoChanges";
import type { CommitFile } from "../ipc/bindings/CommitFile";
import { boxSizing } from "../styles/shared";
import { shareControl, shareStyles } from "./share-control";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/text-field";

/** Why Commit is off when nothing is ticked, or there is no message (the core says the same). */
export const TICK_FILES = "Tick the files to commit.";
export const WRITE_MESSAGE = "Write a commit message.";
/** Why Commit is off while the open file has unsaved edits and is ticked. */
export const SAVE_FIRST = "Save first: this file has unsaved edits.";

/** "1 file", "2 files". */
export function fileCount(n: number): string {
  return `${n} ${n === 1 ? "file" : "files"}`;
}

/** Why Commit is off now, or `null`. */
export function commitOff(o: { off: string | null; ticked: number; message: string; dirtyTicked: boolean }): string | null {
  if (o.off) return o.off;
  if (o.ticked === 0) return TICK_FILES;
  if (o.message.trim() === "") return WRITE_MESSAGE;
  if (o.dirtyTicked) return SAVE_FIRST;
  return null;
}

/** Detail of `nsb-share`: the split button of `repo` (`create`, or a `prMenu` value). */
export interface ShareDetail {
  repo: string;
  value: string;
}

/**
 * The editor's commit bar (sketch 3t `.cbar`), for a repository the app
 * cloned (`RepoChanges.commit`): its files with changes that are not
 * committed as a checklist (the open file ticked; a staged rename one row,
 * "old → new"), the message, Commit
 * (`pane_commit`, off with a reason: nothing ticked, no message, the open
 * file unsaved, a merge under way), then the row's Create PR split button
 * (`nsb-share`, which the panel acts on). After a commit, or a failed one,
 * `nsb-committed` asks the view to read the group again.
 */
export class NsbCommitBar extends LitElement {
  static properties = {
    paneId: { type: Number },
    group: { attribute: false },
    path: {},
    dirty: { type: Boolean },
    ticked: { state: true },
    message: { state: true },
    committing: { state: true }
  };

  paneId = 0;
  group: RepoChanges | null = null;
  /** The open file. */
  path = "";
  /** The open file has unsaved edits. */
  dirty = false;
  ticked: ReadonlySet<string> = new Set();
  message = "";
  committing = false;
  /** The repository and file the ticks were first set for. */
  private seeded = "";

  static styles = css`
    ${boxSizing}
    ${shareStyles}
    :host {
      flex: none;
      display: flex;
      flex-direction: column;
      gap: 8px;
      padding: 10px 14px;
      border-top: 1px solid var(--border-subtle);
      background: var(--bg-header);
    }
    .fl {
      display: flex;
      flex-direction: column;
      gap: 2px;
      max-height: 132px;
      overflow: auto;
      font: 12px var(--mono);
    }
    .it {
      display: flex;
      align-items: center;
      gap: 8px;
      min-width: 0;
      color: var(--text-subtle);
    }
    .it nsb-checkbox {
      min-width: 0;
      font: 12px var(--mono);
    }
    .it .p {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .it .r {
      margin-left: auto;
      flex: none;
      font-size: 11.5px;
    }
    .add {
      color: var(--ok);
    }
    .del {
      color: var(--err);
    }
    .none,
    .why {
      margin: 0;
      font-size: 11.5px;
      color: var(--text-muted);
    }
    nsb-text-field {
      --nsb-control-width: 100%;
    }
    .row2 {
      display: flex;
      align-items: center;
      gap: 8px;
    }
    .row2 .share {
      margin-left: auto;
    }
  `;

  protected willUpdate(changed: PropertyValues<this>): void {
    if (!changed.has("group") && !changed.has("path")) return;
    const paths = (this.group?.commit?.files ?? []).map((f) => f.path);
    const key = `${this.group?.repo ?? ""}\u0000${this.path}`;
    // The ticks that are still uncommitted stay; a new file opened is ticked.
    const kept = new Set([...this.ticked].filter((p) => paths.includes(p)));
    if (key !== this.seeded) {
      this.seeded = key;
      if (paths.includes(this.path)) kept.add(this.path);
    }
    this.ticked = kept;
  }

  private tick(path: string, on: boolean): void {
    const next = new Set(this.ticked);
    if (on) next.add(path);
    else next.delete(path);
    this.ticked = next;
  }

  private off(): string | null {
    return commitOff({
      off: this.group?.commit?.off ?? null,
      ticked: this.ticked.size,
      message: this.message,
      dirtyTicked: this.dirty && this.ticked.has(this.path)
    });
  }

  /** Commit the ticked files. */
  async commit(): Promise<void> {
    const g = this.group;
    if (!g || this.committing || this.off() !== null) return;
    // A rename's row is its new path; the core commits where it was with it.
    const paths = (g.commit?.files ?? []).map((f) => f.path).filter((p) => this.ticked.has(p));
    this.committing = true;
    try {
      await paneCommit(this.paneId, g.repo, paths, this.message);
      notify({ tone: "success", title: `Committed ${fileCount(paths.length)} to ${g.branch}`, source: "editor" });
      this.message = "";
      this.ticked = new Set();
    } catch (err) {
      notifyError("Could not commit", err, { source: "editor" });
    } finally {
      this.committing = false;
      this.dispatchEvent(new CustomEvent("nsb-committed", { bubbles: true, composed: true }));
    }
  }

  private share(value: string): void {
    const repo = this.group?.repo;
    if (repo === undefined) return;
    this.dispatchEvent(new CustomEvent<ShareDetail>("nsb-share", { detail: { repo, value }, bubbles: true, composed: true }));
  }

  /** One row; a staged rename is one row, "old → new", with one tick. */
  private renderFile(file: CommitFile) {
    const path = file.path;
    const f = this.group?.files.find((x) => x.path === path);
    const add = f?.added ? html`<span class="add">+${f.added}</span>` : nothing;
    const del = f?.removed ? html`<span class="del">−${f.removed}</span>` : nothing;
    const shown = file.from === null ? path : `${file.from} → ${path}`;
    return html`<div class="it">
      <nsb-checkbox .checked=${live(this.ticked.has(path))} label=${shown} title=${shown} @change=${(e: CustomEvent<{ checked: boolean }>) => this.tick(path, e.detail.checked)}
        ><span class="p">${shown}</span></nsb-checkbox
      >
      <span class="r">${add} ${del}</span>
    </div>`;
  }

  render() {
    const g = this.group;
    if (!g?.commit) return nothing;
    const files = g.commit.files;
    const off = this.off();
    // The reasons a tick or a word mends are the button's title; the others are said.
    const said = off === SAVE_FIRST || (off !== null && off === g.commit.off);
    return html`${files.length > 0
        ? html`<div class="fl" role="group" aria-label="Files to commit">${files.map((f) => this.renderFile(f))}</div>`
        : html`<p class="none">Every change is committed.</p>`}
      <!-- free text: a commit message is any text; the core refuses an empty one -->
      <nsb-text-field
        label="Commit message"
        placeholder="Commit message"
        .value=${live(this.message)}
        ?disabled=${files.length === 0}
        @input=${(e: CustomEvent<{ value: string }>) => (this.message = e.detail.value)}
        @keydown=${(e: KeyboardEvent) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) void this.commit();
        }}
      ></nsb-text-field>
      ${said ? html`<p class="why">${off}</p>` : nothing}
      <div class="row2">
        <nsb-button size="sm" variant="filled" ?disabled=${off !== null} ?loading=${this.committing} title=${off ?? `Commit ${fileCount(this.ticked.size)} to ${g.branch}`} @click=${() => void this.commit()}
          >Commit</nsb-button
        >
        ${shareControl(g, { busy: false, create: () => this.share("create"), menu: (value) => this.share(value) })}
      </div>`;
  }
}

customElements.define("nsb-commit-bar", NsbCommitBar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-commit-bar": NsbCommitBar;
  }
}
