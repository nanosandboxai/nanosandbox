import { LitElement, css, html, nothing, svg } from "lit";
import { boxSizing } from "../styles/shared";
import { watchMaximized, windowAction } from "../window";
import { call } from "../ipc/client";
import { isWindows } from "../keymap";

/** How long a press on zoom must last to toggle full screen instead. */
export const LONG_PRESS_MS = 500;

const GLYPHS = {
  close: svg`<path d="M3 3l6 6M9 3l-6 6"/>`,
  minimize: svg`<path d="M2.5 6h7"/>`,
  zoom: svg`<path d="M3 7V3h4M9 5v4H5"/>`
};

/** Windows caption glyphs (sketch 1g): 10 px, 1 px stroke. */
const CAPTION = {
  minimize: svg`<path d="M0 5.5h10"/>`,
  maximize: svg`<rect x=".5" y=".5" width="9" height="9"/>`,
  restore: svg`<rect x=".5" y="2.5" width="7" height="7"/><path d="M2.5 2.5V.5h7v7h-2"/>`,
  close: svg`<path d="M0 0l10 10M10 0L0 10"/>`
};

/**
 * The window controls at the bar's left end (Variant A of
 * design/sketches/toolbar-variants.html): three 12 px dots in macOS order —
 * close, minimise, zoom. Grey while the window is focused and the group is
 * not hovered, traffic-light colours with their glyphs (×, −, ⤢) when it is,
 * dimmed while the window is unfocused. Zoom toggles maximised; ⌥-click or a
 * long press on it toggles full screen.
 *
 * On macOS the window has the system's own traffic lights in its overlay
 * title bar (`window_native_controls`, `tauri.macos.conf.json`
 * `trafficLightPosition`): this element then draws nothing and keeps their
 * space (`native`), so macOS's zoom, Fill, tiling and full screen work as in
 * any Mac app.
 *
 * On Windows (`win`, sketch 1g) it is the caption buttons for the bar's right
 * end instead: Minimize, Maximize (Restore down while maximised) and Close,
 * 46 px wide, 10 px glyphs, Close red on hover, glyphs dimmed while the
 * window is unfocused. The Windows variant stays a button group of its own:
 * no long press, no Snap Layouts flyout.
 */
export class NsbWindowControls extends LitElement {
  static properties = {
    focused: { type: Boolean, reflect: true },
    native: { type: Boolean, reflect: true },
    win: { type: Boolean, reflect: true },
    maximized: { state: true }
  };

  /** Draw Windows caption buttons (default: the app runs on Windows). */
  win = isWindows();

  /** The window is maximised (Windows: Restore down instead of Maximize). */
  maximized = false;

  private unwatch: (() => void) | null = null;

  /** The system draws the controls (macOS): only their space is kept. */
  native = false;

  /** The window has keyboard focus (unfocused → dimmed dots). */
  focused = true;

