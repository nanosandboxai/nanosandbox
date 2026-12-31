import { LitElement, css, html, nothing } from "lit";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { projectReveal } from "../ipc/client";
import { notifyError } from "../errors";
import { ago } from "../format";
import { repositorySource } from "../launch-sources";
import { OPEN_PLACE_EVENT, PLACE_VIEWS, placeState, type OpenPlaceDetail, type PlaceRow } from "../places";
import { PROJECTS_SOURCE, fixedBy, keptBy, shortAddress, thisComputer, type ProjectRow } from "../projects";
import { boxSizing } from "../styles/shared";
import { drawerStyles } from "./drawer.styles";
import { barIcon, whereIcon, whereIconStyles } from "./icons";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/tabs";

/**
 * A project beside the Projects page: what its sandboxes can start with (*Setup*), and its
 * sandboxes. The icons open it in the Workspace, launch an agent in it, change it, or delete it
 * (not a folder that its sandboxes work in). With `places` it says where the project is, and can switch it to
 * one of them or back. Fires `nsb-move-project` (detail: `{ project, place }`, two ids) and
 * `nsb-project-back` (detail: its id), `nsb-open-project` and `nsb-delete-project` (detail: its
 * id), `nsb-new-agent`, `nsb-edit-project`, `nsb-open-sandbox` (detail: a name) and `nsb-close`.
 */
export class NsbProjectDrawer extends LitElement {
  static properties = { project: { attribute: false }, sandboxes: { attribute: false }, places: { attribute: false }, tab: { state: true } };

  project: ProjectRow | null = null;
  sandboxes: SandboxRow[] = [];
  places: readonly AddOnPlace[] = [];
  tab: "setup" | "sandboxes" = "setup";

