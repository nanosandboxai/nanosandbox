import { LitElement, css, html, nothing, svg } from "lit";
import { boxSizing } from "../styles/shared";
import { windowAction } from "../window";
import { call } from "../ipc/client";

/** How long a press on zoom must last to toggle full screen instead. */
export const LONG_PRESS_MS = 500;

const GLYPHS = {
  close: svg`<path d="M3 3l6 6M9 3l-6 6"/>`,
  minimize: svg`<path d="M2.5 6h7"/>`,
  zoom: svg`<path d="M3 7V3h4M9 5v4H5"/>`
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
 */
export class NsbWindowControls extends LitElement {
  static properties = {
    focused: { type: Boolean, reflect: true },
    native: { type: Boolean, reflect: true }
  };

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
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener("focus", this.onFocusChange);
    window.removeEventListener("blur", this.onFocusChange);
    this.cancelPress();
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

  render() {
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
