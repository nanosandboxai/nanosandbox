import { LitElement, css, html, nothing } from "lit";
import type { SandboxDetails } from "../ipc/bindings/SandboxDetails";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { sandboxDetails } from "../ipc/client";
import { errorText, notifyError } from "../errors";
import { duration } from "../format";
import { notify } from "../notices";
import { resourcesText, tilde, whenText } from "../sandbox-drawer";
import { projectName, projectOf, repositoriesOf, thisComputer } from "../projects";
import { boxSizing } from "../styles/shared";
import { barIconStyles, whereIconStyles, whereMark } from "./icons";
import { factLine as line, factStyles, idLine, panelSection } from "./panel-parts";

/**
 * The sandbox panel's Details section: what the sandbox was made from and
 * runs with (`sandbox_details` and its row), folded until opened, remembered
 * as `panel.details`.
 */
export class NsbPanelDetails extends LitElement {
  static properties = {
    sandbox: {},
    row: { attribute: false },
    active: { type: Boolean },
    details: { state: true }
  };

  sandbox = "";
  row: SandboxRow | null = null;
  /** The view that holds it shows. */
  active = true;
  /** Null until read. */
  details: SandboxDetails | null = null;

  static styles = [
    boxSizing,
    barIconStyles,
    whereIconStyles,
    factStyles,
    css`
      :host {
        display: block;
        min-width: 0;
        flex: none;
      }
    `
  ];

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("sandbox")) this.details = null;
    // Started again it may have other limits, ports and volumes (Recreate).
    const state = (changed.get("row") as SandboxRow | null | undefined)?.started_at_ms;
    if (this.active && (changed.has("sandbox") || changed.has("active") || (changed.has("row") && state !== this.row?.started_at_ms))) void this.load();
  }

  private async load(): Promise<void> {
    const name = this.sandbox;
    if (!name) return;
    try {
      const d = await sandboxDetails(name);
      if (this.sandbox === name) this.details = d;
    } catch (err) {
      // The rows it would fill stay out.
      console.info(`nanosb: details of ${name} not read: ${errorText(err)}`);
    }
  }

  private async copy(): Promise<void> {
    try {
      await navigator.clipboard.writeText(this.sandbox);
      notify({ tone: "success", title: `Copied ${this.sandbox}`, source: "workspace-drawer" });
    } catch (err) {
      notifyError("Could not copy the ID", err, { source: "workspace-drawer" });
    }
  }

  render() {
    const { row, details: d } = this;
    const home = d?.home ?? null;
    const project = row ? projectOf(row) : null;
    const list = (name: string, values: readonly string[]) => line(name, values.length > 0 ? values.map((v) => html`<div class="mono">${tilde(v, home)}</div>`) : null);
    const ports = d && d.ports.length > 0 ? d.ports : (row?.ports ?? []);
    const rows = html`<dl aria-label="Details">
        ${line("Runs in", whereMark("laptop", thisComputer()))}
        ${line("Project", project ? projectName(project) : null)}
        ${row ? line("Repositories", repositoriesOf(row).join(", ")) : nothing}
        ${row?.folders.length ? list("Folders", row.folders) : line(row?.branch ? "Cloned from" : "Folder", row?.project ? html`<span class="mono">${tilde(row.project, home)}</span>` : null)}
        ${line("Branch", row?.branch ? html`<span class="mono">${row.branch}</span>` : null)}
        ${line("Works in", d?.workdir ? html`<span class="mono">${d.workdir}</span>` : null)}
        ${line("Agent", row?.agent ? [row.agent, row.model].filter(Boolean).join(" · ") : null)}
        ${line("Size", resourcesText(d))}
        ${line("Started", row?.started_at_ms ? `${whenText(row.started_at_ms, Date.now())}${row.state === "running" ? ` · up ${duration(Date.now() - row.started_at_ms)}` : ""}` : null)}
        ${list("Ports", ports)}
        ${list("Volumes", d?.volumes ?? [])}
        ${line("Image", row?.image ? html`<span class="mono">${row.image}</span>` : null)}
        ${list("Labels", Object.entries(row?.labels ?? {}).map(([k, v]) => `${k}=${v}`))}
        ${idLine(this.sandbox, () => void this.copy())}
      </dl>`;
    return panelSection("details", { rows });
  }
}

customElements.define("nsb-panel-details", NsbPanelDetails);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-panel-details": NsbPanelDetails;
  }
}
