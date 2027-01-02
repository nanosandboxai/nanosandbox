import { LitElement, css, html, nothing } from "lit";
import { classMap } from "lit/directives/class-map.js";
import { boxSizing } from "../styles/shared";
import { shortcut } from "../keymap";
import { KeyHints, keyHint, withHint } from "../key-hints";
import { PLACE_ACT, PLACE_VIEWS, placeState, type PlaceActDetail, type PlaceChange, type PlaceDiffDetail, type PlaceRow, type PlaceView } from "../places";
import type { AddOnAct } from "../ipc/bindings/AddOnAct";
import type { AddOnSandbox } from "../ipc/bindings/AddOnSandbox";
import { barIcon, barIconStyles, whereMark } from "./icons";
import { paneHeadStyles } from "./pane-head.styles";
import { followStep, launchSays, renderLaunchHead, renderSteps, startingTitle, stepListStyles } from "./step-list";
import { visibleSteps } from "../panes";
import { plainFailure } from "../errors";
import type { AddOnLook } from "../ipc/bindings/AddOnLook";
import type { NsbPlaceLook } from "./nsb-place-look";
import type { NsbPlaceTerminal } from "./nsb-place-terminal";
import "./nsb-place-terminal";
import "./nsb-place-look";
import "@nanosandbox/ui/button";

/** How often the running step's time is counted again (as `nsb-pane`). */
const TICK_MS = 100;

/** The step of its start that failed. */
const broken = (box: AddOnSandbox) => box.steps.find((s) => s.state === "failed") ?? null;

/** Its start goes on: also once it runs, while the last steps get it ready. */
const launching = (box: AddOnSandbox) =>
  !broken(box) && !box.paused && (box.state === "starting" || (box.state === "running" && box.steps.some((s) => s.state !== "done")));

function stateTitle({ box }: PlaceRow, failed: boolean): string {
  if (failed) return "Could not start";
  if (box.paused) return "Paused";
  if (launching(box)) return startingTitle(box.agent);
  return { starting: "Starting", running: `${box.name} is running`, stopping: "Stopping", stopped: "Stopped", error: "Failed" }[box.state];
}

/** What the pane's header asks the Workspace to do with it (`nsb-place-pane-action`). */
export interface PlacePaneAction {
  key: string;
  action: "focus" | "zoom" | "close";
}

/**
 * A Workspace pane of a sandbox in one of the add-on's places: the header of
 * `nsb-pane` around its agent, a shell, files and logs, as far as the add-on
 * says it can now, or the diff of a file that was opened from the panel. A view is made when it is first shown and then
 * stays, so its terminal keeps its connection. Closing the pane leaves the
 * sandbox running.
 */
export class NsbPlacePane extends LitElement {
  protected readonly hints = new KeyHints(this);

  static properties = {
    row: { attribute: false },
    busy: { attribute: false },
    active: { type: Boolean },
    change: { attribute: false },
    focused: { type: Boolean, reflect: true },
    zoomed: { type: Boolean, reflect: true },
    tabbed: { type: Boolean, reflect: true },
    hidden: { type: Boolean, reflect: true },
    view: { state: true },
    chosen: { state: true },
    now: { state: true }
  };

