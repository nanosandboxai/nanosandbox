import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/text-field";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { boxSizing } from "../styles/shared";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { KeyHints } from "../key-hints";
import { projectOf } from "../projects";
import { barIcon, barIconStyles, whereIcon, whereIconStyles } from "./icons";
import { navIndex, toolbarStyles } from "./toolbar.styles";

/** One recent project in the menu: `nanosandbox   ⎇ main · 3`. */
export interface ProjectMenuItem {
  path: string;
  name: string;
  /** Its branch and sandbox count (`⎇ main · 3`, `⎇ dev`, `2`), or `—`. */
  detail: string;
  /** The name of the place it is in, when that is not this computer. */
  away?: string;
}

/** The detail of a project row: `⎇ <branch> · <n>` (parts left out when unknown / zero), else `—`. */
export function projectDetail(branch: string | null | undefined, count: number): string {
  const parts = [branch ? `⎇ ${branch}` : null, count > 0 ? String(count) : null].filter((p): p is string => p !== null);
  return parts.length > 0 ? parts.join(" · ") : "—";
}

/** Sandboxes per project path (rows without a project are not counted). */
export function sandboxCounts(rows: readonly SandboxRow[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const r of rows) {
    const project = projectOf(r);
    if (project) counts.set(project, (counts.get(project) ?? 0) + 1);
  }
  return counts;
}

/** `4 sandboxes`, `1 sandbox`. */
export function sandboxesLabel(n: number): string {
  return `${n} sandbox${n === 1 ? "" : "es"}`;
}

/** The rows whose name or path contains `query` (case-insensitive). */
export function filterProjects(items: readonly ProjectMenuItem[], query: string): ProjectMenuItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...items];
  return items.filter((i) => i.name.toLowerCase().includes(q) || i.path.toLowerCase().includes(q));
}

type Row = { kind: "all" } | { kind: "project"; item: ProjectMenuItem } | { kind: "open" };

/**
 * The toolbar's project menu (Variant A, "project menu open"): a filter
 * field, *All projects* with the sandbox count, the *Recent* projects
 * (folder icon, name, `⎇ branch · n`), and *Open folder ⌘O*. Keyboard:
 * ↑/↓ (and Tab, which stays inside), Enter, Esc. Fires
 * `nsb-select-project` (detail: path, or null for all), `nsb-open-folder`
 * and `nsb-close`.
 */
export class NsbProjectMenu extends LitElement {
  /** Re-render when the shortcuts change (the hints are read at render time). */
  protected readonly hints = new KeyHints(this);

  static properties = {
    projects: { attribute: false },
    current: { attribute: false },
    total: { type: Number },
    query: { state: true },
    active: { state: true },
    navigated: { state: true }
  };

  projects: ProjectMenuItem[] = [];
  /** The selected project's path, or null for All projects. */
  current: string | null = null;
  /** Every sandbox (All projects' count). */
  total = 0;
  query = "";
  /** The keyboard row (index into the shown rows). */
  active = 0;
  /** An arrow key was used: the active row is highlighted. */
  navigated = false;

  static styles = [
    toolbarStyles,
    barIconStyles,
    whereIconStyles,
    css`
      ${boxSizing}
      :host {
        display: contents;
      }
      .menu {
        left: 0;
      }
    `
  ];

  private rows(): Row[] {
    return [{ kind: "all" }, ...filterProjects(this.projects, this.query).map((item): Row => ({ kind: "project", item })), { kind: "open" }];
  }

  connectedCallback(): void {
    super.connectedCallback();
    const i = this.rows().findIndex((r) => r.kind === "project" && r.item.path === this.current);
    this.active = i < 0 ? 0 : i;
  }

  protected async firstUpdated(): Promise<void> {
    const field = this.renderRoot.querySelector<NsbTextField>(".q nsb-text-field");
    await field?.updateComplete;
    field?.focus();
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private choose(row: Row): void {
    if (row.kind === "open") this.fire("nsb-open-folder", null);
    else this.fire("nsb-select-project", row.kind === "all" ? null : row.item.path);
  }

  private onKey(e: KeyboardEvent): void {
    const rows = this.rows();
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      this.fire("nsb-close", null);
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      const row = rows[this.active];
      if (row) this.choose(row);
      return;
    }
    const next = navIndex(e.key, e.shiftKey, this.active, rows.length);
    if (next === null) return;
    e.preventDefault();
    this.active = next;
    this.navigated = true;
  }

  private onFilter(e: CustomEvent<ValueDetail>): void {
    this.query = e.detail.value;
    this.active = 0;
  }

  private renderRow(row: Row, i: number) {
    const act = this.navigated && i === this.active ? " act" : "";
    const click = () => this.choose(row);
    if (row.kind === "all") {
      return html`<button role="menuitem" tabindex="-1" class="it${this.current === null ? " on" : ""}${act}" @click=${click}>
        <b>All projects</b><span class="d">${sandboxesLabel(this.total)}</span>
      </button>`;
    }
    if (row.kind === "open") {
      return html`<button role="menuitem" tabindex="-1" class="it sepd${act}" @click=${click}>
        ${barIcon("plus")}Open folder
      </button>`;
    }
    const { item } = row;
    return html`<button role="menuitem" tabindex="-1" class="it${item.path === this.current ? " on" : ""}${act}" title=${item.away ?? item.path} @click=${click}>
      ${item.away ? whereIcon("cloud", item.away) : barIcon("folder")}<span class="n">${item.name}</span><span class="d">${item.detail}</span>
    </button>`;
  }

  render() {
    const rows = this.rows();
    const recent = rows.filter((r) => r.kind === "project").length;
    return html`<div class="menu" role="menu" aria-label="Projects" @keydown=${(e: KeyboardEvent) => this.onKey(e)}>
      <div class="q">
        <!-- free text: a filter matches any typed text -->
        <nsb-text-field type="search" label="Filter projects" placeholder="Filter projects…" .value=${live(this.query)} @input=${(e: CustomEvent<ValueDetail>) => this.onFilter(e)}></nsb-text-field>
      </div>
      ${rows.map((row, i) => html`${i === 1 && recent > 0 ? html`<div class="gl" role="presentation">Recent</div>` : nothing}${this.renderRow(row, i)}`)}
    </div>`;
  }
}

customElements.define("nsb-project-menu", NsbProjectMenu);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-project-menu": NsbProjectMenu;
  }
}
