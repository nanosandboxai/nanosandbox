import { LitElement, css, html, type PropertyValues } from "lit";
import { emit } from "./internal/form";
import { nextFrame } from "./internal/motion";
import { tokens } from "./internal/styles";
import type { NumberDetail } from "./slider";

/**
 * `<nsb-splitter>`: a vertical separator between two regions; `value` is
 * the size (px) of the region it resizes, which the host lays out itself.
 * 8 px hit area, 1 px line, an accent grip on hover, focus and drag.
 * `role="separator"` with `aria-valuenow/min/max`, focusable. Pointer drag
 * (pointer capture), ←/→ move the line by `step` (16 px), Home/End go to
 * `min`/`max`, double-click fires `reset`. `reverse`: the region is after
 * the line (a right panel), so moving the line left grows it. Fires `input`
 * while dragging (once per frame) and `change` on drag end or a key, both
 * with `{ value }`.
 */
export class NsbSplitter extends LitElement {
  static properties = {
    value: { type: Number },
    min: { type: Number },
    max: { type: Number },
    step: { type: Number },
    reverse: { type: Boolean },
    label: {},
    dragging: { type: Boolean, reflect: true }
  };

  value = 0;
  min = 0;
  max = 10000;
  step = 16;
  reverse = false;
  /** Accessible name. */
  label = "Resize";
  dragging = false;

  private start = { x: 0, value: 0 };
  private queued = false;

  static styles = [
    tokens,
    css`
      :host {
        position: relative;
        display: block;
        flex: none;
        width: 8px;
        align-self: stretch;
        cursor: col-resize;
        touch-action: none;
        outline: none;
      }
      :host::before {
        content: "";
        position: absolute;
        left: 3.5px;
        top: 0;
        bottom: 0;
        width: 1px;
        background: var(--_border);
      }
      :host([dragging])::before {
        background: rgba(var(--_accent-rgb), 0.55);
      }
      i {
        position: absolute;
        left: 1px;
        top: 50%;
        width: 6px;
        height: 36px;
        margin-top: -18px;
        border-radius: 3px;
        background: rgba(var(--_accent-rgb), 0.55);
        opacity: 0;
        transition: opacity var(--_fast) var(--_ease);
      }
      :host(:hover) i,
      :host([dragging]) i,
      :host([data-state="hover"]) i,
      :host(:focus-visible) i,
      :host([data-state="focus"]) i {
        opacity: 1;
      }
      :host(:focus-visible) i,
      :host([data-state="focus"]) i {
        box-shadow: 0 0 0 2px var(--_focus-ring);
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute("role", "separator");
    this.setAttribute("aria-orientation", "vertical");
    if (!this.hasAttribute("tabindex")) this.tabIndex = 0;
    this.addEventListener("pointerdown", this.down);
    this.addEventListener("pointermove", this.move);
    this.addEventListener("pointerup", this.up);
    this.addEventListener("pointercancel", this.up);
    this.addEventListener("lostpointercapture", this.up);
    this.addEventListener("keydown", this.key);
    this.addEventListener("dblclick", this.reset);
  }

  protected updated(changed: PropertyValues<this>): void {
    super.updated(changed);
    this.setAttribute("aria-valuenow", String(Math.round(this.value)));
    this.setAttribute("aria-valuemin", String(this.min));
    this.setAttribute("aria-valuemax", String(this.max));
    this.setAttribute("aria-label", this.label);
  }

  private clamp(v: number): number {
    return Math.min(this.max, Math.max(this.min, Math.round(v)));
  }

  private readonly down = (e: PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    this.focus();
    this.setPointerCapture?.(e.pointerId);
    this.start = { x: e.clientX, value: this.value };
    this.dragging = true;
  };

  private readonly move = (e: PointerEvent) => {
    if (!this.dragging) return;
    const dx = (e.clientX - this.start.x) * (this.reverse ? -1 : 1);
    this.value = this.clamp(this.start.value + dx);
    if (this.queued) return;
    this.queued = true;
    nextFrame(() => {
      this.queued = false;
      if (this.dragging) emit<NumberDetail>(this, "input", { value: this.value });
    });
  };

  private readonly up = (e: PointerEvent) => {
    if (!this.dragging) return;
    this.dragging = false;
    if (this.hasPointerCapture?.(e.pointerId)) this.releasePointerCapture(e.pointerId);
    if (this.value !== this.start.value) emit<NumberDetail>(this, "change", { value: this.value });
  };

  private readonly key = (e: KeyboardEvent) => {
    const k = e.key;
    const dir = k === "ArrowRight" ? 1 : k === "ArrowLeft" ? -1 : 0;
    const next = dir ? this.value + dir * this.step * (this.reverse ? -1 : 1) : k === "Home" ? this.min : k === "End" ? this.max : null;
    if (next === null) return;
    e.preventDefault();
    const v = this.clamp(next);
    if (v === this.value) return;
    this.value = v;
    emit<NumberDetail>(this, "input", { value: v });
    emit<NumberDetail>(this, "change", { value: v });
  };

  private readonly reset = () => {
    this.dispatchEvent(new CustomEvent("reset", { bubbles: true, composed: true }));
  };

  render() {
    return html`<i part="grip"></i>`;
  }
}

customElements.define("nsb-splitter", NsbSplitter);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-splitter": NsbSplitter;
  }
}