  row: PlaceRow | null = null;
  /** What was asked of its sandbox, until the answer. */
  busy: AddOnAct | null = null;
  /** The Workspace is on screen. */
  active = true;
  /** The changed file whose diff covers its views (the Workspace's; its Back and the views close it). */
  change: PlaceChange | null = null;
  focused = false;
  zoomed = false;
  tabbed = false;
  view: PlaceView = "agent";
  /** The person picked a view, though it starts, failed or has ended. */
  chosen = false;
  /** For the time of the step that runs. */
  now = Date.now();
  private timer: ReturnType<typeof setInterval> | null = null;
  /** The views made so far. */
  private made = new Set<PlaceView>();

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    ${paneHeadStyles}
    :host([tabbed]) nsb-place-terminal,
    :host([tabbed]) nsb-place-look {
      border-radius: 0 0 var(--radius-lg) var(--radius-lg);
    }
    ${stepListStyles}
    /* What the place says of a step, why it waits or failed, is a sentence and not a path: all of it shows. */
    .startup .st .det {
      font: var(--fs-xs)/16px var(--sans);
      white-space: normal;
      overflow-wrap: anywhere;
    }
    .body {
      flex: 1;
      position: relative;
      overflow: hidden;
      border-radius: 0 0 var(--radius-lg) var(--radius-lg);
      min-height: 0;
    }
  `;

  /** The views there are now. */
  private get views() {
    return PLACE_VIEWS.filter((v) => this.row?.box.can.includes(v.act));
  }

  /** What it is doing or why it does not work comes before its views, until the person picks one. */
  private get waits(): boolean {
    const box = this.row?.box;
    return !!box && !this.chosen && (box.state !== "running" || broken(box) !== null);
  }

  /** The view shown: the picked one while there is one, else the first; null under a diff and while it `waits`. */
  private get shown(): PlaceView | null {
    if (this.change || this.waits) return null;
    const all = this.views;
    return (all.find((v) => v.value === this.view) ?? all[0])?.value ?? null;
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    const before = changed.get("row") as PlaceRow | null | undefined;
    if (before && (before.key !== this.row?.key || before.box.state !== this.row.box.state)) this.chosen = false;
    const there = new Set(this.views.map((v) => v.value));
    // Such as when it was paused: made anew when it can be shown again.
    this.made = new Set([...this.made].filter((v) => there.has(v)));
    const shown = this.shown;
    if (shown && !this.hidden) this.made.add(shown);
  }

  protected updated(): void {
    followStep(this.renderRoot);
    const runs = this.isConnected && !this.hidden && this.active && (this.row?.box.steps.some((s) => s.state === "active") ?? false);
    if (runs && !this.timer) this.timer = setInterval(() => (this.now = Date.now()), TICK_MS);
    if (!runs) this.rest();
  }

  private rest(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  show(view: PlaceView): void {
    this.view = view;
    this.chosen = true;
    if (!this.change || !this.row) return;
    this.change = null;
    this.dispatchEvent(new CustomEvent<PlaceDiffDetail>("nsb-place-diff", { detail: { row: this.row, change: null, refocus: false }, bubbles: true, composed: true }));
  }

  /** Show a file in its view. */
  async look(view: PlaceView, file: { title: string; look: AddOnLook } | null): Promise<void> {
    this.show(view);
    await this.updateComplete;
    if (file) this.renderRoot.querySelector<NsbPlaceLook>(`nsb-place-look[data-view=${view}]`)?.open(file.title, file.look);
  }

  /** The agent goes on with a saved conversation, or null: with a new one. */
  async converse(id: string | null): Promise<void> {
    this.show("agent");
    await this.updateComplete;
    this.renderRoot.querySelector<NsbPlaceTerminal>("nsb-place-terminal[data-view=agent]")?.converse(id);
    this.focusTerminal();
  }

  /** The keyboard goes to the terminal shown. */
  focusTerminal(): void {
    void this.updateComplete.then(() => {
      const shown = this.shown;
      if (shown === "agent" || shown === "shell") this.renderRoot.querySelector<NsbPlaceTerminal>(`nsb-place-terminal[data-view=${shown}]`)?.focusTerminal();
    });
  }

  private emit(action: PlacePaneAction["action"]): void {
    if (this.row) this.dispatchEvent(new CustomEvent<PlacePaneAction>("nsb-place-pane-action", { detail: { key: this.row.key, action }, bubbles: true, composed: true }));
  }

  private act(act: AddOnAct): void {
    if (this.row) this.dispatchEvent(new CustomEvent<PlaceActDetail>("nsb-place-act", { detail: { row: this.row, act }, bubbles: true, composed: true }));
  }

  private renderHead(row: PlaceRow) {
    const { text, dot } = placeState(row);
    const shown = this.shown;
    return html`<header class="ph">
      ${this.tabbed
        ? nothing
        : html`<span class="dot ${dot}"></span><span class="n" title=${row.box.name}>${row.box.name}</span>${whereMark("cloud", row.place.name)}`}
      ${text === "running" ? nothing : html`<span class="chip state">${text}</span>`}
      <span class="views" role="group" aria-label="Views">
        ${this.views.map(
          (v) => html`<button
            class="vw"
            aria-pressed=${v.value === shown}
            aria-label=${v.label}
            title=${v.label}
            @click=${() => {
              this.show(v.value);
              this.focusTerminal();
            }}
          >
            ${barIcon(v.icon)}
          </button>`
        )}
      </span>
      <span class="act">
        ${this.tabbed
          ? nothing
          : html`<button class="ib" aria-label=${this.zoomed ? "Unzoom" : "Zoom"} title=${withHint(this.zoomed ? "Unzoom" : "Zoom", keyHint("zoom", shortcut("⏎")))} @click=${() => this.emit("zoom")}>${barIcon("full")}</button>`}
        <button class="ib" aria-label="Close" title=${withHint("Close (the sandbox goes on)", keyHint("hide", shortcut("W")))} @click=${() => this.emit("close")}>${barIcon("x")}</button>
      </span>
    </header>`;
  }

  /** Its start as this computer's sandboxes show it: every step in order, or what failed and what helps. */
  private renderState(row: PlaceRow) {
    const { box } = row;
    const failed = broken(box);
    const starts = launching(box);
    const steps = starts ? box.steps : failed || box.state === "error" ? visibleSteps(box.steps) : [];
    const heading = stateTitle(row, failed !== null);
    const bad = failed !== null || box.state === "error";
    // (A failed step says why itself.)
    const why = failed?.detail ? null : box.problem;
    const plain = !why && !starts && steps.length === 0 ? box.note : null;
    const helps = (["allow", "retry", "resume", "start"] as const).find((act) => box.can.includes(act));
    const logs = box.can.includes("logs");
    const open = failed !== null && box.can.includes("terminal");
    // The step's own words count too: those of a place change seldom.
    const at = failed ?? steps.find((s) => s.state === "active");
    const words = at?.detail ? (failed ? plainFailure(at.detail) : at.detail) : why ? plainFailure(why) : plain;
    return html`<div class="body"><div class="sr" role="status">${launchSays(heading, steps, words)}</div><div class="loading centred">
      <div class="steps startup ${classMap({ bare: steps.length === 0 })}">
        ${starts || steps.length > 0
          ? renderLaunchHead(box.agent, heading, box.name, bad)
          : html`<div class="head ${bad ? "fail" : ""}" role="heading" aria-level="3">${heading}</div>`}
        ${steps.length > 0 ? renderSteps(steps, this.now) : nothing}
        ${why ? html`<div class="msg" title=${why}>${plainFailure(why)}</div>` : plain ? html`<div class="msg plain">${plain}</div>` : nothing}
        <div class="foot">
          ${helps
            ? html`<nsb-button variant="filled" size="sm" ?disabled=${this.busy !== null} ?loading=${this.busy === helps} @click=${() => this.act(helps)}>${helps === "retry" ? "Retry" : helps === "allow" ? "Allow access" : PLACE_ACT[helps].label}</nsb-button>`
            : nothing}
          ${open ? html`<nsb-button variant="ghost" size="sm" @click=${() => this.show("agent")}>Show terminal</nsb-button>` : nothing}
          ${logs ? html`<nsb-button variant="ghost" size="sm" @click=${() => this.show("logs")}>Show log</nsb-button>` : nothing}
          ${failed || box.state === "stopped" || box.state === "error" ? html`<nsb-button variant="ghost" size="sm" @click=${() => this.emit("close")}>Close pane</nsb-button>` : nothing}
        </div>
      </div>
    </div></div>`;
  }

  private renderView(row: PlaceRow, view: PlaceView) {
    const on = view === this.shown;
    if (view === "agent" || view === "shell") {
      return html`<nsb-place-terminal data-view=${view} .row=${row} .what=${view} ?hidden=${!on}></nsb-place-terminal>`;
    }
    return html`<nsb-place-look data-view=${view} .row=${row} .view=${view} ?active=${on && this.active && !this.hidden} ?hidden=${!on}></nsb-place-look>`;
  }

  render() {
    const row = this.row;
    if (!row) return nothing;
    // Every view has its own place, so making one never makes another anew.
    return html`${this.renderHead(row)} ${this.change
        ? html`<nsb-place-look data-view="diff" .row=${row} .view=${"diff"} .change=${this.change} ?active=${this.active && !this.hidden}></nsb-place-look>`
        : this.shown === null
          ? this.renderState(row)
          : nothing}
      ${PLACE_VIEWS.map(({ value }) => (this.made.has(value) ? this.renderView(row, value) : nothing))}`;
  }

  connectedCallback(): void {
    super.connectedCallback();
    this.addEventListener("pointerdown", this.onPress);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.rest();
    this.removeEventListener("pointerdown", this.onPress);
  }

  private readonly onPress = () => {
    if (!this.focused) this.emit("focus");
  };
}

customElements.define("nsb-place-pane", NsbPlacePane);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-pane": NsbPlacePane;
  }
}
