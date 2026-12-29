import { LitElement, css, html, nothing, type SVGTemplateResult } from "lit";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { menuProjects, saveSlim, savedSlim, type MenuProject } from "../menu";
import { boxSizing } from "../styles/shared";
import { ICONS } from "./icons";

export type ViewKey =
  | "workspace"
  | "sandboxes"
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

export const SETTINGS_ITEM: RailItem = { key: "settings", title: "Settings", icon: ICONS.sliders };

/** The first items stand on their own; the others are the Library. */
const TOP = 2;

/**
 * The menu: a floating panel beside the page. Slim (64 px, icons with
 * tooltips; the default, so the terminal keeps its width) or wide (248 px:
 * a search, the pages, the projects with their sandboxes, the Library). The
 * last button switches between the two, and the choice is kept. The host's
 * memory and the runtime (slot `foot`) sit above Settings. Fires
 * `nsb-navigate` (detail: ViewKey), `nsb-open-sandbox` / `nsb-open-pane`
 * (detail: the sandbox's name) and `nsb-menu-slim` (detail: slim or not).
 */
export class NsbRail extends LitElement {
  static properties = {
    active: {},
    badge: { type: Number },
    sandboxes: { attribute: false },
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

  private renderProject(p: MenuProject) {
    const open = this.open(p.path);
    return html`<button
        class="project${p.path === this.project ? " on" : ""}"
        title=${p.path}
        aria-expanded=${open}
        @click=${() => this.fold(p.path)}
      >
        ${this.icon(ICONS.down, "tw")}<span>${p.name}</span><span class="count">${p.sandboxes.length}</span>
      </button>
      ${open
        ? p.sandboxes.map(
            (s) => html`<button class="sandbox" title=${`${s.name} · ${s.word}`} @click=${() => this.fire(s.up ? "nsb-open-pane" : "nsb-open-sandbox", s.name)}>
              <span class="dot ${s.tone}"></span><span>${s.name}</span>
            </button>`
          )
        : nothing}`;
  }

  private renderWide() {
    const projects = menuProjects(this.sandboxes, this.query);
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
        ${this.query && projects.length === 0 ? nothing : this.renderGroup("projects", "Projects", ICONS.folder)}
        ${!this.open("projects")
          ? nothing
          : projects.length > 0
            ? projects.map((p) => this.renderProject(p))
            : this.query
              ? nothing
              : html`<p class="none">No sandboxes yet</p>`}
        ${library.length === 0 ? nothing : this.renderGroup("library", "Library", ICONS.book)}
        ${this.open("library") ? library.map((i) => this.renderItem(i, "shelf")) : nothing}
        ${this.query && projects.length === 0 && !RAIL_ITEMS.some((i) => this.found(i.title))
          ? html`<p class="none">Nothing found</p>`
          : nothing}
      </nav>
    `;
  }

  private renderSlim() {
    return html`<nav aria-label="Main">
      ${RAIL_ITEMS.slice(0, TOP).map((i) => this.renderItem(i))}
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
          ${this.renderSettings()}
          <button class="widen" title=${size} aria-label=${size} @click=${() => this.widen(!this.slim)}>${this.icon(ICONS.rail)}</button>
        </div>
      </div>
    `;
  }

  /** Settings stays in place whatever the search says. */
  private renderSettings() {
    const on = this.active === "settings";
    return html`<button
      class=${on ? "on" : ""}
      title=${SETTINGS_ITEM.title}
      aria-label=${SETTINGS_ITEM.title}
      aria-current=${on ? "page" : "false"}
      @click=${() => this.select("settings")}
    >
      ${this.icon(SETTINGS_ITEM.icon)}<span>${SETTINGS_ITEM.title}</span>
    </button>`;
  }
}

customElements.define("nsb-rail", NsbRail);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-rail": NsbRail;
  }
}
