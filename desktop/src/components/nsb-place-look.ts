import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { errorText } from "../errors";
import { crumbs, fileSize } from "../drawer";
import type { PlaceRow } from "../places";
import type { AddOnChangedFile } from "../ipc/bindings/AddOnChangedFile";
import type { AddOnEntry } from "../ipc/bindings/AddOnEntry";
import type { AddOnLook } from "../ipc/bindings/AddOnLook";
import type { AddOnSeen } from "../ipc/bindings/AddOnSeen";
import { addonLook } from "../ipc/client";
import { barIcon } from "./icons";
import { drawerStyles } from "./drawer.styles";
import "@nanosandbox/ui/progress";

/** How often the logs are read again while they are shown. */
export const LOGS_MS = 10_000;
/** Lines of a diff that are drawn. */
const MAX_LINES = 5000;

type Seen<K extends AddOnSeen["is"]> = Extract<AddOnSeen, { is: K }>;

/** A place names the sandbox's home `.`. */
const HOME = ".";
const asked = (path: string): string => (path === "" ? HOME : path);
const join = (folder: string, name: string): string => (folder === "" ? name : `${folder}/${name}`);

const byName = (a: AddOnEntry, b: AddOnEntry): number =>
  Number(b.kind === "folder") - Number(a.kind === "folder") || a.name.localeCompare(b.name);

/** The colour of a line that git wrote. */
export function lineClass(line: string): "" | "add" | "del" | "at" {
  if (line.startsWith("@@")) return "at";
  if (line.startsWith("+") && !line.startsWith("+++")) return "add";
  if (line.startsWith("-") && !line.startsWith("---")) return "del";
  return "";
}

const MARK = { added: "A", changed: "M", deleted: "D" } as const;
const WORD = { added: "Added", changed: "Changed", deleted: "Deleted" } as const;

/**
 * The files, logs or changes of a sandbox in one of the add-on's places
 * (docs/desktop-addons.md), read when they are shown and never written. The
 * logs are read again while they are shown.
 */
export class NsbPlaceLook extends LitElement {
  static properties = {
    row: { attribute: false },
    view: {},
    active: { type: Boolean },
    path: { state: true },
    main: { state: true },
    file: { state: true },
    one: { state: true },
    busy: { state: true },
    error: { state: true }
  };

  row: PlaceRow | null = null;
  view: "files" | "logs" | "changes" = "logs";
  /** It is on screen. */
  active = false;
  /** The folder shown, below the home (`""`). */
  path = "";
  main: AddOnSeen | null = null;
  /** The file opened from the list, and what it asks for. */
  file: { title: string; look: AddOnLook } | null = null;
  one: AddOnSeen | null = null;
  busy = false;
  error: string | null = null;

  /** Counts reads: what an earlier one still says is dropped. */
  private turn = 0;
  private timer: ReturnType<typeof setInterval> | null = null;
  /** The logs stay at their end until the person scrolls up. */
  private stick = true;

