import { LitElement, css, html, nothing } from "lit";
import { classMap } from "lit/directives/class-map.js";
import { boxSizing } from "../styles/shared";
import { shortcut } from "../keymap";
import { KeyHints, keyHint, withHint } from "../key-hints";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { HomeChoice } from "../ipc/bindings/HomeChoice";
import type { HomeInUse } from "../ipc/bindings/HomeInUse";
import type { Pane } from "../ipc/bindings/Pane";
import type { PtyExit } from "../ipc/bindings/PtyExit";
import type { StartupStep } from "../ipc/bindings/StartupStep";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { paneBootLog, paneNewConversation, paneResumeSession, paneRetry, paneStart, sandboxAction } from "../ipc/client";
import { blocked, busyReason, endsWith, snapshotLost } from "../sandboxes";
import { sandboxEnvGet, sandboxRecreate } from "../ipc/env";
import { recreateBody, recreateLabel } from "../env-vars";
import type { RecreateKeeps } from "../ipc/bindings/RecreateKeeps";
import {
  canFollowLogs,
  canOpenTerminal,
  asksHome,
  createFailed,
  isAttaching,
  isRestarting,
  isStopped,
  inTransition,
  advanceSteps,
  canStart,
  continuesConversation,
  isWebUrl,
  loadingSteps,
  paneStatusDetail,
  paneStatusText,
  pullPercent,
  shortId,
  showsPaused,
  showsHeld,
  showsStartup,
  showsStateView,
  stateHeadline,
  statusDot,
  stepTime,
  visibleSteps,
  WAITING_STEP as WAITING
} from "../panes";
import { barIcon, barIconStyles, iconButtonStyles, kitIcon } from "./icons";
import type { AgentStateDetail, NsbTerminal } from "./nsb-terminal";
import { agentWaitSteps, type AgentWait } from "../agent-ready";
import type { NsbLogView } from "./nsb-log-view";
import "./nsb-terminal";
import "./nsb-log-view";
import "./nsb-drawer-files";
import "./nsb-drawer-logs";
import type { NsbDrawerLogs } from "./nsb-drawer-logs";
import "./nsb-conversations";
import type { ConversationChoice } from "./nsb-conversations";
import { conversationChanged } from "../conversations";
import { PANE_VIEWS, SHELL_KEY, type PaneView } from "../pane-views";
import type { MenuItem } from "@nanosandbox/ui/menu";
import { notify } from "../notices";
import { errorText, notifyError, plainFailure } from "../errors";
import { renderConfirmDialog, type Confirm } from "./confirm-dialog";
import "./nsb-artifact-dialog";
import type { NsbArtifactDialog } from "./nsb-artifact-dialog";
import { dropNoteStyles, renderDropNote, type Dropped } from "./drop-note";
import { dropStyles, renderDropHere } from "./drop-here";
import { SIZE_HINT, typedPaths } from "../artifacts";
import { putArtifacts } from "../artifacts-put";
import { FileDrop } from "../file-drop";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/menu";
import "@nanosandbox/ui/progress";

/** A `Loading` step label as a start-up step (no times: the core sent none). */
function loadingStep(label: string, running: boolean): StartupStep {
  return { id: `loading:${label}`, label, state: running ? "active" : "done", started_ms: null, elapsed_ms: null, detail: null, bytes_done: null, bytes_total: null };
}

/** The note about dropped files goes on its own after this. */
const DROP_NOTE_MS = 12_000;

/** What a pane header asks the workspace to do. */
export type PaneAction = "focus" | "zoom" | "hide" | "kill";

export interface PaneActionDetail {
  id: number;
  action: PaneAction;
}

export {
  ATTACH_STEP,
  WAITING_STEP,
  canOpenTerminal,
  isWebUrl,
  loadingSteps,
  paneStatusText,
  shortId,
  statusDot
} from "../panes";

/**
 * One workspace pane (sketch `.pane` / `.ph`): header with status dot, agent,
 * short id, branch and model chips and Zoom / Hide / More icon actions, around one
 * `nsb-terminal`. Fires `nsb-pane-action` (detail: PaneActionDetail). Offers
 * detected sign-in links in a toast.
 */
export class NsbPane extends LitElement {
  /** Re-render when the shortcuts change (the hints are read at render time). */
  protected readonly hints = new KeyHints(this);

  static properties = {
    pane: { attribute: false },
    row: { attribute: false },
    homePane: { type: Boolean },
    focused: { type: Boolean, reflect: true },
    zoomed: { type: Boolean, reflect: true },
    // In the Tabs layout the tab names the pane, so its header doesn't repeat it.
    tabbed: { type: Boolean, reflect: true },
    // Reactive so a hidden headless pane stops following its logs.
    hidden: { type: Boolean, reflect: true },
    menuOpen: { state: true },
    conversationsOpen: { state: true },
    steps: { state: true },
    logOpen: { state: true },
    bootLog: { state: true },
    now: { state: true },
    recreateBlocked: { state: true },
    confirm: { state: true },
    busy: { state: true },
    agentWait: { state: true },
    agentOpening: { state: true },
    dropped: { state: true },
    capabilities: { attribute: false },
    view: { state: true },
    shellOpen: { state: true }
  };

  pane: Pane | null = null;
  /** The sandbox that uses the home this one would get has a pane too ({@link asksHome}). */
  homePane = false;
  /** The pane's sandbox as the core shows it (the Sandboxes row); null when it is not listed. */
  row: SandboxRow | null = null;
  focused = false;
  zoomed = false;
  /** Shown under a tab (Tabs layout): the header leaves the name to the tab. */
  tabbed = false;
  /** The runtime's capabilities: they say which views there are. */
  capabilities: readonly string[] = [];
  /** What the panel shows of its sandbox. */
  view: PaneView = "agent";
  /** The Shell view was opened: its session stays while another view shows. */
  shellOpen = false;
  menuOpen = false;
  /** *Conversations* (the pane's saved conversations sheet) is open. */
  conversationsOpen = false;
  /** `Loading` steps seen so far, oldest first (the step list's done items). */
  steps: string[] = [];
  /**
   * The pane's sandbox is being created again in place (Apply and recreate:
   * a running pane went back to its start-up steps): its terminal reopens
   * once the new sandbox attaches.
   */
  private recreating = false;
  /** Its sandbox was paused when last seen. */
  private wasPaused = false;
  /** Show log: the boot log under the start-up steps is expanded. */
  logOpen = false;
  /** The boot log's last lines (null: not read yet), or why it could not be read. */
  bootLog: string[] | string | null = null;
  /** Epoch ms the running step's time is drawn at (ticks while a step runs). */
  now = Date.now();
  private ticker: ReturnType<typeof setInterval> | null = null;
  /** The latest boot-log read; an older read that finishes later is dropped. */
  private bootLogSeq = 0;
  /**
   * The state view's Recreate (Retry for a failed create): null when it is
   * allowed, the reason when it is refused, undefined while unknown (hidden).
   */
  recreateBlocked: string | null | undefined = undefined;
  /** What a Recreate keeps, for its confirm. */
  private recreateKeeps: RecreateKeeps | null = null;
  /** The Recreate confirm while it is open. */
  confirm: Confirm | null = null;
  /** Start / Recreate was clicked and its answer is not back yet. */
  busy = false;
  /** The sandbox whose Recreate rule was asked for (asked once per state view). */
  private recreateAsked: string | null = null;
  /**
   * The agent the terminal just started is not ready yet (`nsb-agent-state`):
   * the start-up view stays over the terminal, ending in "Starting <agent>"
   * (null: show the terminal).
   */
  agentWait: AgentWait | null = null;
  /** The terminal's open has not answered (`nsb-agent-state` `opening`): an agent pane keeps its view meanwhile. */
  agentOpening = false;
  /** The steps of the last `Loading` (the start-up list, else the loading steps): listed above "Starting <agent>". */
  private stepsBefore: StartupStep[] = [];
  /** The pane is attaching after its start-up list was dropped by `pty_open`: {@link stepsBefore} still shows it. */
  private keptStartup = false;
  /**
   * "Stopping <agent>" / "Restarting <agent>": the heading of a stop or
   * restart, kept through a restart's attach and agent start until its
   * terminal shows.
   */
  private transitionHeading: string | null = null;
  /** The agent's display name its terminal last reported ("Codex"). */
  private agentLabel: string | null = null;

