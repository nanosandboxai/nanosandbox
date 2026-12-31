import { LitElement, css, html, nothing } from "lit";
import { boxSizing, pageStyles } from "../styles/shared";
import { drawerStyles } from "./drawer.styles";
import { Pager, pagerStyles } from "./pager";
import type { ProjectEntry } from "../ipc/bindings/ProjectEntry";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { UNCATEGORIZED, folderName, projectRows, repositoryName, uncategorized, type ProjectRow } from "../projects";
import { listNames } from "../bulk";
import { ago } from "../format";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "./nsb-agent-icon";
import "./nsb-project-drawer";
import { barIcon } from "./icons";

/** The columns: the two lists take what is left, and go first in a narrow window. */
const COLUMNS = ["project", "folder", "repo", "count", "when", "acts"] as const;

/**
 * The Projects page: each project with its folders, Git repositories and sandboxes, and
 * Uncategorized for the sandboxes without one. A click on a row opens it beside the page
 * (`nsb-project-drawer`). The shell owns the list and the New / Edit project dialog. Fires
 * `nsb-add-project`, `nsb-forget-project` and `nsb-open-project` (detail: the id),
 * `nsb-new-agent`, and what the drawer fires.
 */
export class NsbProjects extends LitElement {
  static properties = {
    projects: { attribute: false },
    sandboxes: { attribute: false },
    error: { attribute: false },
    shown: { state: true },
    deleting: { state: true }
  };

  /** The known projects, or null before they are read. */
  projects: ProjectEntry[] | null = null;
  sandboxes: SandboxRow[] = [];
  /** Why the list could not be read. */
  error: string | null = null;
  /** The id of the project in the drawer. */
  shown: string | null = null;
  /** The project that Delete asks about. */
  deleting: ProjectRow | null = null;

