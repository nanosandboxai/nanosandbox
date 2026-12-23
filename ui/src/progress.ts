import { LitElement, css, html, nothing, svg } from "lit";
import { tokens } from "./internal/styles";

/** Circumference of the r=13 ring (32 grid). */
const RING = 2 * Math.PI * 13;

/**
 * `<nsb-progress value="62" label="Pulling image">`: a 4 px linear bar,
 * determinate with `value` (0–`max`), indeterminate without. `circular`
 * draws the 28 px ring (determinate) or a spinner (indeterminate; `size`
 * in px, default 28; `plain` drops the track). role=progressbar with
 * aria-valuenow / min / max. Reduced motion: the spinner slows, the bar
 * pulses in place.
 */
export class NsbProgress extends LitElement {
  static properties = {
    value: { type: Number },
    max: { type: Number },
    label: {},
    circular: { type: Boolean, reflect: true },
    size: { type: Number },
    plain: { type: Boolean }
  };

  /** Progress (0–max); unset: indeterminate. */
  value: number | undefined = undefined;
  max = 100;
  label = "";
  circular = false;
  /** Spinner / ring size in px. */
  size = 28;
  /** Spinner without its faint track. */
  plain = false;

  static styles = [
    tokens,
    // .bar.indet: full motion: a 35 % bar sweeps across; reduced: the bar pulses in place.
    css`
      :host {
        display: block;
        color: var(--_accent);
      }
      :host([circular]) {
        display: inline-flex;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .bar {
        position: relative;
        height: 4px;
        border-radius: 2px;
        background: var(--_border);
        overflow: hidden;
      }
      .bar i,
      .bar::before,
      .bar::after {
        position: absolute;
        inset: 0 auto 0 0;
        border-radius: 2px;
        background: currentColor;
      }
      .bar i {
        transition: width var(--_base) var(--_ease);
      }
      .bar.indet::before,
      .bar.indet::after {
        content: "";
      }
      .bar.indet::before {
        width: 35%;
        opacity: calc(1 - var(--_reduce));
        animation: sweep 1.5s var(--_ease) infinite;
      }
      .bar.indet::after {
        width: 100%;
        opacity: var(--_reduce);
        animation: pulse 1.6s linear infinite alternate;
      }
      @keyframes sweep {
        from {
          left: -35%;
        }
        to {
          left: 100%;
        }
      }
      @keyframes pulse {
        from {
          filter: opacity(0.25);
        }
        to {
          filter: opacity(0.8);
        }
      }
      svg {
        display: block;
        fill: none;
      }
      .ring {
        transform: rotate(-90deg);
        stroke-width: 3;
      }
      .ring .track {
        stroke: var(--_border);
      }
      .ring .val {
        stroke: currentColor;
        stroke-linecap: round;
        transition: stroke-dashoffset var(--_base) var(--_ease);
      }
      .spinner {
        animation: spin calc(0.9s + 1.5s * var(--_reduce)) linear infinite;
      }
      .spinner circle {
        stroke: currentColor;
        stroke-width: 2.6;
        stroke-linecap: round;
        stroke-dasharray: 38 100;
      }
      .spinner .track {
        opacity: 0.18;
        stroke-dasharray: none;
      }
      @keyframes spin {
        to {
          transform: rotate(360deg);
        }
      }
    `
  ];

  render() {
    const indet = this.value === undefined || Number.isNaN(this.value);
    const v = indet ? 0 : Math.min(this.max, Math.max(0, this.value ?? 0));
    const pct = this.max > 0 ? (v / this.max) * 100 : 0;
    const s = `width:${this.size}px;height:${this.size}px`;
    const body = !this.circular
      ? html`<div class="bar ${indet ? "indet" : ""}">${indet ? nothing : html`<i style="width:${pct}%"></i>`}</div>`
      : indet
        ? svg`<svg class="spinner" viewBox="0 0 24 24" style=${s} aria-hidden="true">${this.plain ? nothing : svg`<circle class="track" cx="12" cy="12" r="9"/>`}<circle cx="12" cy="12" r="9"/></svg>`
        : svg`<svg class="ring" viewBox="0 0 32 32" style=${s} aria-hidden="true"><circle class="track" cx="16" cy="16" r="13"/><circle class="val" cx="16" cy="16" r="13" stroke-dasharray=${RING} stroke-dashoffset=${RING * (1 - pct / 100)}/></svg>`;
    return html`<div
      role="progressbar"
      aria-label=${this.label || nothing}
      aria-valuemin="0"
      aria-valuemax=${this.max}
      aria-valuenow=${indet ? nothing : v}
    >
      ${body}
    </div>`;
  }
}

customElements.define("nsb-progress", NsbProgress);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-progress": NsbProgress;
  }
}
