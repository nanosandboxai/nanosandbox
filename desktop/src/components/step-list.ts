import { css, html, nothing } from "lit";
import { plainFailure } from "../errors";
import { pullPercent, stepTime } from "../panes";
import type { StartupStep } from "../ipc/bindings/StartupStep";
import { barIcon } from "./icons";
import "@nanosandbox/ui/progress";

/** The look of a start-up's steps, in a pane of this computer and in one of an add-on's place. */
export const stepListStyles = css`
  .loading {
    position: absolute;
    inset: 0;
    display: grid;
    /* A definite row, so a long step list scrolls inside the pane. */
    grid-template-rows: minmax(0, 1fr);
    place-items: center;
    padding: 8px 10px;
    background: var(--bg-term);
    color: var(--text-muted);
    font-family: var(--sans);
  }
  /*
   * The start-up and state view: the steps sit in the middle row, the
   * same height above and below them, so they stay centred whether the
   * log (in the bottom row, scrolling) is shown or not.
   */
  .loading.centred {
    grid-template-rows: minmax(0, 1fr) minmax(0, auto) minmax(0, 1fr);
    /* One column the pane's width: a long log line scrolls, never widens it. */
    grid-template-columns: minmax(0, 1fr);
    place-items: initial;
    justify-items: center;
  }
  .centred > .startup {
    grid-row: 2;
  }
  .steps {
    font-size: var(--fs-sm);
    line-height: 2;
  }
  .steps > div {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .steps svg.i,
  .steps nsb-progress {
    flex: none;
  }
  .steps .done {
    color: var(--ok);
  }
  .steps .now,
  .steps .now nsb-progress {
    color: var(--warn);
  }
  .steps .fail {
    color: var(--err);
  }
  /* Start-up steps: icon · label · time, the running step's detail and pull bar under it. */
  /* The list scrolls when the pane is short; the error, Show log and the log stay in view. */
  /* With steps: a column as wide as its content (at most 560 px), centred, the steps left-aligned in it. */
  .startup {
    width: fit-content;
    min-width: min(320px, 100%);
    max-width: min(560px, 100%);
    max-height: 100%;
    min-height: 0;
    display: flex;
    flex-direction: column;
    line-height: 18px;
  }
  .startup .list {
    display: block;
    flex: 0 1 auto;
    min-height: 40px;
    overflow: auto;
  }
  .startup .msg,
  .startup .foot {
    flex: none;
  }
  /* No steps (a stopped sandbox, a start that failed before any step): heading, reason and actions centred. */
  .startup.bare {
    width: min(560px, 100%);
    text-align: center;
  }
  .startup.bare .foot {
    justify-content: center;
  }
  .startup .st {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto;
    column-gap: 8px;
    align-items: center;
  }
  .startup .t {
    color: var(--text-muted);
    font: var(--fs-xs) var(--mono);
    font-variant-numeric: tabular-nums;
    text-align: right;
  }
  .startup .det {
    grid-column: 2 / 4;
    /* A running step's detail changes as it runs: it never widens the column. */
    contain: inline-size;
    color: var(--text-muted);
    font: var(--fs-xs)/16px var(--mono);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .startup .st nsb-progress.bar {
    grid-column: 2 / 4;
    margin: 3px 0 4px;
    color: var(--accent);
  }
  /* The state word, a heading (not a step): no step icon. */
  .startup .head {
    display: block;
    margin-bottom: 4px;
    color: var(--text);
    font-weight: 600;
    font-size: var(--fs-md);
  }
  .startup .head.fail {
    color: var(--err);
  }
  /* A block, not a .steps > div flex row: its text then follows the column's text-align (centred when bare). */
  .startup .msg {
    display: block;
    margin: 6px 0 0;
    color: var(--err);
    font-size: var(--fs-sm);
    line-height: 16px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .startup .msg.plain {
    color: var(--text-muted);
  }
  .startup .foot {
    margin: 8px 0 0;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
`;

/** One step: icon, label and time, the running step's detail and pull bar under it. `now`: epoch ms. */
export function renderStep(step: StartupStep, now: number) {
  const icon =
    step.state === "done"
      ? barIcon("check")
      : step.state === "active"
        ? html`<nsb-progress circular plain size="16" label="In progress"></nsb-progress>`
        : step.state === "failed"
          ? barIcon("x")
          : barIcon("ring");
  const cls = step.state === "done" ? "done" : step.state === "active" ? "now" : step.state === "failed" ? "fail" : "";
  const pct = step.state === "active" ? pullPercent(step) : null;
  return html`<div class="st ${cls}" data-step=${step.id}>
    ${icon}<span>${step.label}</span><span class="t">${stepTime(step, now)}</span>
    ${step.detail ? renderDetail(step) : nothing}
    ${pct !== null ? html`<nsb-progress class="bar" value=${pct} label="Pulling image"></nsb-progress>` : nothing}
  </div>`;
}

/** A step's detail; a failed step's (the runtime's `code: message`) in plain words, the raw text in the tooltip. */
function renderDetail(step: StartupStep) {
  const detail = step.detail ?? "";
  const shown = step.state === "failed" ? plainFailure(detail) : detail;
  return html`<span class="det" title=${detail}>${shown}</span>`;
}
