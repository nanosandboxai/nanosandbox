import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { Layout } from "../ipc/bindings/Layout";
import type { WorkspaceSnapshot } from "../ipc/bindings/WorkspaceSnapshot";
import { EMPTY_SNAPSHOT, currentPane } from "../workspace";
import { barIcon, barIconStyles } from "./icons";

/** What the toolbar asks the workspace to do. */
export type BarAction =
  | { kind: "zoom"; id: number }
  | { kind: "layout"; layout: Layout }
  | { kind: "drawer" }
  | { kind: "show"; id: number };

/**
 * The Workspace toolbar (sketch `.ws-bar`): Tabs/Grid/Zoom, "N panels · M
 * hidden", the Layout menu (Tabs or the auto grid, side drawer toggle) and
 * `Show hidden (n)`. Fires `nsb-bar` (detail: BarAction).
 */
export class NsbWsBar extends LitElement {
  static properties = {
    snapshot: { attribute: false },
    drawer: { type: Boolean },
    showHidden: { state: true },
    layoutOpen: { state: true }
  };

  snapshot: WorkspaceSnapshot = EMPTY_SNAPSHOT;
  /** Whether the side drawer shows. */
  drawer = true;
  showHidden = false;
  layoutOpen = false;

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 8px 12px;
      border-bottom: 1px solid var(--border-subtle);
      position: relative;
    }
    .tabs {
      display: flex;
      gap: 2px;
    }
    .tab {
      padding: 4px 10px;
      border-radius: 6px;
      color: var(--text-muted);
      border: 0;
      background: transparent;
      font: 12px/1.45 var(--sans);
      cursor: pointer;
    }
    .tab.on {
      background: var(--bg-elevated);
      color: var(--text);
    }
    .count {
      color: var(--text-muted);
      font-size: 12px;
    }
    .r {
      margin-left: auto;
      display: flex;
      gap: 6px;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: transparent;
      color: var(--text);
      border-radius: 6px;
      padding: 5px 10px;
      font: 500 12px var(--sans);
      cursor: pointer;
      white-space: nowrap;
    }
    .btn:disabled {
      opacity: 0.5;
      cursor: default;
    }
    .kbd {
      margin-left: auto;
      font: 11px var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: 4px;
      color: var(--text-muted);
    }
    .menu {
      position: absolute;
      right: 12px;
      top: 38px;
      z-index: 6;
      min-width: 180px;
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
    .menu button:hover:enabled {
      background: var(--bg-input);
    }
    /* The check column: a check icon when on, empty space otherwise. */
    .menu .ck {
      flex: none;
      display: inline-flex;
      width: 16px;
    }
    .menu button:disabled {
      color: var(--text-subtle);
      cursor: default;
    }
  `;

  private emit(detail: BarAction): void {
    this.dispatchEvent(new CustomEvent<BarAction>("nsb-bar", { detail, bubbles: true, composed: true }));
  }

  private layoutItem(layout: Layout, label: string, title: string) {
    const on = this.snapshot.layout === layout;
    return html`<button
      role="menuitemradio"
      aria-checked=${on}
      title=${title}
      @click=${() => {
        this.layoutOpen = false;
        this.emit({ kind: "layout", layout });
      }}
    >
      <span class="ck">${on ? barIcon("check") : nothing}</span>${label}
    </button>`;
  }

  private renderLayoutMenu() {
    if (!this.layoutOpen) return nothing;
    return html`<div class="menu" role="menu">
      ${this.layoutItem("tabs", "Tabs", "One tab per pane, the active one full size (like the TUI)")}
      ${this.layoutItem("grid", "Auto grid", "Tile every pane automatically (the TUI's grid)")}
      <button
        role="menuitemcheckbox"
        aria-checked=${this.drawer}
        @click=${() => {
          this.layoutOpen = false;
          this.emit({ kind: "drawer" });
        }}
      >
        <span class="ck">${this.drawer ? barIcon("check") : nothing}</span>Side drawer <span class="kbd">/mcp</span>
      </button>
    </div>`;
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

  render() {
    const snap = this.snapshot;
    const hidden = snap.panes.filter((p) => snap.hidden.includes(p.id));
    const shown = snap.panes.length - hidden.length;
    const zoomed = snap.zoomed;
    const focused = currentPane(snap);
    const mode = (layout: Layout) => (zoomed === null && snap.layout === layout ? "on" : "");
    return html`
      <div class="tabs" role="group" aria-label="Layout">
        <button class="tab ${mode("tabs")}" aria-pressed=${mode("tabs") === "on"} @click=${() => this.emit({ kind: "layout", layout: "tabs" })}>
          Tabs
        </button>
        <button class="tab ${mode("grid")}" aria-pressed=${mode("grid") === "on"} @click=${() => this.emit({ kind: "layout", layout: "grid" })}>
          Grid
        </button>
        <button
          class="tab ${zoomed === null ? "" : "on"}"
          aria-pressed=${zoomed !== null}
          ?disabled=${focused === null}
          @click=${() => zoomed === null && focused !== null && this.emit({ kind: "zoom", id: focused })}
        >
          Zoom
        </button>
      </div>
      <span class="count">${shown} ${shown === 1 ? "panel" : "panels"} · ${hidden.length} hidden</span>
      <span class="r">
        <button
          class="btn"
          aria-haspopup="menu"
          aria-expanded=${this.layoutOpen}
          @click=${() => {
            this.showHidden = false;
            this.layoutOpen = !this.layoutOpen;
          }}
        >
          ${barIcon("layout")}Layout${barIcon("chev", "i chev")}
        </button>
        <button
          class="btn"
          ?disabled=${hidden.length === 0}
          @click=${() => {
            this.layoutOpen = false;
            this.showHidden = !this.showHidden;
          }}
        >
          Show hidden (${hidden.length})
        </button>
      </span>
      ${this.renderLayoutMenu()} ${this.renderHiddenMenu(hidden)}
    `;
  }
}

customElements.define("nsb-ws-bar", NsbWsBar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-bar": NsbWsBar;
  }
}
