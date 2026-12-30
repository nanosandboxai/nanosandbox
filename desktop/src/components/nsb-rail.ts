import { LitElement, css, html, nothing, type SVGTemplateResult } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/menu";
import type { MenuEntry } from "@nanosandbox/ui/menu";
import "@nanosandbox/ui/text-field";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import type { ProjectEntry } from "../ipc/bindings/ProjectEntry";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { NO_PROJECT, menuProjects, saveSlim, savedSlim, type MenuProject } from "../menu";
import { paletteShortcut } from "../keymap";
import type { SettingsSection } from "../settings-search";
import { boxSizing } from "../styles/shared";
import { projectRows } from "../projects";
import { ICONS, kitIcon } from "./icons";
import { addProjectMenu } from "./add-project";
import "./nsb-notifications";

export type ViewKey =
  | "workspace"
  | "sandboxes"
  | "projects"
  | "images"
  | "volumes"
  | "secrets"
  | "environment"
  | "skills"
  | "mcp"
  | "artifacts"
  | "settings";

interface RailItem {
  key: ViewKey;
  title: string;
  icon: SVGTemplateResult;
}

export const RAIL_ITEMS: readonly RailItem[] = [
  { key: "workspace", title: "Workspace", icon: ICONS.terminal },
  { key: "sandboxes", title: "Sandboxes", icon: ICONS.box },
  { key: "skills", title: "Skills", icon: ICONS.book },
  { key: "mcp", title: "MCP servers", icon: ICONS.plug },
  { key: "secrets", title: "Secrets", icon: ICONS.key },
  { key: "environment", title: "Environment", icon: ICONS.lines },
  { key: "artifacts", title: "Artifacts", icon: ICONS.file },
  { key: "images", title: "Images", icon: ICONS.layers },
  { key: "volumes", title: "Volumes", icon: ICONS.disk }
];

export const PROJECTS_ITEM: RailItem = { key: "projects", title: "Projects", icon: ICONS.folder };

export const SETTINGS_ITEM: RailItem = { key: "settings", title: "Settings", icon: ICONS.sliders };

/** The first items stand on their own; the others are the Library. */
const TOP = 2;

/**
 * The menu: a floating panel beside the page. Slim (64 px, icons with
 * tooltips; the default, so the terminal keeps its width) or wide (248 px:
 * a search, the pages, the projects with their sandboxes, the Library). The
 * last button switches between the two, and the choice is kept. At the foot,
 * under the host's memory and the runtime (slot `foot`): the account button
 * (its menu has Settings), the notifications and that last button. Fires
 * `nsb-navigate` (detail: ViewKey), `nsb-open-section` (detail: a Settings
 * section), `nsb-open-palette` (detail: ""), `nsb-open-sandbox` / `nsb-open-pane`
 * (detail: the sandbox's name), `nsb-open-project` (detail: its path),
 * `nsb-open-folder`, `nsb-add-repository`, `nsb-new-agent` and `nsb-menu-slim` (detail: slim or not).
 */
export class NsbRail extends LitElement {
  static properties = {
    active: {},
    badge: { type: Number },
    sandboxes: { attribute: false },
    projects: { attribute: false },
    project: { attribute: false },
    slim: { type: Boolean, reflect: true },
    query: { state: true },
    folded: { state: true }
  };

