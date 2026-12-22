import { LitElement, css, html, nothing } from "lit";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onPaneFiles, paneLookNow, toApiError } from "../ipc/client";
import { paneBranchChanges, paneBranchFileDiff, paneBranchOpen, paneEarlierFiles } from "../ipc/branch";
import type { BranchChanges } from "../ipc/bindings/BranchChanges";
import type { BranchSummary } from "../ipc/bindings/BranchSummary";
import type { ChangedFile } from "../ipc/bindings/ChangedFile";
import type { EarlierWork } from "../ipc/bindings/EarlierWork";
import type { FileDiff } from "../ipc/bindings/FileDiff";
import { barIcon, kitIcon } from "./icons";
import { wsDrawerStyles } from "./ws-drawer.styles";
import { deltaParts } from "../drawer";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/menu";

type Preview = { kind: "loading" } | { kind: "diff"; diff: FileDiff } | { kind: "error"; text: string };

/** `+N −M` of a summary or an earlier branch (nothing for no lines). */
export function totalsText(added: number, removed: number): { add: string | null; del: string | null } {
  return { add: added > 0 ? `+${added}` : null, del: removed > 0 ? `−${removed}` : null };
}

/** The summary's counts line: "3 commits · 2 uncommitted · 5 files". */
export function countsLine(s: BranchSummary): string {
  const n = (k: number, one: string, many: string) => `${k} ${k === 1 ? one : many}`;
  const parts = [n(s.commits, "commit", "commits")];
  if (s.uncommitted > 0) parts.push(`${s.uncommitted} uncommitted`);
  parts.push(n(s.files, "file", "files"));
  return parts.join(" · ");
}

/** "just now", "5 min ago", "3 hours ago", "2 days ago", "last week", "4 weeks ago". */
export function ago(ms: number, now: number): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return "just now";
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} ${h === 1 ? "hour" : "hours"} ago`;
  const d = Math.round(h / 24);
  if (d < 7) return `${d} ${d === 1 ? "day" : "days"} ago`;
  const w = Math.round(d / 7);
  return w === 1 ? "last week" : `${w} weeks ago`;
}

/**
 * The sandbox panel's Changes screen (sketch 3i): everything on a Git repo
 * pane's branch against the commit it started from (`pane_branch_changes`:
 * commits and uncommitted work together, new files counted). Head: back
 * (`nsb-back`, also Esc), Changes, Refresh, Create PR (`nsb-create-pr`).
 * Files: a click shows the file's diff against the start inline (first 400
 * lines), a second hides it; Open in editor and More (Copy path, Show in
 * Finder). Earlier work: the project's branches kept from killed sandboxes
 * (`refs/nanosb/*`); a click lists that branch's files the same way
 * (read-only), with a way back. Follows the clone live (`app://pane-files`).
 */
export class NsbBranchChanges extends LitElement {
  static properties = {
    paneId: { type: Number },
    data: { state: true },
    error: { state: true },
    expanded: { state: true },
    previews: { state: true },
    viewing: { state: true },
    earlierFiles: { state: true }
  };

