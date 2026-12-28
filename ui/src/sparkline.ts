import { LitElement, css, html, svg } from "lit";
import { tokens } from "./internal/styles";

/** Drawing grid: the SVG scales to the host's width (preserveAspectRatio none). */
const W = 100;
const H = 18;
/** Room so the stroke is not clipped at the top and bottom. */
const PAD = 1.5;

/**
 * `<nsb-sparkline .values=${[…]} label="CPU, last 2 minutes">`: a tiny line
 * chart of recent samples, 18 px tall, as wide as its host. A soft fill sits
 * under the `--accent-2` line; no axes. Scaled from 0 to `max` (default: the
 * largest value). No data, or all zeros, draws a flat baseline. role=img named
 * by `label`; the value itself belongs in text beside it. It never animates
 * (an update just redraws).
 */
export class NsbSparkline extends LitElement {
  static properties = {
    values: { attribute: false },
    max: { type: Number },
    label: {}
  };

  values: number[] = [];
  /** Top of the scale; unset: the largest value. */
  max: number | undefined = undefined;
  /** Accessible name. */
  label = "";

  static styles = [
    tokens,
    css`
      :host {
        display: block;
        width: 100%;
        height: 18px;
        color: var(--_info);
      }
      :host([hidden]) {
        display: none;
      }
      svg {
        display: block;
        width: 100%;
        height: 100%;
        overflow: visible;
      }
      .line {
        fill: none;
        stroke: currentColor;
        stroke-width: 1.5;
        stroke-linejoin: round;
        stroke-linecap: round;
        vector-effect: non-scaling-stroke;
      }
      .fill {
        fill: currentColor;
        opacity: 0.14;
        stroke: none;
      }
    `
  ];

  private points(): [number, number][] {
    const data = this.values.filter((v) => Number.isFinite(v));
    const top = this.max !== undefined && Number.isFinite(this.max) ? this.max : Math.max(0, ...data);
    if (data.length === 0 || top <= 0) return [[0, H - PAD], [W, H - PAD]];
    const xs = data.length === 1 ? [0] : data.map((_, i) => (i / (data.length - 1)) * W);
    const pts = data.map((v, i): [number, number] => [xs[i], H - PAD - (Math.min(top, Math.max(0, v)) / top) * (H - 2 * PAD)]);
    return pts.length === 1 ? [pts[0], [W, pts[0][1]]] : pts;
  }

  render() {
    const pts = this.points();
    const flat = new Set(pts.map((p) => p[1])).size === 1 && pts[0][1] === H - PAD;
    const list = pts.map(([x, y]) => `${+x.toFixed(2)},${+y.toFixed(2)}`).join(" ");
    const area = `M${pts.map(([x, y]) => `${+x.toFixed(2)},${+y.toFixed(2)}`).join(" L")} L${W},${H} L0,${H} Z`;
    return html`<svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" role="img" aria-label=${this.label}>
      ${flat ? svg`` : svg`<path class="fill" d=${area}></path>`}<polyline class="line" points=${list}></polyline>
    </svg>`;
  }
}

customElements.define("nsb-sparkline", NsbSparkline);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sparkline": NsbSparkline;
  }
}