  static styles = [
    drawerStyles,
    css`
      ${boxSizing}
      :host {
        display: flex;
        flex-direction: column;
        flex: 1;
        gap: 8px;
        min-height: 0;
        padding: 10px 12px;
        background: var(--bg-term);
      }
      :host([hidden]) {
        display: none;
      }
      .crumbs {
        display: flex;
        flex-wrap: wrap;
        gap: 2px;
        min-width: 0;
        font: var(--fs-xs) var(--mono);
      }
      .crumbs button,
      .open {
        border: 0;
        background: transparent;
        color: inherit;
        font: inherit;
        padding: 0 2px;
        cursor: pointer;
        text-align: left;
      }
      .crumbs button:hover,
      .open:hover {
        color: var(--text);
      }
      .open:focus-visible,
      .crumbs button:focus-visible {
        outline: 2px solid var(--focus-ring);
        outline-offset: 1px;
      }
      .scroll {
        flex: 1;
        min-height: 0;
        overflow: auto;
      }
      pre {
        margin: 0;
        font: var(--fs-sm)/1.45 var(--mono);
        color: var(--term-fg);
      }
      pre.wrap {
        white-space: pre-wrap;
        overflow-wrap: anywhere;
      }
      td {
        padding: 6px 12px;
      }
      td.r,
      th.r {
        text-align: right;
      }
      .add {
        color: var(--ok);
      }
      .del {
        color: var(--err);
      }
      .at {
        color: var(--text-muted);
      }
      h4 {
        margin: 10px 0 4px;
      }
      .title {
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
    `
  ];

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.turn++;
    this.follow(false);
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("active")) {
      this.follow(this.active && this.view === "logs");
      // Shown again: what is there may be old.
      if (this.active && this.file === null) void this.read();
    }
    if (this.view === "logs" && this.stick) {
      const box = this.renderRoot.querySelector<HTMLElement>(".scroll");
      if (box) box.scrollTop = box.scrollHeight;
    }
  }

  private follow(on: boolean): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = on
      ? setInterval(() => {
          if (!this.busy && document.visibilityState !== "hidden") void this.read();
        }, LOGS_MS)
      : null;
  }

  private look(): AddOnLook {
    if (this.file) return this.file.look;
    if (this.view === "files") return { do: "folder", path: asked(this.path) };
    return { do: this.view };
  }

  /** Read what is shown (again). */
  async read(): Promise<void> {
    const row = this.row;
    if (!row) return;
    const turn = ++this.turn;
    const file = this.file;
    this.busy = true;
    try {
      const seen = await addonLook(row.place.id, row.box.id, this.look());
      if (turn !== this.turn) return;
      if (file) this.one = seen;
      else this.main = seen;
      this.error = null;
    } catch (err) {
      if (turn === this.turn) this.error = errorText(err);
    } finally {
      if (turn === this.turn) this.busy = false;
    }
  }

  private go(path: string): void {
    this.path = path;
    this.main = null;
    this.error = null;
    void this.read();
  }

  /** Show a file or a diff. */
  open(title: string, look: AddOnLook): void {
    this.file = { title, look };
    this.one = null;
    this.error = null;
    void this.read();
  }

  private back(): void {
    this.turn++;
    this.busy = false;
    this.file = null;
    this.one = null;
    this.error = null;
    if (!this.main) void this.read();
  }

  private renderHead() {
    const where = this.file
      ? html`<button class="btn ghost" @click=${() => this.back()}>${barIcon("chevLeft")}Back</button><span class="mono title" title=${this.file.title}>${this.file.title}</span>`
      : this.view === "files"
        ? html`<nav class="crumbs" aria-label="Path">
            ${crumbs(this.path).map(([label, to], i) => html`<button @click=${() => this.go(to.slice(1))}>${i === 0 ? "Home" : `/ ${label}`}</button>`)}
          </nav>`
        : html`<span>${this.view === "logs" ? "The last lines of its main program" : "Changes since the work began"}</span>`;
    return html`<div class="bar">
      ${where}
      <span class="r">
        ${this.busy ? html`<nsb-progress circular plain size="14" aria-label="Reading"></nsb-progress>` : nothing}
        <button class="ib" aria-label="Refresh" title="Refresh" @click=${() => void this.read()}>${barIcon("refresh")}</button>
      </span>
    </div>`;
  }

  private renderFolder(seen: Seen<"folder">) {
    if (seen.entries.length === 0) return html`<div class="empty">Empty folder.</div>`;
    return html`<table>
        <thead><tr><th>Name</th><th class="r">Size</th></tr></thead>
        <tbody>
          ${[...seen.entries].sort(byName).map((e) => {
            const at = join(this.path, e.name);
            const name = `${e.name}${e.kind === "folder" ? "/" : ""}${e.link ? " ↪" : ""}`;
            return html`<tr>
              <td class="mono">${e.kind === "other"
                ? name
                : html`<button class="open" @click=${() => (e.kind === "folder" ? this.go(at) : this.open(at, { do: "file", path: at }))}>${name}</button>`}</td>
              <td class="r muted">${e.kind === "file" && e.size !== null ? fileSize(e.size) : ""}</td>
            </tr>`;
          })}
        </tbody>
      </table>
      ${seen.more ? html`<p class="note">There are more than are shown here.</p>` : nothing}`;
  }

  private renderChanged(repository: string, f: AddOnChangedFile) {
    return html`<tr>
      <td class="mono">
        <span class="muted" title=${WORD[f.status]}>${MARK[f.status]}</span>
        <button class="open" @click=${() => this.open(f.path, { do: "diff", repository, file: f.path })}>${f.path}</button>
      </td>
      <td class="r">${f.added ? html`<span class="add">+${f.added}</span>` : nothing} ${f.removed ? html`<span class="del">−${f.removed}</span>` : nothing}</td>
    </tr>`;
  }

  private renderChanges(seen: Seen<"changes">) {
    if (seen.repositories.length === 0) return html`<div class="empty">There is no Git repository in it.</div>`;
    return seen.repositories.map(
      (r) => html`<h4>${r.path}${r.branch ? html` <span class="mono">${r.branch}</span>` : nothing}</h4>
        ${r.files.length === 0 ? html`<p class="note">No changes.</p>` : html`<table><tbody>${r.files.map((f) => this.renderChanged(r.path, f))}</tbody></table>`}
        ${r.more ? html`<p class="note">There are more than are shown here.</p>` : nothing}`
    );
  }

  private renderDiff(seen: Seen<"diff">) {
    if (seen.binary) return html`<div class="empty">No preview for binary files.</div>`;
    const lines = seen.text.replace(/\n$/, "").split("\n");
    return html`<pre>${lines.slice(0, MAX_LINES).map((l) => html`<span class=${lineClass(l)}>${l}\n</span>`)}</pre>
      ${seen.more || lines.length > MAX_LINES ? html`<p class="note">The rest is not shown.</p>` : nothing}`;
  }

  private renderSeen(seen: AddOnSeen) {
    switch (seen.is) {
      case "logs":
        return seen.text ? html`<pre class="wrap" role="log">${seen.text}</pre>` : html`<div class="empty">Its main program has written nothing. What an agent does is in its own view.</div>`;
      case "folder":
        return this.renderFolder(seen);
      case "file":
        if (seen.text !== null) return html`<pre class="wrap">${seen.text}</pre>`;
        return html`<div class="empty">${seen.too_long ? "This file is too long to show here." : "No preview for binary files."}</div>`;
      case "changes":
        return this.renderChanges(seen);
      case "diff":
        return this.renderDiff(seen);
      default:
        return nothing;
    }
  }

  private onScroll(e: Event): void {
    const box = e.target as HTMLElement;
    this.stick = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
  }

  render() {
    const seen = this.file ? this.one : this.main;
    return html`${this.renderHead()}
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      <div class="scroll" tabindex="0" @scroll=${(e: Event) => this.onScroll(e)}>${seen ? this.renderSeen(seen) : nothing}</div>`;
  }
}

customElements.define("nsb-place-look", NsbPlaceLook);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-look": NsbPlaceLook;
  }
}
