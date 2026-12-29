import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { GIVEN_OPTIONS, givenError } from "../artifacts";
import { projectName } from "../new-agent";
import { recentProjects, toApiError } from "../ipc/client";
import type { Given } from "../ipc/bindings/Given";
import "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/select";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";

/**
 * Who gets a library file: every new sandbox, the ones of chosen projects
 * (the recent projects, and any the file already has), or nobody until it is
 * picked. Property `value: Given`; `change` (not composed) carries the new one.
 */
export class NsbGivenField extends LitElement {
  static properties = { value: { attribute: false }, projects: { state: true } };

  value: Given = { to: "all" };
  /** Paths of the recent projects. */
  projects: string[] = [];
  /** The chosen projects, kept while another choice is shown. */
  private paths: string[] = [];

  static styles = [
    boxSizing,
    css`
      :host {
        display: block;
        min-width: 0;
      }
      nsb-select {
        min-width: 200px;
      }
      .projects {
        display: grid;
        gap: 8px;
        max-height: 180px;
        overflow-y: auto;
        scrollbar-width: thin;
        padding: 4px 0 8px;
        font-size: var(--fs-sm);
      }
      .projects nsb-checkbox {
        min-width: 0;
      }
      .none {
        margin: 0;
        color: var(--text-muted);
      }
      .err {
        margin: 0;
        color: var(--err);
        font-size: var(--fs-xs);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    recentProjects().then(
      (list) => (this.projects = list.map((p) => p.path)),
      (err: unknown) => console.warn(`nanosb: could not list the projects: ${toApiError(err).message}`)
    );
  }

  protected willUpdate(): void {
    if (this.value.to === "projects") this.paths = this.value.paths;
  }

  private set(value: Given): void {
    this.value = value;
    this.dispatchEvent(new CustomEvent<Given>("change", { detail: value }));
  }

  private choose(to: string): void {
    if (to === "projects") this.set({ to, paths: this.paths });
    else if (to === "all" || to === "picked") this.set({ to });
  }

  private toggle(path: string, on: boolean): void {
    this.set({ to: "projects", paths: on ? [...this.paths, path] : this.paths.filter((p) => p !== path) });
  }

  private renderProjects() {
    const all = [...new Set([...this.paths, ...this.projects])].sort((a, b) => projectName(a).localeCompare(projectName(b)));
    const error = givenError(this.value);
    return html`<div class="projects" role="group" aria-label="Projects">
        ${all.map((p) => html`<nsb-checkbox title=${p} label=${projectName(p)} .checked=${live(this.paths.includes(p))} @change=${(e: Event) => this.toggle(p, (e.currentTarget as NsbCheckbox).checked)}>${projectName(p)}</nsb-checkbox>`)}
        ${all.length === 0 ? html`<p class="none">No projects yet. A project shows here once a sandbox used it.</p>` : nothing}
      </div>
      ${error && all.length > 0 ? html`<p class="err">${error}</p>` : nothing}`;
  }

  render() {
    const help = this.value.to === "picked" ? "No sandbox gets it until you choose it there" : "New sandboxes start with it. You can leave it out for one";
    // The kit controls fire their own composed change: only ours leaves.
    return html`<div @change=${(e: Event) => e.stopPropagation()}>
      <nsb-row label="Given to" help=${help}>
        <nsb-select label="Given to" .options=${GIVEN_OPTIONS} .value=${live(this.value.to)} @change=${(e: CustomEvent<{ value: string }>) => this.choose(e.detail.value)}></nsb-select>
      </nsb-row>
      ${this.value.to === "projects" ? this.renderProjects() : nothing}
    </div>`;
  }
}

customElements.define("nsb-given-field", NsbGivenField);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-given-field": NsbGivenField;
  }
}