  static styles = css`
    ${boxSizing}
    ${whereIconStyles}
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
    .stay {
      color: var(--text-muted);
    }
    .move {
      display: grid;
      justify-items: start;
      gap: 8px;
      margin-top: 18px;
      padding-top: 14px;
      border-top: 1px solid var(--border);
    }
    .move p {
      margin: 0;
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
    return html`${p.away?.off ? html`<p role="status">${p.away.off}</p>` : nothing}
      <p>${p.known ? "What a new sandbox of this project can start with. You choose at each launch." : "Only its sandboxes name this folder. It becomes a project with the next one you launch here."}</p>
      <dl>
        ${this.wheres(p) ? html`<dt>Runs on</dt><dd><div class="line">${whereIcon(p.away ? "cloud" : "laptop", "")}<span>${p.away?.name ?? thisComputer()}</span></div></dd>` : nothing}
        <dt>Folders</dt>
        <dd>
          ${p.away && p.folders.length > 0 ? html`<span class="muted">Only on ${thisComputer().replace("This", "this")}, not used in ${p.away.name}</span>` : nothing}
          ${p.folders.map((f) =>
            p.away
              ? html`<div class="line stay" title=${f.path}><span class="mono">${f.path}</span></div>`
              : f.exists
              ? html`<button class="line" title="Show ${f.path}" @click=${() => void this.reveal(f.path)}><span class="mono">${f.path}</span></button>`
              : html`<div class="line" title=${f.path}><span class="mono">${f.path}</span><span class="gone">Not found</span></div>`
          )}
          ${p.folders.length === 0 ? none : nothing}
        </dd>
        <dt>Git repositories</dt>
        <dd>
          ${p.repositories.map((r) => html`<div class="line" title=${r.address}><span>${repositorySource(r, false).name}</span><span class="mono muted">${shortAddress(r.address)}${p.away?.branches[r.address] ? ` · ${p.away.branches[r.address]}` : ""}</span></div>`)}
          ${p.repositories.length === 0 ? none : nothing}
        </dd>
        <dt>Last launch</dt>
        <dd>${(p.last_used_ms > 0 ? ago(p.last_used_ms, Date.now()) : null) ?? "Never"}</dd>
      </dl>
      ${this.renderMove(p)}`;
  }

  /** Whether it can be somewhere else than here. */
  private wheres(p: ProjectRow): boolean {
    return p.away !== undefined || this.places.length > 0;
  }

  /** To a place, or back to this computer for one that moved. */
  private renderMove(p: ProjectRow) {
    if (!p.known) return nothing;
    if (p.away) {
      if (!p.moved) return nothing;
      const here = thisComputer().replace("This", "this");
      return html`<div class="move">
        <p>Use it on ${here} again with its folders. ${p.away.gone ? "" : `The project in ${p.away.name} and its sandboxes stay there.`}</p>
        <nsb-button size="sm" @click=${() => this.fire("nsb-project-back", p.id)}>Use on ${here} again</nsb-button>
      </div>`;
    }
    const places = this.places.filter((at) => at.off === null && at.projects !== undefined && at.projects_old === undefined);
    return places.map(
      (at) => html`<div class="move">
        <p>New sandboxes then run in ${at.name}, also while this computer is off. You see what goes along first.</p>
        <nsb-button size="sm" @click=${() => this.fire("nsb-move-project", { project: p.id, place: at.id })}>${barIcon("cloud")}Switch to ${at.name}</nsb-button>
      </div>`
    );
  }

  private openBox({ key, box }: PlaceRow): void {
    const view = PLACE_VIEWS.find((v) => box.can.includes(v.act))?.value;
    if (view) this.fire<OpenPlaceDetail>(OPEN_PLACE_EVENT, { key, view });
    else this.fire("nsb-navigate", "sandboxes");
  }

  private renderSandboxes(p: ProjectRow) {
    if (p.sandboxes.length + p.boxes.length === 0) return html`<p>None yet.</p>`;
    const icon = (name: "laptop" | "cloud", title: string) => (this.wheres(p) ? whereIcon(name, title) : nothing);
    return html`<ul>
      ${p.boxes.map((b) => html`<li><button class="line" @click=${() => this.openBox(b)}>${icon("cloud", b.place.name)}<span>${b.box.name}</span><span class="muted">${placeState(b).text}</span></button></li>`)}
      ${p.sandboxes.map((name) => {
        const state = this.sandboxes.find((s) => s.name === name)?.state ?? "";
        return html`<li><button class="line" @click=${() => this.fire("nsb-open-sandbox", name)}>${icon("laptop", thisComputer())}<span>${name}</span><span class="muted">${state}</span></button></li>`;
      })}
    </ul>`;
  }

  render() {
    const p = this.project;
    if (!p) return nothing;
    const [fixed, kept] = [fixedBy(p), keptBy(p)];
    const count = p.sandboxes.length + p.boxes.length;
    return html`<header>
        ${barIcon("folder")}
        <h3 title=${p.name}>${p.name}</h3>
        <nsb-icon-button label="Open workspace" tip="Open workspace" @click=${() => this.fire("nsb-open-project", p.id)}>${barIcon("open")}</nsb-icon-button>
        <nsb-icon-button label="Launch agent" tip=${p.away?.off ?? "Launch agent"} ?disabled=${p.away?.off != null} @click=${() => this.fire("nsb-new-agent", { project: p.id })}>${barIcon("plus")}</nsb-icon-button>
        <nsb-icon-button label="Edit project" tip=${fixed ?? "Edit"} ?disabled=${fixed !== null} @click=${() => this.fire("nsb-edit-project", p.id)}>${barIcon("edit")}</nsb-icon-button>
        <nsb-icon-button label="Delete project" tip=${kept ?? "Delete"} ?disabled=${kept !== null} @click=${() => this.fire("nsb-delete-project", p.id)}>${barIcon("trash")}</nsb-icon-button>
        <nsb-icon-button label="Close" tip="Close" @click=${() => this.fire("nsb-close", null)}>${barIcon("x")}</nsb-icon-button>
      </header>
      <nsb-tabs
        label="Project"
        .tabs=${[
          { value: "setup", label: "Setup" },
          { value: "sandboxes", label: "Sandboxes", ...(count > 0 ? { count } : {}) }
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