  paneId = -1;
  data: BranchChanges | null = null;
  error: string | null = null;
  expanded: string | null = null;
  previews: Map<string, Preview> = new Map();
  /** The earlier branch whose files show, or null for the pane's own. */
  viewing: EarlierWork | null = null;
  earlierFiles: ChangedFile[] | null = null;
  private gen = 0;
  private unlisten: UnlistenFn | null = null;
  private readonly onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.defaultPrevented && !document.querySelector("nsb-dialog[open], nsb-sheet[open]")) this.back();
  };

  static styles = [
    wsDrawerStyles,
    css`
      :host {
        border-left: 0;
        flex: 1;
      }
      .head {
        flex: none;
        display: flex;
        align-items: center;
        gap: 6px;
        padding: 8px 10px 8px 6px;
        border-bottom: 1px solid var(--border-subtle);
      }
      .head h3 {
        margin: 0;
        font-size: 13px;
        font-weight: 600;
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .sum {
        flex: none;
        display: flex;
        flex-direction: column;
        gap: 6px;
        padding: 10px 12px 4px;
        font-size: 12px;
        color: var(--text-muted);
      }
      .sum .l {
        display: flex;
        align-items: center;
        gap: 6px;
        flex-wrap: wrap;
        min-width: 0;
      }
      .sum .add,
      .row .add {
        color: var(--ok);
      }
      .sum .del,
      .row .del {
        color: var(--err);
      }
      .sum .tot {
        font: 11.5px var(--mono);
      }
      .body {
        flex: 1;
        min-height: 0;
        overflow: auto;
        padding: 6px 12px 12px;
        display: flex;
        flex-direction: column;
        gap: 8px;
      }
      .row {
        display: flex;
        align-items: center;
        min-width: 0;
        border-top: 1px solid var(--border-subtle);
      }
      .row:first-child {
        border-top: 0;
      }
      .row button.file {
        border-top: 0;
        flex: 1;
      }
      .row .ra {
        display: none;
        flex: none;
        align-items: center;
      }
      .row:hover .ra,
      .row:focus-within .ra,
      .row.on .ra {
        display: inline-flex;
      }
      .when {
        flex: none;
        font-size: 11px;
        color: var(--text-muted);
        white-space: nowrap;
      }
      .viewing {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 12px;
        color: var(--text-muted);
      }
    `
  ];

  private following = false;
  private followDue = false;

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey);
    void onPaneFiles((id) => {
      if (id === this.paneId && this.viewing === null) void this.follow();
    })
      .then((un) => {
        if (this.isConnected) this.unlisten = un;
        else un();
      })
      .catch(() => undefined);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey);
    this.unlisten?.();
    this.unlisten = null;
  }

  protected willUpdate(changed: Map<string, unknown>): void {
    if (changed.has("paneId")) {
      this.viewing = null;
      this.earlierFiles = null;
      void this.load(false);
    }
  }

  /** The clone changed: read it again, one read at a time; changes meanwhile are one more read. */
  private async follow(): Promise<void> {
    this.followDue = true;
    if (this.following) return;
    this.following = true;
    try {
      while (this.followDue) {
        this.followDue = false;
        await this.load(true);
      }
    } finally {
      this.following = false;
    }
  }

  /** Read the branch's changes; `keep` keeps the list and an open diff (a live refresh). */
  async load(keep: boolean): Promise<void> {
    const gen = ++this.gen;
    const id = this.paneId;
    if (!keep) {
      this.data = null;
      this.error = null;
      this.expanded = null;
      this.previews = new Map();
    }
    try {
      if (!keep) await paneLookNow(id);
      const data = await paneBranchChanges(id);
      if (gen !== this.gen) return;
      this.data = data;
      this.error = null;
      const open = this.expanded;
      if (open === null || this.viewing !== null) return;
      if (!data.files.some((f) => f.path === open)) {
        this.expanded = null;
        return;
      }
      const diff = await paneBranchFileDiff(id, open, null);
      if (gen === this.gen && this.expanded === open) this.setPreview(open, { kind: "diff", diff });
    } catch (err) {
      if (gen !== this.gen) return;
      // (Conflict: the app won't read the clone for now, and says why.)
      if (keep && toApiError(err).code !== "Conflict") console.info(`nanosb: branch changes of pane ${id} not read again: ${toApiError(err).message}`);
      else this.error = errorText(err);
    }
  }

  private back(): void {
    if (this.viewing) {
      this.viewing = null;
      this.earlierFiles = null;
      this.expanded = null;
      this.previews = new Map();
      return;
    }
    this.dispatchEvent(new CustomEvent("nsb-back", { bubbles: true, composed: true }));
  }

  private setPreview(path: string, p: Preview): void {
    this.previews = new Map(this.previews).set(path, p);
  }

  private async toggle(path: string): Promise<void> {
    if (this.expanded === path) {
      this.expanded = null;
      return;
    }
    this.expanded = path;
    const gen = this.gen;
    const reference = this.viewing?.reference ?? null;
    this.setPreview(path, { kind: "loading" });
    try {
      await paneLookNow(this.paneId);
      const diff = await paneBranchFileDiff(this.paneId, path, reference);
      if (gen === this.gen) this.setPreview(path, { kind: "diff", diff });
    } catch (err) {
      if (gen === this.gen) this.setPreview(path, { kind: "error", text: errorText(err) });
    }
  }

  private async openEarlier(e: EarlierWork): Promise<void> {
    this.viewing = e;
    this.earlierFiles = null;
    this.expanded = null;
    this.previews = new Map();
    const gen = ++this.gen;
    try {
      const files = await paneEarlierFiles(this.paneId, e.reference);
      if (gen === this.gen) this.earlierFiles = files;
    } catch (err) {
      if (gen === this.gen) {
        this.earlierFiles = [];
        notifyError(`Could not read ${e.name}`, err, { source: "workspace-drawer" });
      }
    }
  }

  private async open(path: string, reveal: boolean): Promise<void> {
    try {
      await paneBranchOpen(this.paneId, path, reveal);
    } catch (err) {
      notifyError(reveal ? `Could not show ${path}` : `Could not open ${path}`, err, { source: "workspace-drawer" });
    }
  }

  private async onMenu(path: string, value: string): Promise<void> {
    if (value === "reveal") return this.open(path, true);
    try {
      await navigator.clipboard.writeText(path);
      notify({ tone: "success", title: "Path copied", source: "workspace-drawer" });
    } catch (err) {
      notifyError("Could not copy the path", err, { source: "workspace-drawer" });
    }
  }

  private renderPreview(path: string) {
    const p = this.previews.get(path);
    if (!p || p.kind === "loading") return html`<div class="diffprev" role="status"><div class="h">Loading…</div></div>`;
    if (p.kind === "error") return html`<div class="diffprev"><div class="m">${p.text}</div></div>`;
    const d = p.diff;
    if (d.binary) return html`<div class="diffprev"><div class="h">Binary file: no preview.</div></div>`;
    if (d.lines.length === 0) return html`<div class="diffprev"><div class="h">No line changes.</div></div>`;
    return html`<div class="diffprev" aria-label="Diff of ${path}">
      ${d.lines.map((l) => html`<div class=${l.startsWith("+") ? "p" : l.startsWith("-") ? "m" : l.startsWith("@@") || l.startsWith("\\") ? "h" : ""}>${l}</div>`)}
      ${d.truncated ? html`<div class="more">Showing the first ${d.lines.length} lines.</div>` : nothing}
    </div>`;
  }

  private renderFile(f: ChangedFile, own: boolean) {
    const open = this.expanded === f.path;
    const { add, del } = deltaParts(f);
    const menu = [{ value: "copy", label: "Copy path" }, ...(own && f.status !== "D" ? [{ value: "reveal", label: "Show in Finder" }] : [])];
    return html`<div class="row ${open ? "on" : ""}">
        <button class="file" aria-expanded=${open ? "true" : "false"} @click=${() => void this.toggle(f.path)}>
          <span class="st ${f.status}">${f.status}</span>
          <span class="path" title=${f.path}>${f.path}</span>
          ${add || del ? html`<span class="delta">${[add, del].filter((x) => x !== null).join(" ")}</span>` : nothing}
        </button>
        <span class="ra">
          ${own && f.status !== "D"
            ? html`<nsb-icon-button size="sm" label="Open in editor" title="Open in editor" @click=${() => void this.open(f.path, false)}>${barIcon("open")}</nsb-icon-button>`
            : nothing}
          <nsb-menu label="File actions" align="end" .items=${menu} @select=${(e: CustomEvent<{ value: string }>) => void this.onMenu(f.path, e.detail.value)}>
            <nsb-icon-button slot="trigger" size="sm" label="More" title="More: Copy path, Show in Finder">${barIcon("more")}</nsb-icon-button>
          </nsb-menu>
        </span>
      </div>
      ${open ? this.renderPreview(f.path) : nothing}`;
  }

  private renderFiles(files: ChangedFile[], own: boolean, truncated: boolean) {
    if (files.length === 0) return html`<p class="note">${own ? "No changes on this branch yet." : "No file changes."}</p>`;
    return html`<div class="list">${files.map((f) => this.renderFile(f, own))}</div>
      ${truncated ? html`<p class="note">Showing the first ${files.length} files.</p>` : nothing}`;
  }

  private renderEarlier(list: EarlierWork[]) {
    const now = Date.now();
    return html`<div class="list">
      ${list.map((e) => {
        const { add, del } = totalsText(e.added, e.removed);
        return html`<div class="row">
          <button class="file" @click=${() => void this.openEarlier(e)} title="Show the files of ${e.name}">
            <span class="path">${e.name}</span>
            <span class="when">${ago(e.committed_ms, now)}</span>
            <span class="delta">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span>
          </button>
        </div>`;
      })}
    </div>`;
  }

  private renderSummary(s: BranchSummary) {
    const { add, del } = totalsText(s.added, s.removed);
    return html`<div class="sum">
      <div class="l">${s.project} · <nsb-chip>${s.base_name}</nsb-chip> → <nsb-chip tone="info">⎇ ${s.branch}</nsb-chip></div>
      <div class="l">
        <span>${countsLine(s)}</span>
        <span class="tot">${add ? html`<span class="add">${add}</span>` : nothing} ${del ? html`<span class="del">${del}</span>` : nothing}</span>
        ${s.large ? html`<nsb-chip tone="warn" title="Over 100 files or 5,000 changed lines">Large diff</nsb-chip>` : nothing}
      </div>
    </div>`;
  }

  render() {
    const d = this.data;
    const v = this.viewing;
    return html`<div class="head">
        <nsb-icon-button label=${v ? "Back to this branch's changes" : "Back to the sandbox panel"} title=${v ? "Back to this branch (Esc)" : "Back to the sandbox panel (Esc)"} @click=${() => this.back()}
          >${barIcon("back")}</nsb-icon-button
        >
        <h3>${v ? v.name : "Changes"}</h3>
        <nsb-icon-button label="Refresh changes" title="Refresh changes" @click=${() => void (v ? this.openEarlier(v) : this.load(false))}>${barIcon("refresh")}</nsb-icon-button>
        ${v
          ? nothing
          : html`<nsb-button size="sm" variant="filled" ?disabled=${!d} @click=${() => this.dispatchEvent(new CustomEvent("nsb-create-pr", { bubbles: true, composed: true }))}
              >${kitIcon("pr", "icon")}Create PR</nsb-button
            >`}
      </div>
      ${this.error
        ? html`<div class="body"><p class="note" role="alert">${this.error}</p></div>`
        : !d
          ? html`<div class="body"><p class="note" role="status">Reading the branch…</p></div>`
          : v
            ? html`<div class="body">
                <p class="viewing">Kept from a killed sandbox · ${ago(v.committed_ms, Date.now())} · read-only</p>
                ${this.earlierFiles === null ? html`<p class="note" role="status">Loading…</p>` : this.renderFiles(this.earlierFiles, false, false)}
              </div>`
            : html`${this.renderSummary(d.summary)}
                <div class="body">
                  <nsb-disclosure heading="Files" .count=${d.summary.files} persist="changes.files">${this.renderFiles(d.files, true, d.truncated)}</nsb-disclosure>
                  ${d.earlier.length > 0
                    ? html`<nsb-disclosure heading="Earlier work" .count=${d.earlier.length} persist="changes.earlier">${this.renderEarlier(d.earlier)}</nsb-disclosure>`
                    : nothing}
                </div>`}`;
  }
}

customElements.define("nsb-branch-changes", NsbBranchChanges);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-branch-changes": NsbBranchChanges;
  }
}