  private pressTimer: ReturnType<typeof setTimeout> | null = null;
  private longPressed = false;
  private readonly onFocusChange = () => {
    this.focused = document.hasFocus();
  };

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      gap: 8px;
      padding: 0 4px;
      flex: none;
    }
    /* The native traffic lights' space (three 12 px buttons 8 px apart, as the dots). */
    :host([native]) {
      width: 60px;
      height: 14px;
    }
    button {
      width: 12px;
      height: 12px;
      padding: 0;
      border-radius: 50%;
      border: 1px solid rgba(255, 255, 255, 0.06);
      background: #3a3642;
      display: grid;
      place-items: center;
      cursor: default;
    }
    button:focus-visible {
      outline: 1px solid var(--border-focus);
      outline-offset: 1px;
    }
    svg {
      width: 8px;
      height: 8px;
      fill: none;
      stroke: rgba(0, 0, 0, 0.6);
      stroke-width: 1.3;
      stroke-linecap: round;
      stroke-linejoin: round;
      visibility: hidden;
    }
    :host(:not([focused])) button {
      opacity: 0.45;
    }
    :host(:hover) button,
    :host(:focus-within) button {
      opacity: 1;
    }
    :host(:hover) svg,
    :host(:focus-within) svg {
      visibility: visible;
    }
    :host(:hover) .close,
    :host(:focus-within) .close {
      background: #ff5f57;
    }
    :host(:hover) .minimize,
    :host(:focus-within) .minimize {
      background: #febc2e;
    }
    :host(:hover) .zoom,
    :host(:focus-within) .zoom {
      background: #28c840;
    }
    /* Windows caption buttons (sketch 1g). */
    :host([win]) {
      gap: 0;
      padding: 0;
      align-self: stretch;
    }
    :host([win]) button.cap {
      width: 46px;
      height: auto;
      align-self: stretch;
      border: 0;
      border-radius: 0;
      background: transparent;
      color: var(--text-subtle);
      opacity: 1;
    }
    :host([win]:not([focused])) button.cap {
      color: var(--text-muted);
      opacity: 0.6;
    }
    :host([win]) button.cap:hover {
      background: rgba(255, 255, 255, 0.08);
      color: var(--text);
      opacity: 1;
    }
    :host([win]) button.cap:active {
      background: rgba(255, 255, 255, 0.05);
    }
    :host([win]) button.cap.close:hover {
      background: #c42b1c;
      color: #fff;
    }
    :host([win]) button.cap.close:active {
      background: #b3261a;
      color: #fff;
    }
    :host([win]) button.cap:focus-visible {
      outline-offset: -2px;
    }
    :host([win]) button.cap svg {
      width: 10px;
      height: 10px;
      stroke: currentColor;
      stroke-width: 1;
      stroke-linecap: butt;
      stroke-linejoin: miter;
      visibility: visible;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.focused = document.hasFocus();
    void call<boolean>("window_native_controls").then(
      (native) => (this.native = native),
      () => (this.native = false)
    );
    window.addEventListener("focus", this.onFocusChange);
    window.addEventListener("blur", this.onFocusChange);
    if (this.win) this.unwatch = watchMaximized((m) => (this.maximized = m));
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocusChange);
    window.removeEventListener("blur", this.onFocusChange);
    this.cancelPress();
    this.unwatch?.();
    this.unwatch = null;
  }

  private cancelPress(): void {
    if (this.pressTimer !== null) clearTimeout(this.pressTimer);
    this.pressTimer = null;
  }

  private onZoomDown(e: PointerEvent): void {
    if (e.button !== 0) return;
    this.longPressed = false;
    this.cancelPress();
    this.pressTimer = setTimeout(() => {
      this.pressTimer = null;
      this.longPressed = true;
      void windowAction("fullscreen");
    }, LONG_PRESS_MS);
  }

  private onZoomClick(e: MouseEvent): void {
    this.cancelPress();
    if (this.longPressed) {
      // The long press already toggled full screen.
      this.longPressed = false;
      return;
    }
    void windowAction(e.altKey ? "fullscreen" : "zoom");
  }

  private renderWindows() {
    const max = this.maximized;
    return html`<button class="cap minimize" title="Minimize" aria-label="Minimize window" @click=${() => void windowAction("minimize")}>
        <svg viewBox="0 0 10 10" aria-hidden="true">${CAPTION.minimize}</svg></button
      ><button
        class="cap maximize"
        title=${max ? "Restore down" : "Maximize"}
        aria-label=${max ? "Restore down" : "Maximize window"}
        @click=${() => void windowAction("zoom")}
      >
        <svg viewBox="0 0 10 10" aria-hidden="true">${max ? CAPTION.restore : CAPTION.maximize}</svg></button
      ><button class="cap close" title="Close" aria-label="Close window" @click=${() => void windowAction("close")}>
        <svg viewBox="0 0 10 10" aria-hidden="true">${CAPTION.close}</svg>
      </button>`;
  }

  render() {
    if (this.win) return this.renderWindows();
    if (this.native) return nothing;
    return html`<button class="close" title="Close window" aria-label="Close window" @click=${() => void windowAction("close")}>
        <svg viewBox="0 0 12 12" aria-hidden="true">${GLYPHS.close}</svg></button
      ><button class="minimize" title="Minimise" aria-label="Minimise window" @click=${() => void windowAction("minimize")}>
        <svg viewBox="0 0 12 12" aria-hidden="true">${GLYPHS.minimize}</svg></button
      ><button
        class="zoom"
        title="Zoom (⌥-click or hold: full screen)"
        aria-label="Zoom window"
        @pointerdown=${(e: PointerEvent) => this.onZoomDown(e)}
        @pointerup=${() => this.cancelPress()}
        @pointerleave=${() => this.cancelPress()}
        @click=${(e: MouseEvent) => this.onZoomClick(e)}
      >
        <svg viewBox="0 0 12 12" aria-hidden="true">${GLYPHS.zoom}</svg>
      </button>`;
  }
}

customElements.define("nsb-window-controls", NsbWindowControls);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-window-controls": NsbWindowControls;
  }
}