  active: ViewKey = "workspace";
  /** Count on the Sandboxes item (running sandboxes); hidden when 0/unknown. */
  badge: number | null = null;
  /** Every sandbox (the projects' lists). */
  sandboxes: SandboxRow[] = [];
  /** The known projects, most recent first. */
  projects: ProjectEntry[] = [];
  /** The selected project's path, or null for all. */
  project: string | null = null;
  slim = savedSlim();
  /** The menu's search. */
  query = "";
  /** The folded groups (`projects`, `library`, a project's path). */
  folded: ReadonlySet<string> = new Set();

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      flex-direction: column;
      width: 248px;
      min-height: 0;
      padding: 12px;
      border: 1px solid var(--border);
      border-radius: var(--radius-xl);
      background: var(--bg-surface);
      overflow: hidden;
    }
    :host([slim]) {
      width: 64px;
      padding: 12px 9px;
    }
    .scroll {
      flex: 1 1 0;
      min-height: 0;
      overflow: hidden auto;
      scrollbar-width: none;
    }
    .scroll::-webkit-scrollbar {
      display: none;
    }
    nsb-text-field {
      --nsb-control-width: 100%;
      width: 100%;
      margin-bottom: 8px;
    }
    nsb-text-field::part(field) {
      height: 34px;
      background: transparent;
    }
    nav {
      display: grid;
      gap: 2px;
    }
    button {
      width: 100%;
      min-width: 0;
      display: flex;
      align-items: center;
      gap: 11px;
      min-height: 36px;
      padding: 7px 11px;
      border: 0;
      border-radius: var(--radius-md);
      background: transparent;
      color: var(--text-subtle);
      font: 500 var(--fs-md)/1.35 var(--sans);
      text-align: left;
      position: relative;
      cursor: pointer;
    }
    button:hover {
      color: var(--text);
      background: rgba(var(--text-rgb), 0.05);
    }
    button:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: -2px;
    }
    button.on {
      color: var(--text);
      background: var(--wash);
      box-shadow: inset 3px 0 0 var(--accent);
    }
    button span {
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .badge {
      flex: none;
      margin-left: auto;
      padding: 1px 7px;
      border-radius: var(--radius-full);
      background: var(--accent);
      color: var(--on-accent);
      font: 600 var(--fs-micro) var(--mono);
    }
    .count {
      flex: none;
      margin-left: auto;
      color: var(--text-muted);
      font-size: var(--fs-xs);
    }
    .shelf {
      width: auto;
      margin-left: 12px;
      min-height: 34px;
      font-size: var(--fs-sm);
    }
    .project {
      width: auto;
      margin-left: 12px;
      min-height: 32px;
      gap: 8px;
      font-size: var(--fs-sm);
    }
    /* A line with more than one button: its name, and its actions at the right end. */
    .line {
      display: flex;
      align-items: center;
      border-radius: var(--radius-md);
    }
    .line:hover {
      background: rgba(var(--text-rgb), 0.05);
    }
    .line.on {
      background: var(--wash);
      box-shadow: inset 3px 0 0 var(--accent);
      color: var(--text);
    }
    /* The Workspace shows only this project. */
    .pj.shown .project {
      color: var(--text);
      font-weight: 600;
    }
    .line button:hover {
      background: transparent;
    }
    .line.on button:not(:hover) {
      color: inherit;
    }
    .line .act {
      flex: none;
      width: 26px;
      min-height: 32px;
      padding: 0;
      justify-content: center;
      border-radius: var(--radius-sm);
      color: var(--text-muted);
    }
    .line .act:last-child {
      margin-right: 6px;
    }
    .line .act svg {
      width: 15px;
      height: 15px;
    }
    .line .act svg.tw {
      width: 13px;
      height: 13px;
    }
    .line.pj {
      margin-left: 12px;
    }
    .pj .act {
      min-height: 32px;
    }
    .pj .project {
      margin: 0;
      flex: 1;
      padding-left: 4px;
    }
    /* A project's action takes its count's place on hover. */
    .pj .add {
      display: none;
    }
    .pj:is(:hover, :focus-within) .add {
      display: flex;
    }
    .pj:is(:hover, :focus-within) .add ~ .count,
    .pj:is(:hover, :focus-within) .count {
      display: none;
    }
    .pj .count {
      padding-right: 13px;
    }
    .all {
      width: auto;
      margin-left: 12px;
      min-height: 30px;
      padding-left: 30px;
      color: var(--text-muted);
      font-size: var(--fs-sm);
    }
    .sandbox {
      width: auto;
      margin-left: 32px;
      min-height: 32px;
      padding: 5px 10px;
      gap: 9px;
      font-size: var(--fs-sm);
    }
    .none {
      margin: 0;
      padding: 6px 12px 6px 24px;
      color: var(--text-muted);
      font-size: var(--fs-sm);
    }
    .dot {
      width: 8px;
      height: 8px;
      flex: none;
      border-radius: 50%;
      background: var(--idle);
    }
    .dot.running {
      background: var(--ok);
    }
    .dot.starting {
      background: var(--accent-2);
    }
    .dot.failed {
      background: var(--err);
    }
    .foot {
      flex: none;
      display: grid;
      gap: 8px;
      padding-top: 10px;
    }
    .who {
      display: flex;
      align-items: center;
      gap: 4px;
    }
    .who nsb-menu {
      flex: 1;
      min-width: 0;
    }
    .who nsb-notifications {
      flex: none;
    }
    .who .widen {
      flex: none;
      width: 32px;
      height: 32px;
      min-height: 0;
      padding: 0;
      justify-content: center;
      border-radius: var(--radius-sm);
      color: var(--text-muted);
    }
    svg {
      width: 18px;
      height: 18px;
      flex: none;
      stroke: currentColor;
      fill: none;
      stroke-width: 1.7;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
    svg.tw {
      width: 13px;
      height: 13px;
      color: var(--text-muted);
      transition: transform var(--motion-fast) var(--ease-standard);
    }
    button > svg.tw:last-child {
      margin-left: auto;
    }
    [aria-expanded="false"] svg.tw {
      transform: rotate(-90deg);
    }
    :host([slim]) button:not(.widen) {
      justify-content: center;
      min-height: 40px;
      padding: 0;
    }
    :host([slim]) button > span:not(.badge) {
      display: none;
    }
    :host([slim]) .shelf {
      margin: 0;
    }
    :host([slim]) .badge {
      position: absolute;
      top: 2px;
      right: 1px;
      margin: 0;
      padding: 0 5px;
    }
    :host([slim]) .who {
      flex-direction: column;
    }
    :host([slim]) .who nsb-menu {
      width: 100%;
    }
    .rule {
      height: 1px;
      margin: 5px 8px;
      background: var(--border);
    }
    @media (prefers-reduced-motion: reduce) {
      svg.tw {
        transition: none;
      }
    }
    /* A low window: the slim menu's icons move closer before they scroll. */
    @media (max-height: 640px) {
      :host([slim]) button:not(.widen) {
        min-height: 34px;
      }
    }
  `;

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private select(key: ViewKey) {
    this.fire<ViewKey>("nsb-navigate", key);
  }

  private widen(slim: boolean): void {
    this.slim = slim;
    this.query = "";
    saveSlim(slim);
    this.fire<boolean>("nsb-menu-slim", slim);
  }

  private fold(key: string): void {
    const next = new Set(this.folded);
    if (!next.delete(key)) next.add(key);
    this.folded = next;
  }

  /** Whether a group's content shows: open, or a search that looks inside it. */
  private open(key: string): boolean {
    return this.query.trim() !== "" || !this.folded.has(key);
  }

  private found(text: string): boolean {
    return text.toLowerCase().includes(this.query.trim().toLowerCase());
  }

  private icon(shape: SVGTemplateResult, cls = "") {
    return html`<svg class=${cls} viewBox="0 0 24 24" aria-hidden="true">${shape}</svg>`;
  }

  private renderItem(item: RailItem, cls = "") {
    if (!this.found(item.title)) return nothing;
    const on = item.key === this.active;
    return html`<button
      class="${cls}${on ? " on" : ""}"
      title=${item.title}
      aria-label=${item.title}
      aria-current=${on ? "page" : "false"}
      @click=${() => this.select(item.key)}
    >
      ${this.icon(item.icon)}<span>${item.title}</span>
      ${item.key === "sandboxes" && this.badge ? html`<span class="badge">${this.badge}</span>` : nothing}
    </button>`;
  }

  private renderGroup(key: string, title: string, icon: SVGTemplateResult) {
    return html`<button class="cap" aria-expanded=${this.open(key)} @click=${() => this.fold(key)}>
      ${this.icon(icon)}<span>${title}</span>${this.icon(ICONS.down, "tw")}
    </button>`;
  }

  /** The Projects line: its page, Add project and the fold. */
  private renderProjectsHead() {
    const open = this.open("projects");
    const on = this.active === "projects";
    return html`<div class="line${on ? " on" : ""}">
      <button title="Projects" aria-current=${on ? "page" : "false"} @click=${() => this.select("projects")}>${this.icon(ICONS.folder)}<span>Projects</span></button>
      ${addProjectMenu(html`<button slot="trigger" class="act" title="Add project" aria-label="Add project">${this.icon(ICONS.plus)}</button>`)}
      <button class="act" title=${open ? "Fold projects" : "Unfold projects"} aria-label="Project list" aria-expanded=${open} @click=${() => this.fold("projects")}>${this.icon(ICONS.down, "tw")}</button>
    </div>`;
  }

  private renderProject(p: MenuProject) {
    const open = this.open(p.path);
    const named = p.path !== "";
    return html`<div class="line pj${named && p.path === this.project && this.active === "workspace" ? " shown" : ""}">
        <button class="act" title=${open ? "Fold" : "Unfold"} aria-label="Sandboxes of ${p.name}" aria-expanded=${open} @click=${() => this.fold(p.path)}>${this.icon(ICONS.down, "tw")}</button>
        <button class="project" title=${named ? p.path : NO_PROJECT} @click=${() => (named ? this.fire("nsb-open-project", p.path) : this.fold(""))}><span>${p.name}</span></button>
        ${named
          ? html`<button class="act add" title="New sandbox in ${p.name}" aria-label="New sandbox in ${p.name}" @click=${() => this.fire("nsb-new-agent", { project: p.path })}>${this.icon(ICONS.plus)}</button>`
          : nothing}
        <span class="count">${p.sandboxes.length}</span>
      </div>
      ${!open
        ? nothing
        : p.sandboxes.map(
            (s) => html`<button class="sandbox" title=${`${s.name} · ${s.word}`} @click=${() => this.fire(s.up ? "nsb-open-pane" : "nsb-open-sandbox", s.name)}>
              <span class="dot ${s.tone}"></span><span>${s.name}</span>
            </button>`
          )}`;
  }

  /** The projects under their line, and the way to those left out. */
  private renderProjects(projects: readonly MenuProject[]) {
    if (!this.open("projects")) return nothing;
    if (projects.length === 0) return this.query ? nothing : html`<p class="none">No projects yet</p>`;
    const total = projectRows(this.projects, this.sandboxes).length;
    const more = !this.query && total > projects.filter((p) => p.path !== "").length;
    return html`${projects.map((p) => this.renderProject(p))}
    ${more ? html`<button class="all" @click=${() => this.select("projects")}><span>Show all ${total}</span></button>` : nothing}`;
  }

  private renderWide() {
    const projects = menuProjects(this.sandboxes, this.query, this.projects, this.project);
    const library = RAIL_ITEMS.slice(TOP).filter((i) => this.found(i.title));
    return html`
      <!-- free text: a filter matches any typed text -->
      <nsb-text-field
        type="search"
        label="Search the menu"
        placeholder="Search"
        .value=${live(this.query)}
        @input=${(e: CustomEvent<ValueDetail>) => (this.query = e.detail.value)}
      ></nsb-text-field>
      <nav aria-label="Main">
        ${RAIL_ITEMS.slice(0, TOP).map((i) => this.renderItem(i))}
        ${this.query && projects.length === 0 && !this.found(PROJECTS_ITEM.title) ? nothing : this.renderProjectsHead()}
        ${this.renderProjects(projects)}
        ${library.length === 0 ? nothing : this.renderGroup("library", "Library", ICONS.book)}
        ${this.open("library") ? library.map((i) => this.renderItem(i, "shelf")) : nothing}
        ${this.query && projects.length === 0 && ![...RAIL_ITEMS, PROJECTS_ITEM].some((i) => this.found(i.title))
          ? html`<p class="none">Nothing found</p>`
          : nothing}
      </nav>
    `;
  }

  private renderSlim() {
    return html`<nav aria-label="Main">
      <button title="Search" aria-label="Search" @click=${() => void this.search()}>${this.icon(ICONS.search)}<span>Search</span></button>
      ${RAIL_ITEMS.slice(0, TOP).map((i) => this.renderItem(i))}
      ${this.renderItem(PROJECTS_ITEM)}
      <span class="rule" aria-hidden="true"></span>
      ${RAIL_ITEMS.slice(TOP).map((i) => this.renderItem(i))}
    </nav>`;
  }

  render() {
    const size = this.slim ? "Widen menu" : "Shrink menu";
    return html`
      <div class="scroll">${this.slim ? this.renderSlim() : this.renderWide()}</div>
      <div class="foot">
        <slot name="foot"></slot>
        <div class="who">
          ${this.renderAccount()}
          <nsb-notifications></nsb-notifications>
          <button class="widen" title=${size} aria-label=${size} @click=${() => this.widen(!this.slim)}>${this.icon(ICONS.rail)}</button>
        </div>
      </div>
    `;
  }

  /** The slim menu's search: widen the menu for it (not kept) and focus the field. */
  private async search(): Promise<void> {
    this.slim = false;
    this.fire<boolean>("nsb-menu-slim", false);
    await this.updateComplete;
    this.renderRoot.querySelector<NsbTextField>("nsb-text-field")?.focus();
  }

  private accountMenu(): MenuEntry[] {
    return [
      { value: "settings", label: "Settings", icon: kitIcon("sliders") },
      { value: "shortcuts", label: "Keyboard shortcuts", icon: kitIcon("keyboard") },
      { value: "palette", label: "Command palette", icon: kitIcon("term"), shortcut: paletteShortcut() },
      { separator: true },
      { value: "about", label: "About Nanosandbox", icon: kitIcon("info") }
    ];
  }

  private onAccount(value: string): void {
    if (value === "settings") this.select("settings");
    else if (value === "palette") this.fire("nsb-open-palette", "");
    else if (value === "shortcuts" || value === "about") this.fire<SettingsSection>("nsb-open-section", value);
  }

  /** The account button stays in place whatever the search says. */
  private renderAccount() {
    const on = this.active === "settings";
    return html`<nsb-menu label="Account" .items=${this.accountMenu()} @select=${(e: CustomEvent<ValueDetail>) => this.onAccount(e.detail.value)}>
      <button slot="trigger" class=${on ? "on" : ""} title="Account and settings" aria-label="Account and settings">${this.icon(ICONS.user)}<span>Account</span></button>
    </nsb-menu>`;
  }
}

customElements.define("nsb-rail", NsbRail);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-rail": NsbRail;
  }
}
