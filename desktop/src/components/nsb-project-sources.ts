import { LitElement, css, html, nothing } from "lit";
import type { ProjectEntry } from "../ipc/bindings/ProjectEntry";
import type { ProjectSource } from "../ipc/bindings/ProjectSource";
import { projectSourceRemove } from "../ipc/client";
import { errorText } from "../errors";
import { shortAddress } from "../projects";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import { barIcon } from "./icons";

/** Most repositories of one project (git_project.rs `MAX_REPOSITORIES`). */
const MAX_REPOSITORIES = 10;

/**
 * The Git repositories of one project (`project`, null = closed), each with its
 * folder and branch. Remove deletes the app's copy after a second press, and is
 * refused by the core while a sandbox works in it or it has work of its own; the
 * reason stays in the dialog. Fires `nsb-close`, `nsb-add-repository` (detail: the
 * project's path) and `nsb-repository-removed`.
 */
export class NsbProjectSources extends LitElement {
  static properties = {
    project: { attribute: false },
    asking: { state: true },
    removing: { state: true },
    error: { state: true }
  };

  project: ProjectEntry | null = null;
  /** The folder whose Remove waits for the second press. */
  asking: string | null = null;
  removing = false;
  error = "";

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    ul {
      margin: 0;
      padding: 0;
      list-style: none;
    }
    li {
      display: flex;
      align-items: center;
      gap: 12px;
      min-height: 52px;
      border-bottom: 1px solid var(--border);
    }
    li:last-child {
      border-bottom: 0;
    }
    .what {
      flex: 1;
      min-width: 0;
      font-size: var(--fs-md);
      color: var(--text);
    }
    .what span {
      display: block;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .from {
      margin-top: 2px;
      color: var(--text-muted);
      font: var(--fs-xs) var(--mono);
    }
    .notice {
      margin: 8px 0 0;
      padding: 6px 10px;
      border-radius: var(--radius-sm);
      background: rgba(var(--err-rgb), 0.08);
      color: var(--err);
      font-size: var(--fs-sm);
      line-height: 1.45;
      overflow-wrap: anywhere;
    }
  `;

  protected willUpdate(changed: Map<string, unknown>): void {
    if (!changed.has("project")) return;
    this.asking = null;
    this.error = "";
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private async removeCopy(p: ProjectEntry, folder: string): Promise<void> {
    if (this.asking !== folder) {
      this.asking = folder;
      this.error = "";
      return;
    }
    this.removing = true;
    try {
      await projectSourceRemove(p.path, folder);
      this.fire("nsb-repository-removed", p.path);
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.removing = false;
      this.asking = null;
    }
  }

  private renderSource(p: ProjectEntry, s: ProjectSource) {
    const name = s.folder || p.name;
    return html`<li>
      <div class="what">
        <span>${name}</span>
        <span class="from" title=${s.address}>${shortAddress(s.address)}${s.branch ? ` · ${s.branch}` : ""}</span>
      </div>
      ${p.sources.length < 2
        ? nothing
        : this.asking === s.folder
          ? html`<nsb-button size="sm" variant="danger" ?loading=${this.removing} ?disabled=${this.removing} @click=${() => void this.removeCopy(p, s.folder)}>Delete copy</nsb-button>`
          : html`<nsb-icon-button label="Remove ${name}" tip="Remove" ?disabled=${this.removing} @click=${() => void this.removeCopy(p, s.folder)}>${barIcon("x")}</nsb-icon-button>`}
    </li>`;
  }

  render() {
    const p = this.project;
    const n = p?.sources.length ?? 0;
    return html`<nsb-dialog heading=${p ? `Repositories of ${p.name}` : "Repositories"} .open=${p !== null} @close=${() => this.fire("nsb-close", null)}>
      New sandboxes get a clone of each${n > 1 ? ", in a folder of its own" : ""}. Sandboxes you have keep the repositories they started with.
      <div slot="body">
        <ul>
          ${p?.sources.map((s) => this.renderSource(p, s))}
        </ul>
        ${this.error !== "" ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" @click=${() => this.fire("nsb-close", null)}>Close</nsb-button>
      <nsb-button slot="actions" variant="filled" ?disabled=${n >= MAX_REPOSITORIES} @click=${() => p && this.fire("nsb-add-repository", p.path)}><span slot="icon">${barIcon("plus")}</span>Add repository</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-project-sources", NsbProjectSources);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-project-sources": NsbProjectSources;
  }
}
