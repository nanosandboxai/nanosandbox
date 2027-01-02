import { css, html, nothing } from "lit";
import { plainFailure } from "../errors";
import { agentName } from "../mcp";
import { pullPercent, stepTime } from "../panes";
import type { StartupStep } from "../ipc/bindings/StartupStep";
import { barIcon } from "./icons";
import "./nsb-agent-icon";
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
  .startup .top,
  .startup .msg,
  .startup .foot {
    flex: none;
  }
  /* Whose start it is: the agent's robot, the heading and the sandbox's name, centred over the steps. */
  .steps > .top {
    display: grid;
    justify-items: center;
    gap: 2px 10px;
    margin-bottom: 14px;
    text-align: center;
  }
  .top nsb-agent-icon {
    --agent-icon: 56px;
    margin-bottom: 8px;
  }
  .top .head,
  .top .who {
    max-width: 100%;
    overflow-wrap: anywhere;
  }
  .startup .top .head {
    margin: 0;
  }
  .top .who {
    color: var(--text-muted);
    font: var(--fs-xs)/16px var(--mono);
  }
  .top ~ .foot {
    justify-content: center;
  }
  .loading.centred {
    container: launch / size;
  }
  /* A low pane (a grid's): the robot beside the words leaves the height to the steps. */
  @container launch (max-height: 419px) {
    .steps > .top {
      grid-template-columns: auto minmax(0, auto);
      justify-content: center;
      justify-items: start;
      align-items: center;
      margin-bottom: 8px;
      text-align: start;
    }
    .top nsb-agent-icon {
      --agent-icon: 32px;
      grid-row: 1 / 3;
      margin: 0;
    }
  }
  /* Not even room for every step: the ones so far, as they run. */
  @container launch (max-height: 329px) {
    .startup .st.next {
      display: none;
    }
    .centred:has(.bootlog) .top {
      display: none;
    }
  }
  /* An open log takes the room of the steps to come. */
  .centred:has(.bootlog) .st.next {
    display: none;
  }
  /* Only for a screen reader. */
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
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

/** What starts: the agent by its name, or a sandbox without one. */
export function startingTitle(agent: string | null): string {
  return `Starting ${agent ? agentName(agent) : "sandbox"}`;
}

/** Over the steps of a start: the agent's robot (the plain one without an agent), what happens, and the sandbox's name. */
export function renderLaunchHead(agent: string | null, heading: string, name: string, failed = false) {
  return html`<div class="top">
    <nsb-agent-icon .agent=${agent}></nsb-agent-icon>
    <div class="head ${failed ? "fail" : ""}" role="heading" aria-level="3">${heading}</div>
    <div class="who">${name}</div>
  </div>`;
}

/**
 * What a screen reader hears of a start, in a `role="status"` of its own: it
 * changes with the step, never with a time that counts.
 */
export function launchSays(heading: string, steps: readonly StartupStep[], more: string | null = null): string {
  const at = steps.find((s) => s.state === "failed" || s.state === "active");
  return [heading, at && (at.state === "failed" ? `${at.label} failed` : at.label), more].filter(Boolean).join(". ");
}

/** Keeps the running step in sight in a list that scrolls; where the person scrolls to stays until the next step. */
export function followStep(root: ParentNode): void {
  const list = root.querySelector<HTMLElement>(".startup > .list");
  const now = list?.querySelector<HTMLElement>(".st.now");
  if (!list || !now || list.dataset.at === now.dataset.step) return;
  list.dataset.at = now.dataset.step;
  const over = now.getBoundingClientRect().bottom - list.getBoundingClientRect().bottom;
  if (over > 0) list.scrollTop += over;
}

/** The state in words, where only an icon shows it (the spinner has its own). */
const STATE_WORDS: Partial<Record<StartupStep["state"], string>> = { pending: "to come", done: "done", failed: "failed" };

/** The steps of a start, in order. `now`: epoch ms. */
export function renderSteps(steps: readonly StartupStep[], now: number) {
  return html`<div class="list" role="list">${steps.map((s) => renderStep(s, now))}</div>`;
}

/** One step: icon, label and time, the running step's detail and pull bar under it. `now`: epoch ms. */
function renderStep(step: StartupStep, now: number) {
  const icon =
    step.state === "done"
      ? barIcon("check")
      : step.state === "active"
        ? html`<nsb-progress circular plain size="16" label="In progress"></nsb-progress>`
        : step.state === "failed"
          ? barIcon("x")
          : barIcon("ring");
  const cls = step.state === "done" ? "done" : step.state === "active" ? "now" : step.state === "failed" ? "fail" : "next";
  const pct = step.state === "active" ? pullPercent(step) : null;
  return html`<div class="st ${cls}" role="listitem" data-step=${step.id}>
    ${icon}<span>${step.label}</span><span class="t">${stepTime(step, now)}</span>
    ${STATE_WORDS[step.state] ? html`<span class="sr">${STATE_WORDS[step.state]}</span>` : nothing}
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