  /** What became of files dropped on the pane (the note at its top). */
  dropped: Dropped | null = null;
  private noteTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly drop: FileDrop = new FileDrop(this, {
    target: (): Element | null => (this.takesFiles() ? this.renderRoot.querySelector(".body") : null),
    onFiles: (paths) => void this.giveFiles(paths)
  });

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      container: pane / inline-size;
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      border: 1px solid var(--border);
      border-radius: var(--radius-lg);
      background: var(--bg-term);
      overflow: hidden;
      position: relative;
    }
    :host([focused]) {
      border-color: rgba(var(--accent-rgb), 0.65);
    }
    /* Tabs: the pane fills the window under the tabs, and its actions sit at the end of their line. */
    :host([tabbed]) {
      border: 0;
      border-radius: 0 0 var(--radius-lg) var(--radius-lg);
      overflow: visible;
    }
    :host([tabbed]) .ph {
      position: absolute;
      z-index: 4;
      top: -48px;
      right: 0;
      height: 47px;
      padding: 0 8px 0 10px;
      border: 0;
      border-radius: 0 var(--radius-lg) 0 0;
    }
    :host([tabbed]) .ph .act {
      padding-left: 8px;
      border-left: 1px solid var(--border);
    }
    /* The panel says these. */
    :host([tabbed]) .ph .chip:not(.state, .e) {
      display: none;
    }
    .ph {
      height: 44px;
      flex: none;
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 0 8px 0 14px;
      background: var(--bg-surface);
      border-bottom: 1px solid var(--border-subtle);
      font-size: var(--fs-md);
      min-width: 0;
    }
    .dot {
      width: 8px;
      height: 8px;
      flex: none;
      border-radius: 50%;
      background: var(--ok);
    }
    .dot.w {
      background: var(--warn);
    }
    .dot.i {
      background: var(--idle);
    }
    .dot.e {
      background: var(--err);
    }
    .n {
      flex: 0 1 auto;
      min-width: 24px;
      font-weight: 600;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .m {
      color: var(--text-muted);
      font: var(--fs-xs) var(--mono);
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .chip {
      font: var(--fs-micro) var(--mono);
      padding: 2px 8px;
      border-radius: var(--radius-full);
      border: 1px solid var(--border);
      color: var(--text-subtle);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
      max-width: 160px;
    }
    .chip.br {
      color: var(--text-muted);
    }
    .chip.e {
      color: var(--err);
    }
    /* The state chip's short words never shrink; the branch and model chips do. */
    .chip.state {
      flex: none;
      max-width: none;
    }
    .views {
      margin-left: auto;
      display: flex;
      flex: none;
      gap: 2px;
    }
    .vw {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      gap: 6px;
      height: 30px;
      min-width: 30px;
      padding: 0 7px;
      border: 0;
      border-radius: var(--radius-sm);
      background: transparent;
      color: var(--text-muted);
      font: var(--fs-sm) var(--sans);
      cursor: pointer;
    }
    .vw:hover {
      color: var(--text);
      background: rgba(var(--text-rgb), 0.08);
    }
    .vw:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: 1px;
    }
    .vw[aria-pressed="true"] {
      color: var(--text);
      background: rgba(var(--accent-rgb), 0.16);
    }
    .views + .act {
      margin-left: 0;
      padding-left: 6px;
      border-left: 1px solid var(--border-subtle);
    }
    /* Icons alone, and no branch or model (the side panel has them), when the panel is narrow. */
    @container pane (max-width: 859px) {
      .vw .w {
        display: none;
      }
    }
    @container pane (max-width: 519px) {
      .ph .chip:not(.state, .e) {
        display: none;
      }
    }
    .act {
      flex: none;
      margin-left: auto;
      display: flex;
      align-items: center;
      gap: 2px;
      color: var(--text-muted);
      position: relative;
    }
    .act button {
      border: 0;
      background: transparent;
      color: inherit;
      cursor: pointer;
      font: var(--fs-sm) var(--sans);
      padding: 0;
    }
    .act button:hover {
      color: var(--text);
    }
    ${iconButtonStyles}
    ${dropStyles}
    ${dropNoteStyles}
    /* The header's icon actions. */
    .act button.ib {
      width: 30px;
      height: 30px;
    }
    @container pane (max-width: 379px) {
      .ph {
        gap: 6px;
        padding-left: 10px;
      }
      .vw,
      .act button.ib {
        min-width: 26px;
        width: 26px;
        padding: 0;
      }
      .views,
      .act {
        gap: 0;
      }
      .ph .m {
        display: none;
      }
    }
    /* The views move into the More menu before they would squeeze the name; a state's words need room too. */
    .menu .nv {
      display: none;
    }
    @container pane (max-width: 339px) {
      .views {
        display: none;
      }
      .views + .act {
        margin-left: auto;
        padding-left: 0;
        border-left: 0;
      }
      .menu .nv {
        display: flex;
      }
    }
    @container pane (max-width: 419px) {
      .ph:has(.chip.state) .views {
        display: none;
      }
      .ph:has(.chip.state) .views + .act {
        margin-left: auto;
        padding-left: 0;
        border-left: 0;
      }
      .ph:has(.chip.state) .menu .nv {
        display: flex;
      }
    }
    .menu {
      position: absolute;
      top: calc(100% + 4px);
      right: 0;
      z-index: 5;
      min-width: 190px;
      display: flex;
      flex-direction: column;
      padding: 6px;
      border: 1px solid var(--border);
      border-radius: var(--radius-lg);
      background: var(--bg-app);
      box-shadow: var(--shadow-2);
    }
    .menu button {
      display: flex;
      align-items: center;
      gap: 8px;
      white-space: nowrap;
      text-align: left;
      min-height: 36px;
      padding: 6px 10px;
      border-radius: var(--radius-sm);
      font-size: var(--fs-md);
      color: var(--text);
    }
    .menu button.nv[aria-checked="true"] {
      background: rgba(var(--accent-rgb), 0.16);
    }
    .menu button:hover {
      background: rgba(var(--text-rgb), 0.07);
    }
    .menu button.danger {
      color: var(--err);
    }
    .menu button .i {
      flex: none;
      color: var(--text-muted);
    }
    .menu button.danger .i {
      color: currentColor;
    }
    .body {
      flex: 1;
      position: relative;
      display: flex;
      min-height: 0;
      border-radius: inherit;
      overflow: hidden;
    }
    nsb-terminal {
      flex: 1;
      /* Its own stacking context: xterm's z-indexed layers stay under the start-up overlay. */
      z-index: 0;
    }
    nsb-terminal.shell {
      position: absolute;
      inset: 0;
    }
    /* Another view shows: the session goes on, at its size. */
    .off {
      visibility: hidden;
    }
    .page {
      position: absolute;
      inset: 0;
      z-index: 1;
      display: flex;
      padding: 12px 14px;
      background: var(--bg-surface);
    }
    .page > * {
      min-width: 0;
    }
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
    /* The log opens below the block in a centred column at most 560 px wide. */
    .logrow {
      grid-row: 3;
      align-self: start;
      width: min(560px, 100%);
      max-height: 100%;
      min-height: 0;
      display: flex;
      flex-direction: column;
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
    /* Start and its menu (sketch 1f): one split button, a hairline apart. */
    .split {
      display: inline-flex;
      gap: 1px;
    }
    .split:has(nsb-menu) .start::part(control) {
      border-top-right-radius: 0;
      border-bottom-right-radius: 0;
    }
    .split .more::part(control) {
      border-top-left-radius: 0;
      border-bottom-left-radius: 0;
    }
    .bootlog {
      flex: 0 1 auto;
      min-height: 48px;
      margin: 6px 0 0;
      max-height: 100%;
      overflow: auto;
      padding: 6px 8px;
      border: 1px solid var(--border-subtle);
      border-radius: var(--radius-md);
      background: var(--bg-app);
      font: var(--fs-xs)/1.45 var(--mono);
      color: var(--text-muted);
      /* Wraps inside the column; long logs scroll in the box. */
      white-space: pre-wrap;
      overflow-wrap: anywhere;
    }
  `;

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("pane")) this.paneChanged(changed);
    const pane = this.pane;
    // A shell ends with its sandbox's run; shown again, it opens anew.
    if (this.view === "shell") this.shellOpen = true;
    if (this.shellOpen && !this.guestLives()) this.shellOpen = false;
    if (!this.views().some((v) => v.value === this.view)) this.view = "agent";
    this.syncTicker((pane !== null && showsStartup(pane) && pane.status.kind === "Loading") || this.waitingForAgent() || (pane !== null && inTransition(pane.status)));
  }

  /** The terminal is up but the agent it started is not ready yet: the start-up view stays. */
  private waitingForAgent(): boolean {
    return this.pane?.status.kind === "Connected" && !this.headless && (this.agentWait !== null || this.openingAgent());
  }

  /**
   * The core may say Connected before the open answers: a pane that runs an
   * agent (its `agent`; a shell pane has none) keeps its view until then,
   * so its terminal never shows bare.
   */
  private openingAgent(): boolean {
    return this.agentOpening && this.pane?.agent !== null && this.pane?.agent !== undefined;
  }

  /** The pane's name in a heading: its agent's product name once known, else as the header says it. */
  private headingName(): string {
    const p = this.pane;
    return this.agentLabel ?? p?.display_name ?? p?.agent ?? p?.sandbox ?? "";
  }

  /**
   * A stop or restart: its heading; a restart that is back keeps its steps
   * (the core sends none once it attaches), its attach step running, and
   * its heading until the agent's terminal shows.
   */
  private followTransition(prev: Pane | null | undefined): void {
    const status = this.pane?.status;
    if (!status) return;
    if (status.kind === "Stopping") this.transitionHeading = `Stopping ${this.headingName()}`;
    // Live again straight from a stop or restart (refused): its heading goes.
    else if (status.kind === "Connected" && prev && inTransition(prev.status)) this.transitionHeading = null;
    else if (isRestarting(status)) this.transitionHeading = `Restarting ${this.headingName()}`;
    else if (status.kind === "Loading" && isAttaching(status) && prev && isRestarting(prev.status) && prev.stopping) {
      this.stepsBefore = visibleSteps(advanceSteps(prev.stopping.steps, "attach", Date.now()));
      this.keptStartup = true;
    } else if (!(status.kind === "Loading" && isAttaching(status) && this.keptStartup) && status.kind !== "Connected") {
      this.transitionHeading = null;
    }
  }

  private paneChanged(changed: Map<PropertyKey, unknown>): void {
    const status = this.pane?.status;
    if (status?.kind !== "Loading") {
      if (this.steps.length > 0) this.steps = [];
    } else if (this.steps[this.steps.length - 1] !== status.step) {
      this.steps = [...this.steps.filter((s) => s !== status.step), status.step];
    }
    if (status?.kind === "Loading") {
      const startup = this.pane?.startup;
      const prevPane = changed.get("pane") as Pane | null | undefined;
      // pty_open goes back to Attaching terminal without the start-up list
      // (`reset_for_open`): the list the open just finished stays.
      // Also on any later snapshot while it still attaches (another pane changed).
      const keep = !startup && isAttaching(status) && ((prevPane?.status.kind === "Loading" && prevPane.startup !== null) || this.keptStartup);
      if (!keep) this.stepsBefore = startup ? visibleSteps(startup.steps) : loadingSteps(this.steps, status.step).filter((s) => s.state !== "pending").map((s) => loadingStep(s.label, s.state === "now"));
      this.keptStartup = keep;
    } else {
      this.keptStartup = false;
    }
    this.followTransition(changed.get("pane") as Pane | null | undefined);
    const prev = changed.get("pane") as Pane | null | undefined;
    const pane = this.pane;
    // A running pane back at a start-up step (not a runtime wait or reattach): its sandbox is created again.
    if (prev && prev.status.kind !== "Loading" && pane?.status.kind === "Loading" && !canOpenTerminal(pane.status) && pane.status.step !== WAITING) this.recreating = true;
    // A restart reattaches once back, even a pane that was still attaching.
    if (pane && isRestarting(pane.status)) this.recreating = true;
    const starting = pane !== null && showsStartup(pane);
    const stateView = pane !== null && showsStateView(pane);
    const transition = pane !== null && inTransition(pane.status);
    if (!starting && !stateView && !transition) {
      this.logOpen = false;
      this.bootLog = null;
    } else if (pane !== null && starting && pane.status.kind !== "Loading" && prev?.status.kind === "Loading") {
      // A failed create or Start: the log opens next to the failing step
      // (a create that failed before its sandbox existed says it has none).
      this.logOpen = true;
      void this.readBootLog();
    }
    if (!stateView) {
      this.recreateAsked = null;
      this.recreateBlocked = undefined;
    } else if (pane !== null && this.recreateAsked !== pane.sandbox) {
      this.recreateAsked = pane.sandbox;
      void this.askRecreate(pane.sandbox);
    }
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.syncTicker(false);
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    const pane = this.pane;
    if (changed.has("pane")) {
      // The pane is a named region: in the Tabs layout its header doesn't
      // show the name (the tab does), so assistive tech still gets it here.
      this.setAttribute("role", "region");
      if (pane) this.setAttribute("aria-label", `${pane.display_name ?? pane.agent ?? pane.sandbox} ${shortId(pane)}`);
      else this.removeAttribute("aria-label");
    }
    if (changed.has("row") && pane && this.row?.state === "running" && this.wasPaused) {
      // Resumed: a terminal that could not open while it was paused opens now.
      this.wasPaused = false;
      if (pane.status.kind === "Error" || pane.status.kind === "Exited") void this.reconnect({ agent: true });
    } else if (this.row?.state === "paused") this.wasPaused = true;
    if (changed.has("pane") && this.recreating && pane && canOpenTerminal(pane.status)) {
      this.recreating = false;
      // The sandbox runs again: its agent starts over on an empty terminal.
      void this.reconnect({ fresh: true, agent: true });
    }
  }

  /** Its VM is on hold while its disks are copied for a snapshot: the terminal takes no input. */
  private get held(): boolean {
    return this.pane !== null && showsHeld(this.pane, this.row);
  }

  /** Tick the running step's time (and refresh an open boot log) while starting. */
  private syncTicker(on: boolean): void {
    if (on && this.ticker === null) {
      this.now = Date.now();
      let n = 0;
      this.ticker = setInterval(() => {
        this.now = Date.now();
        // The open log follows the boot about once a second.
        if (this.logOpen && ++n % 2 === 0) void this.readBootLog();
      }, 500);
    } else if (!on && this.ticker !== null) {
      clearInterval(this.ticker);
      this.ticker = null;
    }
  }

  private async readBootLog(): Promise<void> {
    const id = this.pane?.id;
    if (id === undefined) return;
    const seq = ++this.bootLogSeq;
    const current = () => seq === this.bootLogSeq && this.pane?.id === id && this.logOpen;
    try {
      const lines = await paneBootLog(id);
      if (current()) this.bootLog = lines;
    } catch (err) {
      if (current()) this.bootLog = `Could not read the boot log: ${errorText(err)}`;
    }
  }

  /** Whether Recreate (Retry) is allowed for `sandbox` (the Apply and recreate rules). */
  private async askRecreate(sandbox: string): Promise<void> {
    this.recreateBlocked = undefined;
    this.recreateKeeps = null;
    try {
      const env = await sandboxEnvGet(sandbox);
      if (this.recreateAsked === sandbox) {
        this.recreateBlocked = env.recreate_blocked;
        this.recreateKeeps = env.recreate_keeps;
      }
    } catch (err) {
      // Recreate stays hidden; the pane's other actions still work.
      if (this.recreateAsked === sandbox) this.recreateBlocked = errorText(err);
    }
  }

  /**
   * Start: start the stopped sandbox again; the pane shows its steps and the
   * outcome. Its agent continues its last conversation unless
   * `freshConversation` (*New conversation*) or `sessionId` (a conversation
   * chosen in *Conversations*).
   */
  async start(freshConversation = false, sessionId: string | null = null): Promise<void> {
    const pane = this.pane;
    if (!pane || !this.startable(pane) || this.busy || this.ending() !== null) return;
    this.menuOpen = false;
    this.busy = true;
    try {
      await paneStart(pane.id, freshConversation, sessionId);
    } catch (err) {
      notifyError(`Could not start ${pane.sandbox}`, err, { source: "pane" });
    } finally {
      this.busy = false;
    }
  }

  /** Retry a failed create: remove what it left and create it again from its request, in this pane; `home`: the answer to {@link renderHomeQuestion}. */
  private async retry(home: HomeChoice | null = null): Promise<void> {
    const pane = this.pane;
    if (!pane || !createFailed(pane) || this.busy) return;
    this.busy = true;
    try {
      await paneRetry(pane.id, home);
    } catch (err) {
      notifyError(`Could not retry ${pane.sandbox}`, err, { source: "pane" });
    } finally {
      this.busy = false;
    }
  }

  /** Recreate: create the stopped sandbox again in this pane, from its saved settings. */
  private async recreate(): Promise<void> {
    const pane = this.pane;
    if (!pane || this.busy || this.ending() !== null) return;
    this.busy = true;
    try {
      await sandboxRecreate(pane.sandbox, this.recreateKeeps?.loses ?? null);
    } catch (err) {
      notifyError(`Could not recreate ${pane.sandbox}`, err, { source: "pane" });
    } finally {
      this.busy = false;
    }
  }

  /** Whether Start is offered. A sandbox with a damaged disk starts no more: Recreate replaces it. */
  private startable(pane: Pane): boolean {
    return canStart(pane) && this.recreateKeeps?.disk !== "Replaced";
  }

  /** Resume the paused sandbox; its terminal goes on where it was. */
  private async resume(): Promise<void> {
    const pane = this.pane;
    if (!pane || this.busy) return;
    this.menuOpen = false;
    this.busy = true;
    try {
      await sandboxAction(pane.sandbox, "resume");
      this.focusFromView();
    } catch (err) {
      notifyError(`Could not resume ${pane.sandbox}`, err, { source: "pane" });
    } finally {
      this.busy = false;
    }
  }

  private askRecreateConfirm(): void {
    const name = this.pane?.display_name ?? this.pane?.sandbox ?? "";
    this.confirm = {
      title: `Recreate ${name}?`,
      body: `${recreateBody(this.recreateKeeps)}${snapshotLost(this.row)}`,
      ends: endsWith(this.row),
      label: recreateLabel(this.recreateKeeps),
      run: () => this.recreate()
    };
  }

  private confirmClosed(ok: boolean): void {
    const c = this.confirm;
    this.confirm = null;
    if (ok && c) void c.run();
  }

  private toggleLog(): void {
    this.logOpen = !this.logOpen;
    if (this.logOpen) void this.readBootLog();
    else {
      this.bootLogSeq++;
      this.bootLog = null;
    }
  }

  private get terminal(): NsbTerminal | null {
    return this.renderRoot.querySelector("nsb-terminal:not(.shell)");
  }

  private get shell(): NsbTerminal | null {
    return this.renderRoot.querySelector("nsb-terminal.shell");
  }

  /** The views its sandbox has: a headless pane's own view is its log already. */
  private views(): typeof PANE_VIEWS {
    const pane = this.pane;
    if (!pane || createFailed(pane)) return PANE_VIEWS.slice(0, 1);
    return PANE_VIEWS.filter((v) => (v.cap === null || this.capabilities.includes(v.cap)) && !(v.value === "logs" && this.headless));
  }

  /** Its sandbox runs (paused too), whatever its agent's terminal does: a shell and its files can be asked for. */
  private guestLives(): boolean {
    const pane = this.pane;
    if (!pane || createFailed(pane) || this.ending() !== null) return false;
    const { status } = pane;
    if (status.kind === "Stopped" || inTransition(status) || (status.kind === "Loading" && !isAttaching(status))) return false;
    // Connected says so itself, while its row may still be the one before a start.
    return status.kind === "Connected" || !this.row || !["stopped", "error", "starting", "restarting"].includes(this.row.state);
  }

  /** Show `view`; a terminal takes the focus. */
  async show(view: PaneView): Promise<void> {
    this.menuOpen = false;
    this.view = view;
    if (!this.focused) this.act("focus");
    await this.updateComplete;
    if (view === "agent" || view === "shell") this.focusTerminal();
  }

  private get logView(): NsbLogView | null {
    return this.renderRoot.querySelector("nsb-log-view");
  }

  /** Headless panes (no exec PTY) show the sandbox's logs read-only. */
  private get headless(): boolean {
    return this.pane?.mode === "Headless";
  }

  /**
   * Why nothing can be started, opened or recreated here now: the app stops
   * or removes the sandbox, or its row says it still does while the pane's
   * own status has not caught up (or the other way round). A stopped pane
   * whose sandbox starts or restarts again (from the table, the CLI) too.
   */
  private ending(): string | null {
    const row = this.row;
    if (row && (row.state === "stopping" || row.state === "removing")) return busyReason(row);
    if (row && this.pane && isStopped(this.pane) && (row.state === "starting" || row.state === "restarting")) return blocked("restart", row);
    return this.pane?.status.kind === "Stopping" ? `${this.pane.sandbox} is stopping` : null;
  }

  private act(action: PaneAction): void {
    const id = this.pane?.id;
    if (id === undefined) return;
    this.menuOpen = false;
    this.dispatchEvent(
      new CustomEvent<PaneActionDetail>("nsb-pane-action", { detail: { id, action }, bubbles: true, composed: true })
    );
  }

  /** Give the terminal keyboard focus. */
  focusTerminal(): void {
    if (this.view === "shell") this.shell?.focusTerminal();
    else if (this.view === "agent") this.terminal?.focusTerminal();
  }

  /**
   * `/reconnect`: reopen the terminal session. None for a failed create (its
   * sandbox does not exist) or a stopped sandbox (it offers Start instead).
   * In the Shell view that is the shell's, unless the `agent`'s is meant.
   */
  reconnect(opts: { fresh?: boolean; agent?: boolean } = {}): Promise<void> {
    if (this.pane && createFailed(this.pane)) return Promise.resolve();
    // A stop or restart under way: its terminal is reattached (or the pane stopped) by it.
    if (this.ending() !== null) return Promise.resolve();
    if (this.pane && (this.pane.status.kind === "Stopping" || isRestarting(this.pane.status))) return Promise.resolve();
    if (this.pane && isStopped(this.pane)) {
      const pane = this.pane;
      notify({
        tone: "info",
        title: `${pane.sandbox} is not running`,
        detail: this.startable(pane) ? "Start it to open its terminal again." : "Recreate it to open a terminal again.",
        action: this.startable(pane) ? { label: "Start", run: () => void this.start() } : undefined,
        source: "pane"
      });
      return Promise.resolve();
    }
    if (this.row?.state === "paused") {
      const name = this.pane?.sandbox ?? "";
      notify({ tone: "info", title: `${name} is paused`, detail: "Resume it to use its terminal.", action: { label: "Resume", run: () => void this.resume() }, source: "pane" });
      return Promise.resolve();
    }
    if (this.row?.state === "held") {
      this.saySnapshot();
      return Promise.resolve();
    }
    if (this.view === "shell" && !opts.agent) return this.shell?.reconnect(opts) ?? Promise.resolve();
    if (this.headless) return this.logView?.restart() ?? Promise.resolve();
    return this.terminal?.reconnect(opts) ?? Promise.resolve();
  }

  /** *New conversation*: reopen the running agent's terminal on a new conversation (its last one stays on disk). */
  private async newConversation(): Promise<void> {
    const pane = this.pane;
    this.menuOpen = false;
    if (!pane || this.ending() !== null) return;
    try {
      await paneNewConversation(pane.id);
    } catch (err) {
      notifyError("Could not start a new conversation", err, { source: "pane" });
      return;
    }
    this.view = "agent";
    await this.reconnect({ fresh: true, agent: true });
    conversationChanged(pane.id);
  }

  /** *Conversations*: open the pane's saved conversations. */
  private openConversations(): void {
    this.menuOpen = false;
    this.conversationsOpen = true;
  }

  /**
   * A conversation chosen in *Conversations* (`null`: a new one). A running
   * pane reopens its terminal on it; a stopped one starts its sandbox on it.
   */
  private async onConversation(choice: ConversationChoice): Promise<void> {
    this.conversationsOpen = false;
    await this.switchConversation(choice.sessionId);
  }

  /**
   * Switch this pane to the saved conversation `id` (`null`: a new one): a
   * running pane reopens its terminal on it (its agent restarts), a
   * stopped one starts its sandbox on it. Used by the Conversations sheet
   * and the sandbox panel's Sessions; says so through
   * `CONVERSATION_CHANGED_EVENT` when done.
   */
  async switchConversation(id: string | null): Promise<void> {
    const pane = this.pane;
    if (!pane || this.ending() !== null) return;
    if (isStopped(pane)) {
      try {
        await (id === null ? this.start(true) : this.start(false, id));
      } finally {
        conversationChanged(pane.id);
      }
      return;
    }
    if (id === null) {
      // New conversation says so itself (also from the pane menu).
      await this.newConversation();
      return;
    }
    try {
      await paneResumeSession(pane.id, id);
      this.view = "agent";
      await this.reconnect({ fresh: true, agent: true });
    } catch (err) {
      notifyError("Could not open the conversation", err, { source: "pane" });
    } finally {
      conversationChanged(pane.id);
    }
  }

  /** The stopped pane's Start menu: what Start does, a new conversation, or one to choose. */
  private startItems(): MenuItem[] {
    return [
      { value: "continue", label: "Continue last conversation", icon: kitIcon("play") },
      { value: "new", label: "New conversation", icon: kitIcon("plus") },
      { value: "choose", label: "Choose conversation", icon: kitIcon("chat") }
    ];
  }

  private onStartMenu(value: string): void {
    if (value === "continue") void this.start();
    else if (value === "new") void this.start(true);
    else if (value === "choose") this.openConversations();
  }

  /** `/copy`: copy the terminal's text to the clipboard. */
  async copy(): Promise<void> {
    const shown = {
      agent: () => (this.headless ? this.logView?.text() : this.terminal?.bufferText()),
      shell: () => this.shell?.bufferText(),
      logs: () => this.renderRoot.querySelector<NsbDrawerLogs>("nsb-drawer-logs")?.text(),
      files: () => ""
    };
    const text = shown[this.view]() ?? "";
    await navigator.clipboard.writeText(text);
  }

  /** Files can be put into the sandbox now. */
  private takesFiles(): boolean {
    const pane = this.pane;
    // The Files view puts them into the folder it shows.
    if (!pane || this.view === "files" || createFailed(pane) || showsPaused(pane, this.row) || this.held) return false;
    return this.headless ? canFollowLogs(pane.status) : canOpenTerminal(pane.status);
  }

  /** Plain text run from the palette, sent like the TUI does (with Enter). */
  sendText(text: string): void {
    // A headless pane is read-only.
    if (this.headless) return;
    if (this.pane && showsPaused(this.pane, this.row)) {
      // Says so, with Resume; nothing is sent.
      void this.reconnect();
      return;
    }
    if (this.held) {
      this.saySnapshot();
      return;
    }
    this.terminal?.sendText(`${text}\r`);
  }

  /** Type guest paths at the prompt, never an Enter; false when no terminal takes them now. */
  typePaths(paths: string[]): boolean {
    const terminal = this.headless ? null : this.terminal;
    if (!terminal?.ready || this.held) return false;
    terminal.sendText(typedPaths(paths));
    this.view = "agent";
    terminal.focusTerminal();
    return true;
  }

  /** Files dropped on the pane: into the sandbox, then their paths at the prompt. */
  async giveFiles(paths: string[]): Promise<void> {
    const pane = this.pane;
    if (!pane || (this.dropped?.busy ?? 0) > 0) return;
    this.keepNote();
    this.dropped = { busy: paths.length, paths: [], typed: false, error: "" };
    try {
      const there = await putArtifacts(pane.sandbox, [], paths);
      if (this.pane?.id !== pane.id) return;
      this.dropped = { busy: 0, paths: there, typed: this.typePaths(there), error: "" };
      this.noteTimer = setTimeout(() => (this.dropped = null), DROP_NOTE_MS);
    } catch (err) {
      if (this.pane?.id === pane.id) this.dropped = { busy: 0, paths: [], typed: false, error: errorText(err) };
    }
  }

  /** The note stays until it is closed. */
  private keepNote(): void {
    if (this.noteTimer !== null) clearTimeout(this.noteTimer);
    this.noteTimer = null;
  }

  private closeNote(): void {
    this.keepNote();
    this.dropped = null;
  }

  private keepInLibrary(path: string): void {
    this.closeNote();
    if (this.pane) void this.renderRoot.querySelector<NsbArtifactDialog>("nsb-artifact-dialog")?.openKeep(this.pane.sandbox, path);
  }

  private saySnapshot(): void {
    notify({ tone: "info", title: `A snapshot of ${this.pane?.sandbox ?? "the sandbox"} is being taken`, detail: "Its terminal takes no input until it is done. Nothing was sent.", source: "pane" });
  }

  /** A sign-in link in the output: offer it (it stays until dismissed: it has an action). */
  private onAuthUrl(url: string): void {
    const who = this.pane?.agent ?? this.pane?.sandbox;
    notify({
      tone: "info",
      title: "Sign-in link detected",
      subject: who,
      link: url,
      action: { label: "Open in browser", run: () => void this.open(url) },
      source: "pane"
    });
  }

  private async open(url: string): Promise<void> {
    if (!isWebUrl(url)) return;
    try {
      await openUrl(url);
    } catch (err) {
      notifyError("Could not open the browser", err, { action: { label: "Copy link", run: () => void this.copyUrl(url) }, source: "pane" });
    }
  }

  private async copyUrl(url: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(url);
      notify({ tone: "success", title: "Link copied to the clipboard", source: "pane" });
    } catch (err) {
      notifyError("Could not copy the link", err, { source: "pane" });
    }
  }

  private async copyOutput(): Promise<void> {
    this.menuOpen = false;
    try {
      await this.copy();
      notify({ tone: "success", title: "Copied the pane's output to the clipboard", source: "pane" });
    } catch (err) {
      notifyError("Could not copy the pane's output", err, { source: "pane" });
    }
  }

  private renderMenu() {
    if (!this.menuOpen) return nothing;
    const pane = this.pane;
    const failed = pane !== null && createFailed(pane);
    const stopped = pane !== null && isStopped(pane);
    // Not while a stop or restart is under way (it reattaches by itself).
    const acting = (this.row ? busyReason(this.row) : null) ?? this.ending() ?? (pane !== null && isRestarting(pane.status) ? `${pane.sandbox} is restarting` : null);
    const settling = acting !== null;
    const paused = pane !== null && showsPaused(pane, this.row);
    // While the app stops or restarts it, until that takes too long. (A
    // stopped pane's Kill only closes it.)
    const noKill = this.row?.overdue || this.row?.state === "starting" ? null : acting;
    // Reconnect only while the sandbox runs (its terminal dropped); a stopped one offers Start.
    return html`<div class="menu" role="menu">
      ${this.renderViewItems()}
      ${stopped && !settling
        ? pane !== null && this.startable(pane)
          ? html`<button role="menuitem" @click=${() => void this.start()}>${barIcon("play")}Start</button>`
          : nothing
        : failed || settling
          ? nothing
          : paused
            ? html`<button role="menuitem" ?disabled=${this.busy || this.row?.state === "resuming"} @click=${() => void this.resume()}>${barIcon("play")}Resume</button>`
          : html`<button role="menuitem" @click=${() => {
                this.menuOpen = false;
                void this.reconnect();
              }}>${barIcon("refresh")}Reconnect</button>
              ${pane !== null && continuesConversation(pane)
                ? html`<button role="menuitem" @click=${() => void this.newConversation()}>${barIcon("plus")}New conversation</button>
                    <button role="menuitem" @click=${() => this.openConversations()}>${barIcon("chat")}Conversations</button>`
                : nothing}`}
      ${this.view === "files" ? nothing : html`<button role="menuitem" @click=${() => void this.copyOutput()}>${barIcon("copy")}Copy output</button>`}
      <button role="menuitem" class="danger" ?disabled=${noKill !== null} title=${noKill ?? nothing} @click=${() => this.act("kill")}>${barIcon("x")}Kill</button>
    </div>`;
  }

  /** The views of its sandbox, at the end of the bar (words when there is room, their icons else). */
  private renderViews() {
    const views = this.views();
    if (views.length < 2) return nothing;
    return html`<span class="views" role="group" aria-label="View">
      ${views.map(
        (v) => html`<button class="vw" aria-pressed=${this.view === v.value ? "true" : "false"} aria-label=${v.label} title=${v.label} @click=${() => void this.show(v.value)}>${barIcon(v.icon)}<span class="w">${v.label}</span></button>`
      )}
    </span>`;
  }

  /** The views again, in the More menu of a panel that is too narrow for them in its bar. */
  private renderViewItems() {
    const views = this.views();
    if (views.length < 2) return nothing;
    return views.map(
      (v) => html`<button role="menuitemradio" class="nv" aria-checked=${this.view === v.value ? "true" : "false"} @click=${() => {
          this.menuOpen = false;
          void this.show(v.value);
        }}>${barIcon(v.icon)}${v.label}</button>`
    );
  }

  /** The view that shows, over the agent's terminal (which keeps its session and its size). */
  private renderView(pane: Pane, paused: boolean) {
    const on = this.view;
    const shell = this.shellOpen
      ? html`<nsb-terminal
          class=${classMap({ shell: true, off: on !== "shell" })}
          .sandbox=${pane.sandbox}
          .paneId=${pane.id + SHELL_KEY}
          .active=${!paused && !this.held}
          .paused=${paused || this.held}
          @focusin=${() => !this.focused && this.act("focus")}
          @nsb-auth-url=${(e: CustomEvent<string>) => this.onAuthUrl(e.detail)}
          @nsb-open-url=${(e: CustomEvent<string>) => void this.open(e.detail)}
          @nsb-pty-exit=${(e: CustomEvent<PtyExit>) => this.shellEnded(e)}
          @nsb-pty-error=${(e: CustomEvent<ApiError>) => e.stopPropagation()}
        ></nsb-terminal>`
      : nothing;
    // Logs are kept by a stopped sandbox too; a shell and the files need it to run.
    const ready = this.guestLives() && !paused && !this.held;
    return html`${shell}
      ${on === "logs" ? html`<div class="page"><nsb-drawer-logs .sandbox=${pane.sandbox}></nsb-drawer-logs></div>` : nothing}
      ${on === "files" && ready ? html`<div class="page"><nsb-drawer-files .sandbox=${pane.sandbox} .capabilities=${[...this.capabilities]}></nsb-drawer-files></div>` : nothing}
      ${on === "agent" || (on !== "logs" && !ready) ? this.renderSteps(pane) : nothing}`;
  }

  /** `exit` in the shell closes it: back to the agent. A lost one stays, with what it said. */
  private shellEnded(e: CustomEvent<PtyExit>): void {
    e.stopPropagation();
    if (e.detail.code === null) return;
    this.shellOpen = false;
    if (this.view === "shell") void this.show("agent");
  }

  private renderChips(pane: Pane) {
    const headless = pane.mode === "Headless";
    if (showsPaused(pane, this.row))
      return html`${pane.branch ? html`<span class="chip br">${pane.branch}</span>` : nothing}
        ${pane.model ? html`<span class="chip">${pane.model}</span>` : nothing}
        ${headless ? html`<span class="chip">headless</span>` : nothing}
        <span class="chip state" title="The sandbox is paused">${this.row?.state === "resuming" ? "Resuming" : "Paused"}</span>`;
    const snapshot = this.row?.state === "snapshotting" || this.row?.state === "held" ? html`<span class="chip state" title="A snapshot of the sandbox is being taken">Snapshotting</span>` : nothing;
    // Short state words only; the detail is in the body and the chip's tooltip.
    if (pane.status.kind === "Loading" && !(headless && isAttaching(pane.status)))
      return html`<span class="chip state" title=${paneStatusDetail(pane.status)}>${paneStatusText(pane.status)}</span>`;
    // It waits for the user, nothing failed.
    if (asksHome(pane)) return html`${pane.model ? html`<span class="chip">${pane.model}</span>` : nothing}<span class="chip state">Waiting for you</span>`;
    // A headless pane shows its exit in the output; an interactive one in the header.
    const failed = pane.status.kind === "Error" || (pane.status.kind === "Stopped" && pane.status.failed);
    const status =
      pane.status.kind === "Error" || pane.status.kind === "Stopping" || pane.status.kind === "Stopped" || (pane.status.kind === "Exited" && !headless)
        ? html`<span class="chip state ${failed ? "e" : ""}" title=${paneStatusDetail(pane.status)}>${paneStatusText(pane.status)}</span>`
        : nothing;
    return html`
      ${pane.branch ? html`<span class="chip br">${pane.branch}</span>` : nothing}
      ${pane.model ? html`<span class="chip">${pane.model}</span>` : nothing}
      ${headless ? html`<span class="chip">headless</span>` : nothing}
      ${status} ${snapshot}
    `;
  }

  private renderStartupStep(step: StartupStep) {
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
      ${icon}<span>${step.label}</span><span class="t">${stepTime(step, this.now)}</span>
      ${step.detail ? this.renderDetail(step) : nothing}
      ${pct !== null ? html`<nsb-progress class="bar" value=${pct} label="Pulling image"></nsb-progress>` : nothing}
    </div>`;
  }

  /** A step's detail; a failed step's (the runtime's `code: message`) in plain words, the raw text in the tooltip. */
  private renderDetail(step: StartupStep) {
    const detail = step.detail ?? "";
    const shown = step.state === "failed" ? plainFailure(detail) : detail;
    return html`<span class="det" title=${detail}>${shown}</span>`;
  }

  /** What a stopped pane says under its headline: the reason in plain words, else how it stopped. */
  private renderStoppedMsg(pane: Pane) {
    if (pane.status.kind !== "Stopped") return nothing;
    const { reason, code, failed } = pane.status;
    // (In red only when it failed.)
    if (reason) return html`<div class="msg ${failed ? "" : "plain"}" title=${reason}>${plainFailure(reason)}</div>`;
    const how = code !== null && code !== 0 ? `The sandbox stopped (exit code ${code}).` : "The sandbox is not running.";
    return html`<div class="msg plain">${how}</div>`;
  }

  /**
   * The state view's actions. A failed create (before or after its spawn):
   * Retry (always, primary). A stopped sandbox: Start when it can be
   * started again (it once ran and has its mounts), Recreate when the Apply
   * and recreate rules allow it (primary when there is no Start). Then Show
   * log and Close pane.
   */
  private renderActions(pane: Pane) {
    const stateView = showsStateView(pane);
    // The app still stops, removes or starts it: nothing can be asked of it yet.
    const off = this.ending();
    // Close pane is a Kill: a starting sandbox takes it.
    const noClose = this.row?.state === "starting" ? null : off;
    const failedCreate = createFailed(pane);
    const start = stateView && this.startable(pane);
    const recreate = stateView && !failedCreate && this.recreateBlocked === null;
    return html`<div class="foot">
      ${start
        ? html`<span class="split"
            ><nsb-button class="start" variant="filled" size="sm" ?loading=${this.busy} ?disabled=${this.busy || off !== null} title=${off ?? nothing} @click=${() => void this.start()}>Start</nsb-button
            >${continuesConversation(pane)
              ? html`<nsb-menu label="Start" .items=${this.startItems()} @select=${(e: CustomEvent<{ value: string }>) => this.onStartMenu(e.detail.value)}
                  ><nsb-button slot="trigger" class="more" variant="filled" size="sm" icon-only label="More ways to start" ?disabled=${this.busy || off !== null} title=${off ?? nothing}
                    >${barIcon("chev")}</nsb-button
                  ></nsb-menu
                >`
              : nothing}</span
          >`
        : nothing}
      ${failedCreate
        ? html`<nsb-button variant="filled" size="sm" ?loading=${this.busy} ?disabled=${this.busy || off !== null} title=${off ?? nothing} @click=${() => void this.retry()}>Retry</nsb-button>`
        : nothing}
      ${recreate
        ? html`<nsb-button variant=${start ? "outline" : "filled"} size="sm" ?disabled=${this.busy || off !== null} title=${off ?? nothing} @click=${() => this.askRecreateConfirm()}>Recreate</nsb-button>`
        : nothing}
      <nsb-button class="log" variant="ghost" size="sm" aria-expanded=${this.logOpen ? "true" : "false"} @click=${() => this.toggleLog()}
        >${this.logOpen ? "Hide log" : "Show log"}</nsb-button
      >
      ${stateView ? html`<nsb-button variant="ghost" size="sm" ?disabled=${noClose !== null} title=${noClose ?? nothing} @click=${() => this.act("kill")}>Close pane</nsb-button>` : nothing}
    </div>`;
  }

  /** The home this sandbox would get is in use: who uses it, and the ways to go on. Nothing failed, so no steps and no log. */
  private renderHomeQuestion(pane: Pane, home: HomeInUse) {
    const by = home.by;
    const off = this.ending();
    const disabled = this.busy || off !== null;
    return html`<div class="loading centred" role="status">
      <div class="steps startup bare">
        <div class="head" role="heading" aria-level="3">${stateHeadline(pane)}</div>
        <div class="msg plain">${by ?? "Another sandbox"} is using it. Only one sandbox can use it at a time. A copy has the same files, and what changes there stays in the copy.</div>
        <div class="foot home">
          <nsb-button variant="filled" size="sm" ?disabled=${disabled} title=${off ?? nothing} @click=${() => void this.retry("copy")}>Use a copy</nsb-button>
          <nsb-button variant="outline" size="sm" ?disabled=${disabled} title=${off ?? nothing} @click=${() => void this.retry("off")}>Start empty</nsb-button>
          ${by && this.homePane
            ? html`<nsb-button variant="outline" size="sm" @click=${() => this.dispatchEvent(new CustomEvent<string>("nsb-open-pane", { detail: by, bubbles: true, composed: true }))}>Open ${by}</nsb-button>`
            : nothing}
          <nsb-button variant="ghost" size="sm" ?disabled=${off !== null} title=${off ?? nothing} @click=${() => this.act("kill")}>Close pane</nsb-button>
        </div>
      </div>
    </div>`;
  }

  /**
   * The start-up steps (done ones, the running one; steps still to come are
   * not listed) and, for a failed create or a stopped sandbox, what
   * happened with its actions. Centred: with steps, a column as wide as its
   * content (≤ 560 px) with the steps left-aligned in it; without steps, the
   * heading, reason and actions centred on the line. The log opens below
   * without moving it.
   */
  private renderStartup(pane: Pane) {
    const home = asksHome(pane);
    if (home) return this.renderHomeQuestion(pane, home);
    const steps = visibleSteps(pane.startup?.steps ?? []);
    const log = this.bootLog;
    const stateView = showsStateView(pane);
    const failed = createFailed(pane) || (pane.status.kind === "Stopped" && pane.status.failed);
    return html`<div class="loading centred" role="status">
      <div class="steps startup ${classMap({ bare: steps.length === 0 })}">
        ${stateView
          ? html`<div class="head ${failed ? "fail" : ""}" role="heading" aria-level="3">${stateHeadline(pane)}</div>`
          : nothing}
        ${steps.length > 0 ? html`<div class="list">${steps.map((s) => this.renderStartupStep(s))}</div>` : nothing}
        ${pane.status.kind === "Error" ? html`<div class="msg" title=${pane.status.msg}>${plainFailure(pane.status.msg)}</div>` : this.renderStoppedMsg(pane)}
        ${this.renderActions(pane)}
      </div>
      <div class="logrow">
        ${this.logOpen
          ? html`<div class="bootlog" role="log" aria-label="Boot log">${log === null
              ? "Reading the boot log…"
              : typeof log === "string"
                ? log
                : log.length === 0
                  ? createFailed(pane)
                    ? "The sandbox didn't start, so there is no boot log."
                    : "No boot log yet."
                  : log.join("\n")}</div>`
          : nothing}
      </div>
    </div>`;
  }

  /**
   * The agent is starting: the steps of the open that just finished (done),
   * then "Starting <agent>" with its latest line, and *Show terminal* (once
   * that step shows; an agent ready within 300 ms never shows it).
   */
  private renderAgentWait(wait: AgentWait) {
    return this.renderStepList(agentWaitSteps(this.stepsBefore, wait), wait.show, this.transitionHeading);
  }

  /** A list of start-up steps, centred (the start-up view's layout); `showTerminal`: with *Show terminal*. */
  private renderStepList(steps: StartupStep[], showTerminal: boolean, heading: string | null = null, log = false) {
    const bootLog = this.bootLog;
    // A click on the view focuses the pane and its terminal (the agent gets the keys).
    return html`<div class="loading centred agent-wait" role="status" @click=${() => this.focusFromView()}>
      <div class="steps startup ${classMap({ bare: steps.length === 0 })}">
        ${heading ? html`<div class="head" role="heading" aria-level="3">${heading}</div>` : nothing}
        ${steps.length > 0 ? html`<div class="list">${steps.map((s) => this.renderStartupStep(s))}</div>` : nothing}
        ${showTerminal || log
          ? html`<div class="foot">
              ${showTerminal
                ? html`<nsb-button variant="ghost" size="sm" title="Show the terminal now; the agent may still be starting" @click=${() => this.showTerminal()}>Show terminal</nsb-button>`
                : nothing}
              ${log
                ? html`<nsb-button class="log" variant="ghost" size="sm" aria-expanded=${this.logOpen ? "true" : "false"} @click=${(e: Event) => {
                    e.stopPropagation();
                    this.toggleLog();
                  }}>${this.logOpen ? "Hide log" : "Show log"}</nsb-button>`
                : nothing}
            </div>`
          : nothing}
      </div>
      ${log
        ? html`<div class="logrow">
            ${this.logOpen
              ? html`<div class="bootlog" role="log" aria-label="Boot log">${bootLog === null ? "Reading the boot log…" : typeof bootLog === "string" ? bootLog : bootLog.length === 0 ? "No boot log yet." : bootLog.join("\n")}</div>`
              : nothing}
          </div>`
        : nothing}
    </div>`;
  }

  /** A stop or restart under way: its heading, its steps as the core reports them, Show log. */
  private renderTransition(pane: Pane) {
    return this.renderStepList(visibleSteps(pane.stopping?.steps ?? []), false, this.transitionHeading, true);
  }

  private focusFromView(): void {
    if (!this.focused) this.act("focus");
    this.terminal?.focusTerminal();
  }

  /** Show terminal: reveal it now, the agent ready or not. */
  private showTerminal(): void {
    this.terminal?.revealAgent();
    this.terminal?.focusTerminal();
  }

  /** The sandbox is paused: what that means and Resume, over the terminal (which takes no keys meanwhile). */
  private renderPaused(pane: Pane) {
    const resuming = this.busy || this.row?.state === "resuming";
    return html`<div class="loading centred paused" role="status">
      <div class="steps startup bare">
        <div class="head" role="heading" aria-level="3">Paused</div>
        <div class="msg plain">The ${pane.agent ? "agent" : "sandbox"} is on hold and goes on where it was when you resume it.</div>
        <div class="foot">
          <nsb-button class="resume" variant="filled" size="sm" ?loading=${resuming} @click=${() => void this.resume()}>${kitIcon("play", "icon")}${resuming ? "Resuming" : "Resume"}</nsb-button>
        </div>
      </div>
    </div>`;
  }

  /** A snapshot is being taken: why the terminal takes no keys meanwhile. */
  private renderSnapshot(pane: Pane) {
    return html`<div class="loading centred paused" role="status">
      <div class="steps startup bare">
        <div class="head" role="heading" aria-level="3">Taking a snapshot</div>
        <div class="msg plain">The ${pane.agent ? "agent" : "sandbox"} is on hold while its disk is copied. Input is off until then; it goes on by itself.</div>
        <div class="foot"><nsb-progress circular size="24" label="Taking a snapshot"></nsb-progress></div>
      </div>
    </div>`;
  }

  private renderSteps(pane: Pane) {
    if (this.held) return this.renderSnapshot(pane);
    if (showsPaused(pane, this.row)) return this.renderPaused(pane);
    if (inTransition(pane.status)) return this.renderTransition(pane);
    if (this.agentWait && this.waitingForAgent()) return this.renderAgentWait(this.agentWait);
    // Connected, the open not answered yet (an agent pane): the steps it has, as they are.
    if (this.waitingForAgent()) return this.renderStepList(this.stepsBefore, false, this.transitionHeading);
    // Attaching after pty_open dropped the start-up list: the list it had, its attach step running.
    if (this.keptStartup && pane.status.kind === "Loading" && !pane.startup) return this.renderStepList(this.stepsBefore, false, this.transitionHeading);
    if (showsStartup(pane) || showsStateView(pane)) return this.renderStartup(pane);
    if (pane.status.kind !== "Loading") return nothing;
    // The log view is already showing: nothing to wait for.
    if (pane.mode === "Headless" && isAttaching(pane.status)) return nothing;
    return html`<div class="loading" role="status">
      <div class="steps">
        ${loadingSteps(this.steps, pane.status.step).map((s) => html`<div class=${s.state}>${s.state === "done"
              ? barIcon("check")
              : s.state === "now"
                ? html`<nsb-progress circular plain size="16" label="In progress"></nsb-progress>`
                : barIcon("ring")}${s.label}</div>`)}
      </div>
    </div>`;
  }

  render() {
    const pane = this.pane;
    if (!pane) return nothing;
    const loading = pane.status.kind === "Loading";
    const paused = showsPaused(pane, this.row);
    return html`
      <div class="ph" @mousedown=${() => !this.focused && this.act("focus")}>
        ${this.tabbed
          ? nothing
          : html`<span class="dot ${paused || this.held || asksHome(pane) ? "w" : pane.mode === "Headless" && isAttaching(pane.status) ? "" : statusDot(pane.status)}"></span>
              <span class="n">${pane.display_name ?? pane.agent ?? pane.sandbox}</span>
              <span class="m">${shortId(pane)}</span>`}
        ${this.renderChips(pane)} ${this.renderViews()}
        <span class="act">
          ${loading
            ? nothing
            : html`<button class="ib" aria-label="Zoom" title=${withHint("Zoom", keyHint("zoom", shortcut("⏎")))} @click=${() => this.act("zoom")}>${barIcon("full")}</button>
                <button class="ib" aria-label="Hide" title=${withHint("Hide", keyHint("hide", shortcut("W")))} @click=${() => this.act("hide")}>${barIcon("hide")}</button>`}
          <button class="ib" aria-label="More" title="More" aria-haspopup="menu" @click=${() => (this.menuOpen = !this.menuOpen)}>${barIcon("more")}</button>
          ${this.renderMenu()}
        </span>
      </div>
      <div class="body">
        ${pane.mode === "Headless"
          ? html`<nsb-log-view class=${classMap({ off: this.view !== "agent" })} .sandbox=${pane.sandbox} .active=${canFollowLogs(pane.status) && !createFailed(pane) && !this.hidden}></nsb-log-view>`
          : html`<nsb-terminal
          class=${classMap({ off: this.view !== "agent" })}
          .sandbox=${pane.sandbox}
          .paneId=${pane.id}
          .active=${canOpenTerminal(pane.status) && !createFailed(pane) && !paused && !this.held}
          .paused=${paused || this.held}
          @focusin=${() => !this.focused && this.act("focus")}
          @nsb-auth-url=${(e: CustomEvent<string>) => this.onAuthUrl(e.detail)}
          @nsb-open-url=${(e: CustomEvent<string>) => void this.open(e.detail)}
          @nsb-pty-exit=${(e: CustomEvent<PtyExit>) => e.stopPropagation()}
          @nsb-pty-error=${(e: CustomEvent<ApiError>) => e.stopPropagation()}
          @nsb-agent-state=${(e: CustomEvent<AgentStateDetail>) => {
            this.agentWait = e.detail.wait;
            this.agentOpening = e.detail.opening;
            if (e.detail.wait) this.agentLabel = e.detail.wait.agent;
            // The agent is ready: a restart's heading goes with its view (not while a stop or restart runs).
            if (!e.detail.wait && !e.detail.opening && !(this.pane && inTransition(this.pane.status))) this.transitionHeading = null;
          }}
        ></nsb-terminal>`}
        ${this.renderView(pane, paused)}
        ${this.dropped ? renderDropNote(this.dropped, { keep: (path) => this.keepInLibrary(path), close: () => this.closeNote() }) : nothing}
        ${this.drop.over ? renderDropHere("Drop to give it to the agent", this.headless ? SIZE_HINT : `${SIZE_HINT}. Its path goes into the prompt, and you press Enter`) : nothing}
      </div>
      <nsb-artifact-dialog></nsb-artifact-dialog>
      ${pane.mode === "Interactive" && continuesConversation(pane)
        ? html`<nsb-conversations
            .paneId=${pane.id}
            .open=${this.conversationsOpen}
            .stopped=${isStopped(pane)}
            .loading=${pane.status.kind === "Loading"}
            @close=${() => (this.conversationsOpen = false)}
            @nsb-conversation=${(e: CustomEvent<ConversationChoice>) => void this.onConversation(e.detail)}
          ></nsb-conversations>`
        : nothing}
      ${renderConfirmDialog(this, this.confirm, (ok) => this.confirmClosed(ok))}
    `;
  }
}

customElements.define("nsb-pane", NsbPane);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-pane": NsbPane;
  }
}
