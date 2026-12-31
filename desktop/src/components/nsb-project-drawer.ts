import { LitElement, css, html, nothing } from "lit";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { projectReveal } from "../ipc/client";
import { notifyError } from "../errors";
import { ago } from "../format";
import { repositorySource } from "../launch-sources";
import { PROJECTS_SOURCE, keptBy, shortAddress, type ProjectRow } from "../projects";
import { boxSizing } from "../styles/shared";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/tabs";

/**
 * A project beside the Projects page: what its sandboxes can start with (*Setup*), and its
 * sandboxes. The icons open it in the Workspace, launch an agent in it, change it, or delete it
 * (not while it has sandboxes). Fires `nsb-open-project` and `nsb-delete-project` (detail: its
 * id), `nsb-new-agent`, `nsb-edit-project`, `nsb-open-sandbox` (detail: a name) and `nsb-close`.
 */
export class NsbProjectDrawer extends LitElement {
  static properties = { project: { attribute: false }, sandboxes: { attribute: false }, tab: { state: true } };

  project: ProjectRow | null = null;
  sandboxes: SandboxRow[] = [];
  tab: "setup" | "sandboxes" = "setup";

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-width: 0;
      min-height: 0;
      background: var(--bg-surface);
      color: var(--text);
      font: var(--fs-md)/1.45 var(--sans);
    }
    header {
      flex: none;
      display: flex;
      align-items: center;
      gap: 4px;
      padding: 14px 12px 10px 18px;
    }
    h3 {
      flex: 1 1 auto;
      min-width: 0;
      margin: 0 0 0 6px;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      font-size: var(--fs-lg);
      font-weight: 600;
    }
    nsb-tabs {
      flex: 1 1 auto;
      min-height: 0;
      padding: 0 18px;
    }
    .pane {
      padding: 14px 0 18px;
    }
    p {
      margin: 0 0 14px;
      color: var(--text-muted);
      font-size: var(--fs-sm);
    }
    dl {
      display: grid;
      grid-template-columns: 116px minmax(0, 1fr);
      gap: 10px 12px;
      margin: 0;
      font-size: var(--fs-sm);
    }
    dt {
      color: var(--text-muted);
    }
    dd {
      display: grid;
      gap: 6px;
      min-width: 0;
      margin: 0;
    }
    .line {
      display: flex;
      align-items: center;
      gap: 8px;
      min-width: 0;
      padding: 0;
      border: 0;
      background: transparent;
      color: inherit;
      font: inherit;
      text-align: left;
    }
    button.line {
      cursor: pointer;
    }
    button.line:hover > span:first-of-type {
      text-decoration: underline;
      text-underline-offset: 3px;
    }
    button.line:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: 2px;
      border-radius: var(--radius-xs);
    }
    .line span {
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .gone {
      color: var(--err);
    }
    ul {
      margin: 0;
      padding: 0;
      list-style: none;
    }
    li {
      border-bottom: 1px solid var(--border);
    }
    li .line {
      width: 100%;
      min-height: 44px;
    }
    li .muted {
      margin-left: auto;
      flex: none;
    }
  `;

  protected willUpdate(changed: Map<string, unknown>): void {
    const before = changed.get("project") as ProjectRow | null | undefined;
    if (changed.has("project") && before?.id !== this.project?.id) this.tab = "setup";
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private async reveal(path: string): Promise<void> {
    try {
      await projectReveal(path);
    } catch (err) {
      notifyError(`Could not show ${path}`, err, { source: PROJECTS_SOURCE });
    }
  }

  private renderSetup(p: ProjectRow) {
    const none = html`<span class="muted">None</span>`;
    return html`<p>${p.known ? "What a new sandbox of this project can start with. You choose at each launch." : "Only its sandboxes name this folder. It becomes a project with the next one you launch here."}</p>
      <dl>
        <dt>Folders</dt>
        <dd>
          ${p.folders.map((f) =>
            f.exists
              ? html`<button class="line" title="Show ${f.path}" @click=${() => void this.reveal(f.path)}><span class="mono">${f.path}</span></button>`
              : html`<div class="line" title=${f.path}><span class="mono">${f.path}</span><span class="gone">Not found</span></div>`
          )}
          ${p.folders.length === 0 ? none : nothing}
        </dd>
        <dt>Git repositories</dt>
        <dd>
          ${p.repositories.map((r) => html`<div class="line" title=${r.address}><span>${repositorySource(r, false).name}</span><span class="mono muted">${shortAddress(r.address)}</span></div>`)}
          ${p.repositories.length === 0 ? none : nothing}
        </dd>
        <dt>Last launch</dt>
        <dd>${(p.last_used_ms > 0 ? ago(p.last_used_ms, Date.now()) : null) ?? "Never"}</dd>
      </dl>`;
  }

  private renderSandboxes(p: ProjectRow) {
    if (p.sandboxes.length === 0) return html`<p>None yet.</p>`;
    return html`<ul>
      ${p.sandboxes.map((name) => {
        const state = this.sandboxes.find((s) => s.name === name)?.state ?? "";
        return html`<li><button class="line" @click=${() => this.fire("nsb-open-sandbox", name)}><span>${name}</span><span class="muted">${state}</span></button></li>`;
      })}
    </ul>`;
  }

  render() {
    const p = this.project;
    if (!p) return nothing;
    const kept = keptBy(p);
    const unknown = "Launch an agent in it first";
    return html`<header>
        ${barIcon("folder")}
        <h3 title=${p.name}>${p.name}</h3>
        <nsb-icon-button label="Open workspace" tip="Open workspace" @click=${() => this.fire("nsb-open-project", p.id)}>${barIcon("open")}</nsb-icon-button>
        <nsb-icon-button label="Launch agent" tip="Launch agent" @click=${() => this.fire("nsb-new-agent", { project: p.id })}>${barIcon("plus")}</nsb-icon-button>
        <nsb-icon-button label="Edit project" tip=${p.known ? "Edit" : unknown} ?disabled=${!p.known} @click=${() => this.fire("nsb-edit-project", p.id)}>${barIcon("edit")}</nsb-icon-button>
        <nsb-icon-button label="Delete project" tip=${kept ?? (p.known ? "Delete" : unknown)} ?disabled=${kept !== null || !p.known} @click=${() => this.fire("nsb-delete-project", p.id)}>${barIcon("trash")}</nsb-icon-button>
        <nsb-icon-button label="Close" tip="Close" @click=${() => this.fire("nsb-close", null)}>${barIcon("x")}</nsb-icon-button>
      </header>
      <nsb-tabs
        label="Project"
        .tabs=${[
          { value: "setup", label: "Setup" },
          { value: "sandboxes", label: "Sandboxes", ...(p.sandboxes.length > 0 ? { count: p.sandboxes.length } : {}) }
        ]}
        .value=${this.tab}
        @change=${(e: CustomEvent<{ value: string }>) => (this.tab = e.detail.value === "sandboxes" ? "sandboxes" : "setup")}
      >
        <div slot="setup" class="pane">${this.renderSetup(p)}</div>
        <div slot="sandboxes" class="pane">${this.renderSandboxes(p)}</div>
      </nsb-tabs>`;
  }
}

customElements.define("nsb-project-drawer", NsbProjectDrawer);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-project-drawer": NsbProjectDrawer;
  }
}
