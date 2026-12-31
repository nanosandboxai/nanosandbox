import { LitElement, css, html, nothing } from "lit";
import type { SandboxDetails } from "../ipc/bindings/SandboxDetails";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { sandboxDetails } from "../ipc/client";
import { errorText, notifyError } from "../errors";
import { duration } from "../format";
import { notify } from "../notices";
import { resourcesText, tilde, whenText } from "../sandbox-drawer";
import { projectName, projectOf, repositoriesOf } from "../projects";
import { boxSizing } from "../styles/shared";
import { barIcon, barIconStyles, kitIcon } from "./icons";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/icon-button";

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
    css`
      :host {
        display: block;
        min-width: 0;
        flex: none;
      }
      dl {
        display: grid;
        grid-template-columns: 64px minmax(0, 1fr);
        gap: 6px 10px;
        align-items: baseline;
        margin: 0;
        font-size: var(--fs-sm);
      }
      dt,
      dd {
        margin: 0;
        min-width: 0;
      }
      dt {
        color: var(--text-muted);
      }
      dd {
        overflow-wrap: anywhere;
      }
      .mono {
        font: var(--fs-xs) var(--mono);
      }
      .id {
        display: flex;
        align-items: center;
        gap: 4px;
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
    const line = (name: string, value: unknown) => (value ? html`<dt>${name}</dt><dd>${value}</dd>` : nothing);
    const list = (name: string, values: readonly string[]) => line(name, values.length > 0 ? values.map((v) => html`<div class="mono">${tilde(v, home)}</div>`) : null);
    const ports = d && d.ports.length > 0 ? d.ports : (row?.ports ?? []);
    return html`<nsb-disclosure quiet heading="Details" .open=${false} persist="panel.details">${kitIcon("info", "icon")}
      <dl aria-label="Details">
        ${line("Project", project ? projectName(project) : null)}
        ${row ? line("Repositories", repositoriesOf(row).join(", ")) : nothing}
        ${row?.folders.length ? list("Folders", row.folders) : line("Folder", row?.project && !row.branch ? html`<span class="mono">${tilde(row.project, home)}</span>` : null)}
        ${line("Agent", row?.agent ? [row.agent, row.model].filter(Boolean).join(" · ") : null)}
        ${line("Size", resourcesText(d))}
        ${line("Started", row?.started_at_ms ? `${whenText(row.started_at_ms, Date.now())}${row.state === "running" ? ` · up ${duration(Date.now() - row.started_at_ms)}` : ""}` : null)}
        ${list("Ports", ports)}
        ${list("Volumes", d?.volumes ?? [])}
        ${line("Image", row?.image ? html`<span class="mono">${row.image}</span>` : null)}
        <dt>ID</dt>
        <dd class="id"><span class="mono">${this.sandbox}</span><nsb-icon-button size="sm" label="Copy ID" @click=${() => void this.copy()}>${barIcon("copy")}</nsb-icon-button></dd>
      </dl>
    </nsb-disclosure>`;
  }
}

customElements.define("nsb-panel-details", NsbPanelDetails);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-panel-details": NsbPanelDetails;
  }
}
