import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { Layout } from "../ipc/bindings/Layout";
import type { WorkspaceSnapshot } from "../ipc/bindings/WorkspaceSnapshot";
import { EMPTY_SNAPSHOT } from "../workspace";
import { barIcon, barIconStyles, type BarIconName } from "./icons";

/** What the toolbar asks the workspace to do. */
export type BarAction = { kind: "layout"; layout: Layout } | { kind: "drawer" } | { kind: "show"; id: number };

/**
 * The Workspace toolbar (ws-bar-variants.html, as chosen): on the left a
 * Tabs | Grid segmented control and `Show hidden (n)` (eye-off icon) with its menu of hidden
 * panes; on the right one icon that shows or hides the sandbox panel (the
 * side drawer, same as /mcp). Zoom lives on each pane's header, not here: a
 * zoomed workspace keeps its layout lit, and picking a layout ends the zoom.
 * Fires `nsb-bar` (detail: BarAction).
 */
export class NsbWsBar extends LitElement {
  static properties = {
    snapshot: { attribute: false },
    drawer: { type: Boolean },
    showHidden: { state: true }
  };

  snapshot: WorkspaceSnapshot = EMPTY_SNAPSHOT;
  /** Whether the side drawer shows. */
  drawer = true;
  showHidden = false;

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 6px 12px;
      border-bottom: 1px solid var(--border-subtle);
      position: relative;
    }
    .seg {
      display: inline-flex;
      gap: 2px;
      padding: 2px;
      border: 1px solid var(--border);
      border-radius: 8px;
      background: var(--bg-surface);
    }
    .tab {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      padding: 3px 10px;
      border: 0;
      border-radius: 6px;
      background: transparent;
      color: var(--text-muted);
      font: 500 12px/1.45 var(--sans);
      cursor: pointer;
    }
    .tab:hover {
      color: var(--text);
    }
    .tab.on {
      background: var(--bg-elevated);
      color: var(--text);
      box-shadow: 0 1px 2px rgba(0, 0, 0, 0.4);
    }
    .tab:focus-visible,
    .btn:focus-visible {
      outline: 1px solid var(--border-focus);
      outline-offset: 1px;
    }
    .pop {
      position: relative;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: transparent;
      color: var(--text);
      border-radius: 7px;
      padding: 4px 10px;
      font: 500 12px/1.45 var(--sans);
      cursor: pointer;
      white-space: nowrap;
    }
    .btn:disabled {
      opacity: 0.5;
      cursor: default;
    }
    .btn.icon {
      padding: 4px 6px;
      color: var(--text-muted);
    }
    .btn.icon:hover,
    .btn.icon.on {
      color: var(--text);
    }
    .btn.icon.on {
      background: var(--bg-elevated);
    }
    .r {
      margin-left: auto;
      display: flex;
      gap: 6px;
    }
    .menu {
      position: absolute;
      left: 0;
      top: calc(100% + 6px);
      z-index: 6;
      min-width: 200px;
      display: flex;
      flex-direction: column;
      padding: 4px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--bg-elevated);
      box-shadow: 0 8px 24px rgba(0, 0, 0, 0.35);
    }
    .menu button {
      display: flex;
      align-items: center;
      gap: 6px;
      text-align: left;
      border: 0;
      border-radius: 4px;
      background: transparent;
      color: var(--text);
      padding: 5px 8px;
      font: 12px var(--sans);
      cursor: pointer;
    }
    .menu button:hover {
      background: var(--bg-input);
    }
  `;

  private emit(detail: BarAction): void {
    this.dispatchEvent(new CustomEvent<BarAction>("nsb-bar", { detail, bubbles: true, composed: true }));
  }

  private renderHiddenMenu(hidden: WorkspaceSnapshot["panes"]) {
    if (!this.showHidden || hidden.length === 0) return nothing;
    return html`<div class="menu" role="menu">
      ${hidden.map(
        (p) => html`<button
          role="menuitem"
          @click=${() => {
            this.showHidden = false;
            this.emit({ kind: "show", id: p.id });
          }}
        >
          ${p.agent ?? p.sandbox} · ${p.sandbox}
        </button>`
      )}
    </div>`;
  }

  private layoutTab(layout: Layout, icon: BarIconName, label: string, title: string) {
    const on = this.snapshot.layout === layout;
    const zoomed = this.snapshot.zoomed !== null;
    return html`<button
      class="tab ${on ? "on" : ""}"
      aria-pressed=${on}
      title=${zoomed ? `${title} (ends the zoom)` : title}
      @click=${() => this.emit({ kind: "layout", layout })}
    >
      ${barIcon(icon)}${label}
    </button>`;
  }

  render() {
    const snap = this.snapshot;
    const hidden = snap.panes.filter((p) => snap.hidden.includes(p.id));
    const drawerLabel = this.drawer ? "Hide the sandbox panel (/mcp)" : "Show the sandbox panel (/mcp)";
    return html`
      <div class="seg" role="group" aria-label="Layout">
        ${this.layoutTab("tabs", "tabs", "Tabs", "One tab per pane, the active one full size (like the TUI)")}
        ${this.layoutTab("grid", "layout", "Grid", "Tile every pane automatically (the TUI's grid)")}
      </div>
      <span class="pop">
        <button
          class="btn hidden"
          aria-haspopup="menu"
          aria-expanded=${this.showHidden && hidden.length > 0}
          ?disabled=${hidden.length === 0}
          @click=${() => (this.showHidden = !this.showHidden)}
        >
          ${barIcon("eyeOff")}Show hidden (${hidden.length})
        </button>
        ${this.renderHiddenMenu(hidden)}
      </span>
      <span class="r">
        <button
          class="btn icon drawer ${this.drawer ? "on" : ""}"
          aria-label="Sandbox panel"
          aria-pressed=${this.drawer}
          title=${drawerLabel}
          @click=${() => this.emit({ kind: "drawer" })}
        >
          ${barIcon("panel")}
        </button>
      </span>
    `;
  }
}

customElements.define("nsb-ws-bar", NsbWsBar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-bar": NsbWsBar;
  }
}
