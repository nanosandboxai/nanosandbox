import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ProjectPill } from "../ipc/bindings/ProjectPill";
import type { RecentProject } from "../ipc/bindings/RecentProject";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { projectPills, toApiError } from "../ipc/client";
import { isWindows, paletteShortcut } from "../keymap";
import { DRAG_REGION, onDragRegion, windowAction } from "../window";
import { barIcon, barIconStyles } from "./icons";
import { projectDetail, sandboxCounts, type ProjectMenuItem } from "./nsb-project-menu";
import { toolbarStyles } from "./toolbar.styles";
import "./nsb-notifications";
import "./nsb-project-menu";
import "./nsb-split-button";
import "./nsb-window-controls";

/** Last path segment of a project path (`~/code/app` → `app`). */
export function projectName(path: string): string {
  return path.replace(/\/+$/, "").split("/").pop() || path;
}

/** The menu's projects: the selected one first if `recent.json` lacks it, then recent. */
export function switcherProjects(pill: ProjectPill | null, recent: readonly RecentProject[]): string[] {
  const paths = recent.map((r) => r.path);
  return pill && !paths.includes(pill.path) ? [pill.path, ...paths] : paths;
}

/**
 * The menu's rows for `paths`: name, and `⎇ branch · n` from the branches
 * read so far (`branches`, path → branch) and the sandboxes per project.
 */
export function menuItems(paths: readonly string[], branches: ReadonlyMap<string, string | null>, rows: readonly SandboxRow[]): ProjectMenuItem[] {
  const counts = sandboxCounts(rows);
  return paths.map((path) => ({ path, name: projectName(path), detail: projectDetail(branches.get(path), counts.get(path) ?? 0) }));
}

/**
 * The 42 px unified toolbar (Variant A of design/sketches/toolbar-variants.html),
 * left to right (on Windows the caption buttons move to the right end and the
 * separator goes, sketch 1g): our window controls · separator · drag space · the joined
 * ≈680 px command group (project segment: folder, bold name, violet
 * `⎇ branch`, chevron │ search segment, opens the palette │ the split
 * (plus icon, New sandbox | chevron) at its right end) · drag space · notifications bell.
 * Empty space and separators drag the window; a
 * double-click there toggles maximised. Fires `nsb-select-project` (detail:
 * path or null for all), `nsb-open-folder`, `nsb-open-palette`,
 * `nsb-new-agent` and `nsb-import`.
 */
export class NsbTitlebar extends LitElement {
  static properties = {
    win: { type: Boolean, reflect: true },
    pill: { attribute: false },
    recent: { attribute: false },
    sandboxes: { attribute: false },
    open: { state: true },
    branches: { state: true }
  };

  /** The app runs on Windows: caption buttons at the right end. */
  win = isWindows();

  /** The selected project, or null for all projects. */
  pill: ProjectPill | null = null;
  /** `recent.json`, most recent first. */
  recent: RecentProject[] = [];
  /** Every sandbox (the menu's counts). */
  sandboxes: SandboxRow[] = [];
  /** The project menu is open. */
  open = false;
  /** The menu's projects' branches (path → branch, null when not git), read when it opens. */
  branches: ReadonlyMap<string, string | null> = new Map();

  static styles = [
    toolbarStyles,
    barIconStyles,
    css`
      ${boxSizing}
      :host {
        display: flex;
        align-items: center;
        gap: 10px;
        padding: 0 10px;
        height: 42px;
        border-bottom: 1px solid var(--border-subtle);
        background: var(--bg-header);
        color: var(--text);
        font: 13px/1.45 var(--sans);
        user-select: none;
        -webkit-user-select: none;
        min-width: 0;
        position: relative;
        z-index: 40;
      }
      /* Windows: the caption buttons touch the bar's right edge. */
      :host([win]) {
        padding-right: 0;
      }
      /* Above an open menu's backdrop: the window stays closable. */
      nsb-window-controls {
        position: relative;
        z-index: 2;
      }
      .sep {
        width: 1px;
        height: 20px;
        flex: none;
        background: var(--border);
      }
      .drag {
        flex: 1;
        align-self: stretch;
        min-width: 0;
      }
      /* Project │ search │ New sandbox, joined into one control. */
      .cmd {
        display: flex;
        align-items: stretch;
        flex: 0 1 680px;
        min-width: 0;
        height: 30px;
        border: 1px solid var(--border);
        border-radius: 8px;
        background: var(--bg-input);
      }
      .pop {
        position: relative;
        display: flex;
        flex: none;
        min-width: 0;
      }
      .proj {
        display: flex;
        align-items: center;
        gap: 7px;
        padding: 0 10px;
        border: 0;
        border-right: 1px solid var(--border);
        border-radius: 7px 0 0 7px;
        background: transparent;
        color: var(--text-subtle);
        font: 12px/1.45 var(--sans);
        white-space: nowrap;
        cursor: pointer;
        max-width: 280px;
      }
      .proj[aria-expanded="true"],
      .proj:focus-visible,
      .search:focus-visible {
        box-shadow: inset 0 0 0 1px var(--border-focus);
        outline: 0;
      }
      .proj b {
        color: var(--text);
        font-weight: 500;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .br {
        font: 11px var(--mono);
        color: var(--accent-2);
      }
      .search {
        display: flex;
        align-items: center;
        gap: 8px;
        flex: 1 1 auto;
        min-width: 120px;
        padding: 0 10px;
        border: 0;
        border-radius: 0;
        background: transparent;
        color: var(--text-muted);
        font: 12px/1.45 var(--sans);
        text-align: left;
        white-space: nowrap;
        overflow: hidden;
        cursor: text;
      }
      .search .ph {
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .search .kbd {
        margin-left: auto;
      }
      /* The coral split button closes the group over its border. */
      nsb-split-button {
        margin: -1px -1px -1px 0;
      }
    `
  ];

