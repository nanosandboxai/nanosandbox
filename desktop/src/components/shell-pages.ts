import { html, nothing } from "lit";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { MetricsEvent } from "../ipc/bindings/MetricsEvent";
import type { Project } from "../projects";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { ViewKey } from "./nsb-rail";
import type { OpenTerminalDetail } from "./nsb-sandbox-drawer";
import "./nsb-overview";
import "./nsb-sandboxes";
import "./nsb-projects";
import "./nsb-volumes";
import "./nsb-artifacts";
import "./nsb-images";
import "./nsb-secrets";
import "./nsb-environment";
import "./nsb-skills";
import "./nsb-mcp";
import "./nsb-settings";

/** What the shell hands the non-Workspace pages. */
export interface PageContext {
  capabilities: string[];
  sandboxes: SandboxRow[];
  /** The add-on's places with their sandboxes: none without one. */
  places: AddOnPlace[];
  /** The known projects, or null before they are read. */
  projects: Project[] | null;
  /** Why the projects could not be read. */
  projectsError: string | null;
  metrics: Record<string, MetricsEvent>;
  /** The Sandboxes table's visible names (metrics subscription). */
  onVisibleNames: (names: string[]) => void;
  /** A sandbox's "Open terminal". */
  onOpenTerminal: (name: string) => void;
  /** The Overview's links to other pages, and to one sandbox. */
  onNavigate: (view: ViewKey) => void;
  onOpenSandbox: (name: string) => void;
  /** The runtime's lifecycle (Settings → Runtime & storage). */
  runtimeState: RuntimeState | null;
}

/**
 * Page routing for every view but the Workspace (which the shell keeps
 * mounted so panes survive view switches). Each page fills `main`.
 */
export function renderPage(view: ViewKey, ctx: PageContext) {
  switch (view) {
    case "workspace":
      return nothing;
    case "overview":
      return html`<nsb-overview
        .places=${ctx.places}
        .sandboxes=${ctx.sandboxes}
        .projects=${ctx.projects}
        .metrics=${ctx.metrics}
        .capabilities=${ctx.capabilities}
        @nsb-visible-names=${(e: CustomEvent<string[]>) => ctx.onVisibleNames(e.detail)}
        @nsb-open-terminal=${(e: CustomEvent<OpenTerminalDetail>) => ctx.onOpenTerminal(e.detail.name)}
        @nsb-navigate=${(e: CustomEvent<ViewKey>) => ctx.onNavigate(e.detail)}
        @nsb-open-sandbox=${(e: CustomEvent<string>) => ctx.onOpenSandbox(e.detail)}
      ></nsb-overview>`;
    case "sandboxes":
      return html`<nsb-sandboxes
        .rows=${ctx.sandboxes}
        .places=${ctx.places}
        .metrics=${ctx.metrics}
        .capabilities=${ctx.capabilities}
        @nsb-visible-names=${(e: CustomEvent<string[]>) => ctx.onVisibleNames(e.detail)}
        @nsb-open-terminal=${(e: CustomEvent<OpenTerminalDetail>) => ctx.onOpenTerminal(e.detail.name)}
      ></nsb-sandboxes>`;
    case "projects":
      return html`<nsb-projects .projects=${ctx.projects} .error=${ctx.projectsError} .sandboxes=${ctx.sandboxes} .places=${ctx.places}></nsb-projects>`;
    case "images":
      return html`<nsb-images .capabilities=${ctx.capabilities}></nsb-images>`;
    case "volumes":
      return html`<nsb-volumes .capabilities=${ctx.capabilities} .sandboxes=${ctx.sandboxes}></nsb-volumes>`;
    case "artifacts":
      return html`<nsb-artifacts .sandboxes=${ctx.sandboxes}></nsb-artifacts>`;
    case "secrets":
      return html`<nsb-secrets .sandboxes=${ctx.sandboxes}></nsb-secrets>`;
    case "environment":
      return html`<nsb-environment .sandboxes=${ctx.sandboxes}></nsb-environment>`;
    case "skills":
      return html`<nsb-skills></nsb-skills>`;
    case "mcp":
      return html`<nsb-mcp></nsb-mcp>`;
    case "settings":
      return html`<nsb-settings .runtimeState=${ctx.runtimeState}></nsb-settings>`;
  }
}
