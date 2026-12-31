import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ProjectPill } from "../ipc/bindings/ProjectPill";
import type { RecentProject } from "../ipc/bindings/RecentProject";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { projectPills, toApiError } from "../ipc/client";
import { placeRows, type PlaceRow } from "../places";
import { ProjectNames, projectAt, projectName, projectOfPlaceRow } from "../projects";
import { barIcon, barIconStyles } from "./icons";
import { projectDetail, sandboxCounts, type ProjectMenuItem } from "./nsb-project-menu";
import { toolbarStyles } from "./toolbar.styles";
import "./nsb-project-menu";

export { projectName };

/** The menu's projects: the selected one first if `recent.json` lacks it, then recent. */
export function switcherProjects(pill: ProjectPill | null, recent: readonly RecentProject[]): string[] {
  const paths = recent.map((r) => r.path);
  return pill && !paths.includes(pill.path) ? [pill.path, ...paths] : paths;
}

/**
 * The menu's rows for `paths`: name, and `⎇ branch · n` from the branches
 * read so far (`branches`, path → branch) and the sandboxes per project.
 */
export function menuItems(paths: readonly string[], branches: ReadonlyMap<string, string | null>, rows: readonly SandboxRow[], boxes: readonly PlaceRow[] = []): ProjectMenuItem[] {
  const counts = sandboxCounts(rows);
  for (const id of boxes.map((b) => projectOfPlaceRow(b)?.id)) if (id) counts.set(id, (counts.get(id) ?? 0) + 1);
  return paths.map((path) => {
    const away = projectAt(path)?.away;
    return { path, name: projectName(path), detail: projectDetail(branches.get(path), counts.get(path) ?? 0), ...(away ? { away: away.name } : {}) };
  });
}

/**
 * The project the Workspace shows, in its title line: the project's name and
 * `⎇ branch` (or All projects); a click opens the menu of projects. Fires
 * `nsb-select-project` (detail: path, or null for all) and `nsb-open-folder`.
 */
export class NsbProjectSwitch extends LitElement {
  protected readonly names = new ProjectNames(this);

  static properties = {
    pill: { attribute: false },
    recent: { attribute: false },
    sandboxes: { attribute: false },
    places: { attribute: false },
    open: { state: true },
    branches: { state: true }
  };

  /** The selected project, or null for all projects. */
  pill: ProjectPill | null = null;
  /** `recent.json`, most recent first. */
  recent: RecentProject[] = [];
  /** Every sandbox (the menu's counts). */
  sandboxes: SandboxRow[] = [];
  places: AddOnPlace[] = [];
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
        position: relative;
        display: flex;
        min-width: 0;
      }
      .proj {
        display: flex;
        align-items: center;
        gap: 9px;
        min-width: 0;
        max-width: 320px;
        height: var(--control-h);
        padding: 0 13px;
        border: 1px solid var(--border);
        border-radius: var(--radius-md);
        background: var(--bg-surface);
        color: var(--text-muted);
        font: var(--fs-md)/1.2 var(--sans);
        white-space: nowrap;
        cursor: pointer;
      }
      .proj:hover {
        border-color: var(--border-strong);
      }
      .proj[aria-expanded="true"] {
        border-color: var(--accent);
      }
      .proj:focus-visible {
        outline: 2px solid var(--focus-ring);
        outline-offset: 2px;
      }
      .proj b {
        color: var(--text);
        font-weight: 500;
        overflow: hidden;
        text-overflow: ellipsis;
      }
      .br {
        overflow: hidden;
        text-overflow: ellipsis;
        font: var(--fs-xs) var(--mono);
      }
    `
  ];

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
        .projects=${menuItems(switcherProjects(this.pill, this.recent), this.branches, this.sandboxes, placeRows(this.places))}
        .current=${this.pill?.path ?? null}
        .total=${this.sandboxes.length + placeRows(this.places).length}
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
    return html`<button
        class="proj"
        aria-haspopup="menu"
        aria-expanded=${this.open ? "true" : "false"}
        title=${pill ? (projectAt(pill.path)?.away?.name ?? pill.path) : "Show the panes of every project"}
        @click=${() => void this.toggleMenu()}
      >
        <b>${pill ? projectName(pill.path) : "All projects"}</b>${pill?.branch ? html`<span class="br">⎇ ${pill.branch}</span>` : nothing}${barIcon("chev", "i chev")}
      </button>
      ${this.renderMenu()}`;
  }
}

customElements.define("nsb-project-switch", NsbProjectSwitch);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-project-switch": NsbProjectSwitch;
  }
}
