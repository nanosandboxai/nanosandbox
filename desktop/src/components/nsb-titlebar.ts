import { LitElement, css, html } from "lit";
import { boxSizing } from "../styles/shared";
import { isWindows } from "../keymap";
import { DRAG_REGION, onDragRegion, windowAction } from "../window";
import "./nsb-window-controls";

/**
 * The 34 px strip at the window's top: our window controls (on Windows the
 * caption buttons, at the right end). The rest of it drags the window; a
 * double-click there toggles maximised. The search and the notifications are
 * in the menu, the project and New sandbox in the pages' title lines.
 */
export class NsbTitlebar extends LitElement {
  static properties = {
    win: { type: Boolean, reflect: true }
  };

  /** The app runs on Windows: caption buttons at the right end. */
  win = isWindows();

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 0 14px 0 10px;
      height: 34px;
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
    .drag {
      flex: 1;
      align-self: stretch;
      min-width: 0;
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

  render() {
    const controls = this.win ? html`<nsb-window-controls .win=${true}></nsb-window-controls>` : html`<nsb-window-controls></nsb-window-controls>`;
    const drag = html`<span class="drag" data-tauri-drag-region></span>`;
    return this.win ? html`${drag}${controls}` : html`${controls}${drag}`;
  }
}

customElements.define("nsb-titlebar", NsbTitlebar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-titlebar": NsbTitlebar;
  }
}
