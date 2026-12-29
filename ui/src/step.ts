import { LitElement, css, html, nothing, svg } from "lit";
import { tokens } from "./internal/styles";
import "./progress";

export type StepStatus = "pending" | "running" | "done" | "warning" | "failed" | "skipped";

const WORD: Record<StepStatus, string> = {
  pending: "to do",
  running: "running",
  done: "done",
  warning: "done with a warning",
  failed: "failed",
  skipped: "waiting"
};

/** 16 px stroke glyphs on a 16 grid (monochrome, currentColor). */
const ICON: Record<Exclude<StepStatus, "running">, ReturnType<typeof svg>> = {
  pending: svg`<circle cx="8" cy="8" r="5.5" />`,
  done: svg`<path d="M3.5 8.5l3 3 6-7" />`,
  warning: svg`<path d="M8 2.5l6 11H2z" /><path d="M8 7v3M8 12h.01" />`,
  failed: svg`<path d="M4 4l8 8M12 4l-8 8" />`,
  skipped: svg`<path d="M4.5 8h7" />`
};

/**
 * `<nsb-step status="running" label="Install the runtime" detail="Copying
 * files · 40 MB of 92 MB" value="40" max="92">`: one row of a step list —
 * a 16 px status icon (pending ring, spinner, check, warning, x, dash for
 * skipped), the label, one line of detail under it and, with `value`, a
 * linear progress bar. Slotted content (a fix, a command box) sits under
 * the detail. Failed and warning tint the icon and the detail; skipped and
 * pending are muted. role=listitem; put the rows in a `role="list"`.
 */
export class NsbStep extends LitElement {
  static properties = {
    status: { reflect: true },
    label: {},
    detail: {},
    value: { type: Number },
    max: { type: Number }
  };

  status: StepStatus = "pending";
  label = "";
  detail = "";
  /** Progress (0–max) while running; unset: no bar. */
  value: number | undefined = undefined;
  max = 100;

  static styles = [
    tokens,
    css`
      :host {
        --_c: var(--_text-muted);
        display: grid;
        grid-template-columns: 16px minmax(0, 1fr);
        column-gap: 10px;
        align-items: start;
        font: var(--_fs-md)/18px var(--_sans);
        color: var(--_text);
      }
      :host([hidden]) {
        display: none;
      }
      :host([status="done"]) {
        --_c: var(--_ok);
      }
      :host([status="running"]) {
        --_c: var(--_accent);
      }
      :host([status="warning"]) {
        --_c: var(--_warn);
      }
      :host([status="failed"]) {
        --_c: var(--_err);
      }
      :host([status="pending"]) .label,
      :host([status="skipped"]) .label {
        color: var(--_text-muted);
      }
      .icon {
        width: 16px;
        height: 18px;
        display: flex;
        align-items: center;
        color: var(--_c);
      }
      svg {
        width: 16px;
        height: 16px;
        fill: none;
        stroke: currentColor;
        stroke-width: 1.6;
        stroke-linecap: round;
        stroke-linejoin: round;
      }
      .label {
        font-weight: 500;
      }
      .sr {
        position: absolute;
        width: 1px;
        height: 1px;
        overflow: hidden;
        clip-path: inset(50%);
        white-space: nowrap;
      }
      .detail {
        grid-column: 2;
        color: var(--_text-muted);
        font: var(--_fs-sm)/17px var(--_mono);
        overflow-wrap: anywhere;
      }
      :host([status="failed"]) .detail,
      :host([status="warning"]) .detail {
        color: var(--_c);
        font-family: var(--_sans);
      }
      nsb-progress.bar,
      ::slotted(*) {
        grid-column: 2;
      }
      nsb-progress.bar {
        margin: 5px 0 2px;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    if (!this.hasAttribute("role")) this.setAttribute("role", "listitem");
  }

  render() {
    const icon =
      this.status === "running"
        ? html`<nsb-progress circular plain size="14" label=${this.label}></nsb-progress>`
        : html`<svg viewBox="0 0 16 16" aria-hidden="true">${ICON[this.status] ?? ICON.pending}</svg>`;
    return html`<span class="icon" part="icon">${icon}</span>
      <span class="label" part="label">${this.label}<span class="sr">, ${WORD[this.status] ?? this.status}</span></span>
      ${this.detail ? html`<span class="detail" part="detail">${this.detail}</span>` : nothing}
      ${this.value !== undefined ? html`<nsb-progress class="bar" .value=${this.value} .max=${this.max} label=${this.label}></nsb-progress>` : nothing}
      <slot></slot>`;
  }
}

customElements.define("nsb-step", NsbStep);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-step": NsbStep;
  }
}
