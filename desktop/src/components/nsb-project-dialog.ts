import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import type { ProjectEntry } from "../ipc/bindings/ProjectEntry";
import type { SavedProject } from "../ipc/bindings/SavedProject";
import { projectSave } from "../ipc/client";
import { errorText } from "../errors";
import { folderSource, repositorySource, type Source, type SourceKind } from "../launch-sources";
import { knownProjects } from "../projects";
import { RULES, fieldRules, problem } from "../validation";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/text-field";
import "./nsb-source-list";

const SECTIONS: readonly { kind: SourceKind; title: string }[] = [
  { kind: "folders", title: "Folders (optional)" },
  { kind: "repositories", title: "Git repositories (optional)" }
];

/**
 * New project, or Edit project for `project`: its name, and the folders and Git repositories
 * its sandboxes can start with. Only the name is needed. Nothing is copied or changed: the
 * lists are what a launch offers. Why the core refuses it stays in the dialog. Fires
 * `nsb-close`, and `nsb-project-saved` (detail: a `SavedProject`).
 */
export class NsbProjectDialog extends LitElement {
  static properties = {
    open: { type: Boolean },
    project: { attribute: false },
    name: { state: true },
    folders: { state: true },
    repositories: { state: true },
    busy: { state: true },
    error: { state: true }
  };

  open = false;
  /** The project to change; null makes one. */
  project: ProjectEntry | null = null;
  name = "";
  folders: Source[] = [];
  repositories: Source[] = [];
  busy = false;
  error = "";

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    .form {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
      font-size: var(--fs-sm);
    }
    h5 {
      margin: 12px 0 0;
      font-size: var(--fs-sm);
      font-weight: 600;
      color: var(--text);
    }
    h5:first-child {
      margin-top: 0;
    }
    nsb-text-field {
      width: 100%;
    }
    .help {
      margin: 8px 0 0;
      color: var(--text-muted);
      font-size: var(--fs-xs);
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
    if (!this.open || !changed.has("open")) return;
    const p = this.project;
    this.name = p?.name ?? "";
    this.folders = (p?.folders ?? []).map((f) => folderSource(f, false));
    this.repositories = (p?.repositories ?? []).map((r) => repositorySource(r, false));
    this.error = "";
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  /** Why it can't have this name. */
  private nameError(): string {
    const name = this.name.trim().toLowerCase();
    const taken = knownProjects().some((p) => p.id !== this.project?.id && p.name.toLowerCase() === name);
    return taken ? "Another project already has this name." : "";
  }

  private async submit(): Promise<void> {
    if (this.busy || this.nameError() !== "" || problem(this.name, RULES.projectName) !== "") return;
    this.busy = true;
    this.error = "";
    try {
      const values = (list: readonly Source[]) => list.map((s) => s.value);
      const saved = await projectSave({ id: this.project?.id ?? null, name: this.name.trim(), folders: values(this.folders), repositories: values(this.repositories) });
      this.fire<SavedProject>("nsb-project-saved", saved);
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private renderList(kind: SourceKind) {
    return html`<nsb-source-list
      .kind=${kind}
      .items=${this[kind]}
      check
      ?disabled=${this.busy}
      @nsb-source-add=${(e: CustomEvent<Source>) => (this[kind] = [...this[kind], e.detail])}
      @nsb-source-drop=${(e: CustomEvent<string>) => (this[kind] = this[kind].filter((s) => s.value !== e.detail))}
    ></nsb-source-list>`;
  }

  render() {
    const off = this.nameError() !== "" || problem(this.name, RULES.projectName) !== "";
    return html`<nsb-dialog heading=${this.project ? "Edit project" : "New project"} ?persistent=${this.busy} .open=${this.open} @close=${() => this.fire("nsb-close", null)}>
      A project keeps the sandboxes of one piece of work together, with the folders and repositories they can start with.
      <div slot="body">
        ${this.open
          ? html`<div class="form">
              <h5>Name</h5>
              <nsb-text-field
                autofocus
                label="Name"
                placeholder="like Web shop"
                ${fieldRules(RULES.projectName)}
                .error=${this.nameError()}
                ?disabled=${this.busy}
                .value=${live(this.name)}
                @input=${(e: CustomEvent<{ value: string }>) => {
                  this.name = e.detail.value;
                  this.error = "";
                }}
                @keydown=${(e: KeyboardEvent) => {
                  if (e.key !== "Enter") return;
                  e.preventDefault();
                  void this.submit();
                }}
              ></nsb-text-field>
              ${SECTIONS.map(({ kind, title }) => html`<h5>${title}</h5>${this.renderList(kind)}`)}
            </div>
            <p class="help">Only the name is needed.${this.project ? " Changes here apply to new sandboxes only." : ""}</p>`
          : nothing}
        ${this.error !== "" ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" ?disabled=${this.busy} @click=${() => this.fire("nsb-close", null)}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${off} @click=${() => void this.submit()}>${this.project ? "Save" : "Create project"}</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-project-dialog", NsbProjectDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-project-dialog": NsbProjectDialog;
  }
}
