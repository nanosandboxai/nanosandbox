import { LitElement, css, html, nothing } from "lit";
import { boxSizing, pageStyles } from "../styles/shared";
import { drawerStyles } from "./drawer.styles";
import { Pager, pagerStyles } from "./pager";
import type { ProjectEntry } from "../ipc/bindings/ProjectEntry";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { projectReveal } from "../ipc/client";
import { PROJECTS_SOURCE, keptBy, madeFrom, projectRows, type ProjectRow } from "../projects";
import { notifyError } from "../errors";
import { ago } from "../format";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import "./nsb-agent-icon";
import { barIcon, kitIcon } from "./icons";

/** The columns: the folder takes what is left, and goes first in a narrow window. */
const COLUMNS = ["project", "folder", "branch", "count", "when", "acts"] as const;

/**
 * The Projects page: what sandboxes work on, folders on this computer and
 * copies of Git repositories (shown with their address, or their folders when there are several).
 * Add one, open it in the Workspace, start a sandbox in it, show it in the
 * file manager, or take it off the list (its folder stays). The shell owns
 * the list. Fires `nsb-add-project`, `nsb-open-project`,
 * `nsb-project-sources` and `nsb-forget-project` (detail: the path) and `nsb-new-agent`.
 */
export class NsbProjects extends LitElement {
  static properties = {
    projects: { attribute: false },
    sandboxes: { attribute: false },
    error: { attribute: false }
  };

  /** The known projects, or null before they are read. */
  projects: ProjectEntry[] | null = null;
  sandboxes: SandboxRow[] = [];
  /** Why the list could not be read. */
  error: string | null = null;

  private readonly pages = new Pager(this, "projects");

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
      width: 21%;
    }
    col.branch {
      width: 17%;
    }
    col.count,
    col.when {
      width: 104px;
    }
    col.acts {
      width: 156px;
    }
    /* The folder is in the name's tooltip too. */
    @container (max-width: 700px) {
      .folder {
        display: none;
      }
      col.project,
      col.branch {
        width: auto;
      }
    }
    td {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    td.folder {
      color: var(--text-muted);
      font: var(--fs-xs) var(--mono);
    }
    td.gone {
      color: var(--err);
    }
    button.link {
      max-width: 100%;
      padding: 0;
      border: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      background: transparent;
      color: var(--text);
      font: 500 var(--fs-md) var(--sans);
      cursor: pointer;
    }
    button.link:hover:enabled {
      text-decoration: underline;
      text-underline-offset: 3px;
    }
    button.link:disabled {
      color: var(--text-muted);
      cursor: default;
    }
    button.link:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: 2px;
      border-radius: var(--radius-xs);
    }
  `;

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private async reveal(p: ProjectRow): Promise<void> {
    try {
      await projectReveal(p.path);
    } catch (err) {
      notifyError(`Could not show ${p.name}`, err, { source: PROJECTS_SOURCE });
    }
  }

  private renderAdd() {
    return html`<nsb-button variant="filled" @click=${() => this.fire("nsb-add-project", null)}>${barIcon("plus")}Add project</nsb-button>`;
  }

  private renderRow(p: ProjectRow) {
    const n = p.sandboxes.length;
    const kept = keptBy(p);
    const from = madeFrom(p);
    return html`<tr data-path=${p.path}>
      <td><button class="link" title="Open ${p.path} in the Workspace" ?disabled=${!p.exists} @click=${() => this.fire("nsb-open-project", p.path)}>${p.name}</button></td>
      <td class="folder" title=${from.title}>${from.text}</td>
      ${p.exists ? html`<td title=${p.branch ?? nothing}>${p.branch ?? html`<span class="muted">—</span>`}</td>` : html`<td class="gone">Folder not found</td>`}
      ${n === 0 ? html`<td class="muted">—</td>` : html`<td title=${p.sandboxes.join(", ")}>${n}</td>`}
      <td>${(p.last_used_ms > 0 ? ago(p.last_used_ms, Date.now()) : null) ?? html`<span class="muted">—</span>`}</td>
      <td>
        <span class="rowact">
          <nsb-icon-button label="New sandbox in ${p.name}" tip="New sandbox" ?disabled=${!p.exists} @click=${() => this.fire("nsb-new-agent", { project: p.path })}>${barIcon("plus")}</nsb-icon-button>
          ${p.sources.length > 0 ? html`<nsb-icon-button label="Repositories of ${p.name}" tip="Repositories" @click=${() => this.fire("nsb-project-sources", p.path)}>${kitIcon("fork")}</nsb-icon-button>` : nothing}
          <nsb-icon-button label="Reveal ${p.name}'s folder" tip="Reveal" ?disabled=${!p.exists} @click=${() => void this.reveal(p)}>${barIcon("folder")}</nsb-icon-button>
          <nsb-icon-button
            tip=${kept === null ? "Remove" : ""}
            label=${kept ?? `Remove ${p.name} from the list (the folder stays)`}
            ?disabled=${kept !== null}
            @click=${() => this.fire("nsb-forget-project", p.path)}
            >${barIcon("x")}</nsb-icon-button
          >
        </span>
      </td>
    </tr>`;
  }

  private renderBody(rows: readonly ProjectRow[]) {
    if (this.projects === null && rows.length === 0) return nothing;
    if (rows.length === 0) {
      return html`<div class="blank"><nsb-agent-icon></nsb-agent-icon>
        <h3>No projects yet</h3>
        <p>A project is a folder on this computer or a Git repository. Add one, and start sandboxes that work on it.</p>
        ${this.renderAdd()}
      </div>`;
    }
    return html`<table aria-label="Projects">
      <colgroup>${COLUMNS.map((w) => html`<col class=${w} />`)}</colgroup>
      <thead>
        <tr><th>Project</th><th class="folder">Folder or repository</th><th>Branch</th><th>Sandboxes</th><th>Last used</th><th></th></tr>
      </thead>
      <tbody>${this.pages.rows(rows).map((p) => this.renderRow(p))}</tbody>
    </table>`;
  }

  render() {
    const rows = projectRows(this.projects ?? [], this.sandboxes);
    return html`
      <div class="pagehead">
        <h2>Projects</h2>
        ${rows.length > 0 ? html`<span class="sub">${rows.length} project${rows.length === 1 ? "" : "s"}</span><div class="r">${this.renderAdd()}</div>` : nothing}
      </div>
      ${this.error !== null ? html`<div class="notice" role="alert">Could not load the projects: ${this.error}</div>` : nothing}
      <section class="panel"><div class="tablewrap">${this.renderBody(rows)}</div>${this.pages.render()}</section>
    `;
  }
}

customElements.define("nsb-projects", NsbProjects);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-projects": NsbProjects;
  }
}
