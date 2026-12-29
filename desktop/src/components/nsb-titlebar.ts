import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { isWindows, paletteShortcut } from "../keymap";
import { DRAG_REGION, onDragRegion, windowAction } from "../window";
import { barIcon, barIconStyles } from "./icons";
import "./nsb-notifications";
import "./nsb-window-controls";

/**
 * The 42 px bar at the window's top: our window controls (on Windows the
 * caption buttons, at the right end), the search in the middle (it opens the
 * palette) and the notifications bell. Empty space drags the window; a
 * double-click there toggles maximised. The project and New sandbox are in
 * the pages' title lines. Fires `nsb-open-palette`.
 */
export class NsbTitlebar extends LitElement {
  static properties = {
    win: { type: Boolean, reflect: true }
  };

  /** The app runs on Windows: caption buttons at the right end. */
  win = isWindows();

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      display: grid;
      /* Equal sides, so that the search stays in the window's middle. */
      grid-template-columns: minmax(max-content, 1fr) minmax(0, 430px) minmax(max-content, 1fr);
      align-items: center;
      gap: 10px;
      padding: 0 14px 0 10px;
      height: 42px;
      background: var(--bg-app);
      color: var(--text);
      font: var(--fs-md)/1.45 var(--sans);
      user-select: none;
      -webkit-user-select: none;
      min-width: 0;
      position: relative;
      z-index: 40;
    }
    /* Windows: the caption buttons touch the bar's right edge. */
    :host([win]) {
      padding-right: 0;
    }
    .side {
      display: flex;
      align-items: center;
      align-self: stretch;
      gap: 10px;
      min-width: 0;
    }
    /* Above an open menu's backdrop: the window stays closable. */
    nsb-window-controls {
      position: relative;
      z-index: 2;
    }
    .drag {
      flex: 1;
      align-self: stretch;
      min-width: 0;
    }
    .search {
      display: flex;
      align-items: center;
      gap: 9px;
      min-width: 0;
      height: 30px;
      padding: 0 11px;
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
      background: var(--bg-surface);
      color: var(--text-muted);
      font: var(--fs-sm)/1.45 var(--sans);
      text-align: left;
      white-space: nowrap;
      overflow: hidden;
      cursor: text;
    }
    .search:hover {
      border-color: var(--border-strong);
    }
    .search:focus-visible {
      border-color: var(--accent);
      outline: 0;
    }
    .search .ph {
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .search .kbd {
      margin-left: auto;
      font: var(--fs-micro) var(--mono);
    }
  `;

  constructor() {
    super();
    // A double-click on empty bar space toggles maximise (macOS convention).
    // Ours handles it on every platform, so Tauri's drag-region script (on
    // `document`) must not toggle it a second time.
    const onDouble = (e: MouseEvent) => {
      if (e.button !== 0 || e.detail !== 2 || !onDragRegion(e)) return;
      e.stopPropagation();
      if (e.type === "mousedown") {
        e.preventDefault();
        void windowAction("bar-double-click");
      }
    };
    this.addEventListener("mousedown", onDouble);
    this.addEventListener("mouseup", onDouble);
  }

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute(DRAG_REGION, "");
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  render() {
    const win = this.win;
    return html`
      <div class="side">
        ${win ? nothing : html`<nsb-window-controls></nsb-window-controls>`}
        <span class="drag" data-tauri-drag-region></span>
      </div>
      <button class="search" title="Command palette (${paletteShortcut()})" @click=${() => this.fire("nsb-open-palette", "")}>
        ${barIcon("search")}<span class="ph">Search sandboxes, files and commands</span><span class="kbd">${paletteShortcut()}</span>
      </button>
      <div class="side">
        <span class="drag" data-tauri-drag-region></span>
        <nsb-notifications></nsb-notifications>
        ${win ? html`<nsb-window-controls .win=${true}></nsb-window-controls>` : nothing}
      </div>
    `;
  }
}

customElements.define("nsb-titlebar", NsbTitlebar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-titlebar": NsbTitlebar;
  }
}