  private readonly pages = new Pager(this, "projects");
  private readonly onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || e.defaultPrevented || this.deleting || !this.shown) return;
    this.shown = null;
  };

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener("keydown", this.onKey);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("keydown", this.onKey);
  }

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${pageStyles}
    ${pagerStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
      align-self: stretch;
      justify-self: stretch;
      gap: 14px;
    }
    .tablewrap {
      container-type: inline-size;
    }
    col.project {
      width: 24%;
    }
    col.count,
    col.when {
      width: 104px;
    }
    col.acts {
      width: 56px;
    }
    @container (max-width: 700px) {
      .folder,
      .repo {
        display: none;
      }
      col.project {
        width: auto;
      }
    }
    td {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    tbody tr:not(.uncategorized) {
      cursor: pointer;
    }
    button.name {
      display: flex;
      align-items: center;
      gap: 9px;
      max-width: 100%;
      padding: 0;
      border: 0;
      background: transparent;
      color: var(--text);
      font: 600 var(--fs-md) var(--sans);
      cursor: pointer;
    }
    button.name svg {
      flex: none;
      color: var(--text-muted);
    }
    button.name span {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    button.name:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: 2px;
      border-radius: var(--radius-xs);
    }
    td.gone {
      color: var(--err);
    }
    /* The drawer lies over the page: a floating card at the window's right side. */
    .veil {
      position: fixed;
      inset: 34px 0 0 0;
      z-index: 19;
      background: var(--scrim);
    }
    nsb-project-drawer {
      position: fixed;
      inset: 34px 14px 14px auto;
      z-index: 20;
      width: min(480px, calc(100vw - 28px));
      border: 1px solid var(--border);
      border-radius: var(--radius-lg);
      box-shadow: var(--shadow-3);
      overflow: hidden;
      animation: drawer-in var(--motion-base) var(--ease-decelerate);
    }
    @keyframes drawer-in {
      from {
        transform: translateX(40px);
        opacity: 0;
      }
    }
    @media (prefers-reduced-motion: reduce) {
      nsb-project-drawer {
        animation: none;
      }
    }
  `;

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private renderAdd() {
    return html`<nsb-button variant="filled" @click=${() => this.fire("nsb-add-project", null)}>${barIcon("plus")}New project</nsb-button>`;
  }

  /** The names of a project's folders or repositories, with all of what they are in the tooltip. */
  private renderList(kind: string, names: readonly string[], all: readonly string[], gone = false) {
    if (names.length === 0) return html`<td class="muted ${kind}">—</td>`;
    return html`<td class="${kind} ${gone ? "gone" : ""}" title=${all.join("\n")}>${gone ? "Folder not found" : listNames([...names])}</td>`;
  }

  private renderRow(p: ProjectRow) {
    const n = p.sandboxes.length;
    const there = p.folders.filter((f) => f.exists);
    return html`<tr class=${p.id === this.shown ? "sel" : ""} data-project=${p.id} @click=${() => (this.shown = p.id)}>
      <td><button class="name" title="Show ${p.name}">${barIcon("folder")}<span>${p.name}</span></button></td>
      ${this.renderList("folder", (there.length > 0 ? there : p.folders).map((f) => folderName(f.path)), p.folders.map((f) => f.path), p.folders.length > 0 && there.length === 0)}
      ${this.renderList("repo", p.repositories.map((r) => repositoryName(r.address)), p.repositories.map((r) => r.address))}
      ${n === 0 ? html`<td class="muted">—</td>` : html`<td title=${p.sandboxes.join(", ")}>${n}</td>`}
      <td>${(p.last_used_ms > 0 ? ago(p.last_used_ms, Date.now()) : null) ?? html`<span class="muted">never</span>`}</td>
      <td>
        <span class="rowact"><nsb-icon-button
            label="Open ${p.name} in the Workspace"
            tip="Open workspace"
            @click=${(e: Event) => {
              e.stopPropagation();
              this.fire("nsb-open-project", p.id);
            }}
            >${barIcon("open")}</nsb-icon-button
          ></span>
      </td>
    </tr>`;
  }

  /** The sandboxes without a project. */
  private renderUncategorized(names: readonly string[]) {
    return html`<tr class="uncategorized">
      <td>${UNCATEGORIZED}</td>
      <td class="muted folder">—</td>
      <td class="muted repo">—</td>
      <td title=${names.join(", ")}>${names.length}</td>
      <td class="muted">—</td>
      <td>
        <span class="rowact"><nsb-icon-button label="New sandbox without a project" tip="Launch agent" @click=${() => this.fire("nsb-new-agent", { project: null })}>${barIcon("plus")}</nsb-icon-button></span>
      </td>
    </tr>`;
  }

  private renderBody(rows: readonly ProjectRow[]) {
    const others = uncategorized(this.sandboxes);
    if (this.projects === null && rows.length === 0) return nothing;
    if (rows.length === 0 && others.length === 0) {
      return html`<div class="blank"><nsb-agent-icon></nsb-agent-icon>
        <h3>No projects yet</h3>
        <p>A project keeps the sandboxes of one piece of work together, with the folders and repositories they can start with.</p>
        ${this.renderAdd()}
      </div>`;
    }
    return html`<table aria-label="Projects">
      <colgroup>${COLUMNS.map((w) => html`<col class=${w} />`)}</colgroup>
      <thead>
        <tr><th>Name</th><th class="folder">Folders</th><th class="repo">Git repositories</th><th>Sandboxes</th><th>Last launch</th><th></th></tr>
      </thead>
      <tbody>${this.pages.rows(rows).map((p) => this.renderRow(p))}${others.length > 0 ? this.renderUncategorized(others) : nothing}</tbody>
    </table>`;
  }

  private renderDrawer(rows: readonly ProjectRow[]) {
    const p = rows.find((r) => r.id === this.shown);
    if (!p) return nothing;
    return html`<div class="veil" @click=${() => (this.shown = null)}></div>
      <nsb-project-drawer
        role="dialog"
        aria-label=${p.name}
        .project=${p}
        .sandboxes=${this.sandboxes}
        @nsb-close=${(e: Event) => {
          e.stopPropagation();
          this.shown = null;
        }}
        @nsb-delete-project=${() => (this.deleting = p)}
      ></nsb-project-drawer>`;
  }

  private renderDelete() {
    const p = this.deleting;
    return html`<nsb-dialog heading=${p ? `Delete ${p.name}?` : ""} .open=${p !== null} @close=${() => (this.deleting = null)}>
      Its folders and repositories stay on this computer. Only the project is deleted.
      <nsb-button slot="actions" @click=${() => (this.deleting = null)}>Cancel</nsb-button>
      <nsb-button
        slot="actions"
        variant="danger"
        @click=${() => {
          if (p) this.fire("nsb-forget-project", p.id);
          this.deleting = this.shown = null;
        }}
        >Delete</nsb-button
      >
    </nsb-dialog>`;
  }

  render() {
    const rows = projectRows(this.projects ?? [], this.sandboxes);
    return html`
      <div class="pagehead">
        <h2>Projects</h2>
        ${rows.length > 0 || uncategorized(this.sandboxes).length > 0 ? html`<span class="sub">${rows.length} project${rows.length === 1 ? "" : "s"}</span><div class="r">${this.renderAdd()}</div>` : nothing}
      </div>
      ${this.error !== null ? html`<div class="notice" role="alert">Could not load the projects: ${this.error}</div>` : nothing}
      <section class="panel"><div class="tablewrap">${this.renderBody(rows)}</div>${this.pages.render()}</section>
      ${this.renderDrawer(rows)} ${this.renderDelete()}
    `;
  }
}

customElements.define("nsb-projects", NsbProjects);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-projects": NsbProjects;
  }
}
