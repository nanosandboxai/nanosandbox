import { LitElement, css, html, nothing } from "lit";
import { boxSizing, buttonStyles, pageStyles } from "../styles/shared";
import type { Layout } from "../ipc/bindings/Layout";
import type { ProjectPill } from "../ipc/bindings/ProjectPill";
import type { RecentProject } from "../ipc/bindings/RecentProject";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { WorkspaceSnapshot } from "../ipc/bindings/WorkspaceSnapshot";
import { EMPTY_SNAPSHOT } from "../workspace";
import { barIcon, barIconStyles } from "./icons";
import { toolbarStyles } from "./toolbar.styles";
import "./nsb-project-switch";
import "./nsb-split-button";

/** What the toolbar asks the workspace to do. */
export type BarAction = { kind: "layout"; layout: Layout } | { kind: "drawer" } | { kind: "show"; id: number };

/**
 * The Workspace's title line: its name, the project it shows, and at the
 * right end `Show hidden (n)` with its menu of hidden panes (only while
 * there are any), Tabs | Grid, New sandbox and the button that shows or
 * hides the sandbox panel (same as /mcp). Zoom lives on each pane's header,
 * not here: a zoomed workspace keeps its layout lit, and picking a layout
 * ends the zoom. Fires `nsb-bar` (detail: BarAction).
 */
export class NsbWsBar extends LitElement {
  static properties = {
    snapshot: { attribute: false },
    drawer: { type: Boolean },
    empty: { type: Boolean },
    pill: { attribute: false },
    recent: { attribute: false },
    sandboxes: { attribute: false },
    places: { attribute: false },
    showHidden: { state: true }
  };

  snapshot: WorkspaceSnapshot = EMPTY_SNAPSHOT;
  /** Whether the side drawer shows. */
  drawer = true;
  /** There is no pane at all: only the project and New sandbox. */
  empty = false;
  /** The selected project, or null for all projects. */
  pill: ProjectPill | null = null;
  recent: RecentProject[] = [];
  /** Every sandbox (the project menu's counts). */
  sandboxes: SandboxRow[] = [];
  places: AddOnPlace[] = [];
  showHidden = false;

  static styles = [
    pageStyles,
    buttonStyles,
    toolbarStyles,
    barIconStyles,
    css`
      ${boxSizing}
      :host {
        display: block;
        position: relative;
        z-index: 6;
      }
      .seg {
        display: inline-flex;
        gap: 2px;
        padding: 3px;
        border: 1px solid var(--border);
        border-radius: var(--radius-md);
        background: var(--bg-app);
      }
      .tab {
        display: inline-flex;
        align-items: center;
        min-height: 32px;
        padding: 0 12px;
        border: 0;
        border-radius: var(--radius-sm);
        background: transparent;
        color: var(--text-subtle);
        font: 500 var(--fs-sm)/1.45 var(--sans);
        cursor: pointer;
      }
      .tab:hover {
        color: var(--text);
      }
      .tab.on {
        background: var(--wash);
        color: var(--text);
      }
      .tab:focus-visible {
        outline: 2px solid var(--focus-ring);
        outline-offset: 1px;
      }
      .pop {
        position: relative;
      }
      .menu {
        right: 0;
        width: max-content;
        min-width: 220px;
        max-width: 320px;
      }
      .pagehead {
        flex-wrap: nowrap;
      }
      .pagehead .r {
        flex-wrap: nowrap;
      }
      nsb-project-switch {
        flex: 0 1 auto;
      }
      /* A narrow window: the title gives its place to the controls. */
      @media (max-width: 1000px) {
        h2 {
          display: none;
        }
      }
    `
  ];

  private emit(detail: BarAction): void {
    this.dispatchEvent(new CustomEvent<BarAction>("nsb-bar", { detail, bubbles: true, composed: true }));
  }

  private renderHiddenMenu(hidden: WorkspaceSnapshot["panes"]) {
    if (!this.showHidden || hidden.length === 0) return nothing;
    return html`<div class="backdrop" @click=${() => (this.showHidden = false)}></div>
      <div class="menu" role="menu" aria-label="Hidden panes">
        ${hidden.map(
          (p) => html`<button
            class="it"
            role="menuitem"
            @click=${() => {
              this.showHidden = false;
              this.emit({ kind: "show", id: p.id });
            }}
          >
            <span class="n">${p.agent ?? p.sandbox}</span><span class="d">${p.sandbox}</span>
          </button>`
        )}
      </div>`;
  }

  private layoutTab(layout: Layout, label: string, title: string) {
    const on = this.snapshot.layout === layout;
    const zoomed = this.snapshot.zoomed !== null;
    return html`<button
      class="tab ${on ? "on" : ""}"
      aria-pressed=${on}
      title=${zoomed ? `${title} (ends the zoom)` : title}
      @click=${() => this.emit({ kind: "layout", layout })}
    >
      ${label}
    </button>`;
  }

  render() {
    const snap = this.snapshot;
    const hidden = snap.panes.filter((p) => snap.hidden.includes(p.id));
    const drawerLabel = this.drawer ? "Hide panel" : "Show panel";
    return html`<header class="pagehead">
      <h2>Workspace</h2>
      <nsb-project-switch .pill=${this.pill} .recent=${this.recent} .sandboxes=${this.sandboxes} .places=${this.places}></nsb-project-switch>
      <div class="r">
      ${this.empty
        ? nothing
        : html`${hidden.length === 0
              ? nothing
              : html`<span class="pop">
                  <button class="btn hidden" aria-haspopup="menu" aria-expanded=${this.showHidden} @click=${() => (this.showHidden = !this.showHidden)}>
                    Show hidden (${hidden.length})
                  </button>
                  ${this.renderHiddenMenu(hidden)}
                </span>`}
            <div class="seg" role="group" aria-label="Layout">
              ${this.layoutTab("tabs", "Tabs", "One tab per pane, the active one full size (like the TUI)")}
              ${this.layoutTab("grid", "Grid", "Tile every pane automatically (the TUI's grid)")}
            </div>`}
      <nsb-split-button></nsb-split-button>
      ${this.empty
        ? nothing
        : html`<button
            class="btn icon drawer ${this.drawer ? "on" : ""}"
            aria-label="Sandbox panel"
            aria-pressed=${this.drawer}
            title=${drawerLabel}
            @click=${() => this.emit({ kind: "drawer" })}
          >
            ${barIcon("panel")}
          </button>`}
      </div>
    </header>`;
  }
}

customElements.define("nsb-ws-bar", NsbWsBar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-bar": NsbWsBar;
  }
}