  constructor() {
    super();
    // A double-click on empty bar space toggles maximise (macOS convention).
    // Ours handles it on every platform, so Tauri's drag-region script (on
    // `document`) must not toggle it a second time.
    const onDouble = (e: MouseEvent) => {
      if (e.button !== 0 || e.detail !== 2 || !onDragRegion(e)) return;
      e.stopPropagation();
      if (e.type === "mousedown") {
        e.preventDefault();
        void windowAction("bar-double-click");
      }
    };
    this.addEventListener("mousedown", onDouble);
    this.addEventListener("mouseup", onDouble);
  }

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute(DRAG_REGION, "");
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  /** Open (reading the projects' branches) or close the project menu. */
  async toggleMenu(): Promise<void> {
    this.open = !this.open;
    if (!this.open) return;
    const paths = switcherProjects(this.pill, this.recent);
    if (paths.length === 0) return;
    try {
      const pills = await projectPills(paths);
      this.branches = new Map(pills.map((p) => [p.path, p.branch]));
    } catch (err) {
      // Rows simply show no branch.
      console.warn(`nanosb: could not read the projects' branches: ${toApiError(err).message}`);
    }
  }

  /** Close the menu, then give focus back to the pill. */
  private async closeMenu(): Promise<void> {
    this.open = false;
    await this.updateComplete;
    this.renderRoot.querySelector<HTMLButtonElement>(".proj")?.focus();
  }

  private choose(name: "nsb-select-project" | "nsb-open-folder", detail: string | null): void {
    this.open = false;
    this.fire(name, detail);
  }

  private renderMenu() {
    if (!this.open) return nothing;
    return html`<div class="backdrop" @click=${() => (this.open = false)}></div>
      <nsb-project-menu
        .projects=${menuItems(switcherProjects(this.pill, this.recent), this.branches, this.sandboxes)}
        .current=${this.pill?.path ?? null}
        .total=${this.sandboxes.length}
        @nsb-select-project=${(e: CustomEvent<string | null>) => {
          e.stopPropagation();
          this.choose("nsb-select-project", e.detail);
        }}
        @nsb-open-folder=${(e: Event) => {
          e.stopPropagation();
          this.choose("nsb-open-folder", null);
        }}
        @nsb-close=${() => void this.closeMenu()}
      ></nsb-project-menu>`;
  }

  render() {
    const pill = this.pill;
    const win = this.win;
    return html`
      ${win ? nothing : html`<nsb-window-controls></nsb-window-controls><span class="sep" data-tauri-drag-region></span>`}
      <span class="drag" data-tauri-drag-region></span>
      <div class="cmd">
        <span class="pop">
          <button
            class="proj"
            aria-haspopup="menu"
            aria-expanded=${this.open ? "true" : "false"}
            title=${pill ? pill.path : "Show the panes of every project"}
            @click=${() => void this.toggleMenu()}
          >
            ${barIcon("folder")}<b>${pill ? pill.name : "All projects"}</b>${pill?.branch ? html`<span class="br">⎇ ${pill.branch}</span>` : nothing}${barIcon("chev", "i chev")}
          </button>
          ${this.renderMenu()}
        </span>
        <button class="search" title="Command palette (${paletteShortcut()})" @click=${() => this.fire("nsb-open-palette", "")}>
          ${barIcon("search")}<span class="ph">Search sandboxes, files, /commands…</span><span class="kbd">${paletteShortcut()}</span>
        </button>
        <nsb-split-button joined></nsb-split-button>
      </div>
      <span class="drag" data-tauri-drag-region></span>
      <nsb-notifications></nsb-notifications>
      ${win ? html`<nsb-window-controls .win=${true}></nsb-window-controls>` : nothing}
    `;
  }
}

customElements.define("nsb-titlebar", NsbTitlebar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-titlebar": NsbTitlebar;
  }
}
