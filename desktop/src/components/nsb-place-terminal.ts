import { LitElement, css, html, nothing, unsafeCSS } from "lit";
import type { Terminal } from "@xterm/xterm";
import type { FitAddon } from "@xterm/addon-fit";
import { openUrl } from "@tauri-apps/plugin-opener";
import xtermCss from "@xterm/xterm/css/xterm.css?inline";
import { boxSizing } from "../styles/shared";
import { agentWaitSteps, visibleLines } from "../agent-ready";
import { errorText, notifyError, plainFailure } from "../errors";
import { agentName } from "../mcp";
import { isWebUrl } from "../panes";
import { THEME_EVENT } from "../theme";
import type { PlaceRow } from "../places";
import type { AddOnTerminalOf } from "../ipc/bindings/AddOnTerminalOf";
import type { AddOnTerminalEvent } from "../ipc/bindings/AddOnTerminalEvent";
import { addonTerminalClose, addonTerminalDrawn, addonTerminalInput, addonTerminalOpen, addonTerminalResize } from "../ipc/client";
import { followStep, launchSays, renderLaunchHead, renderSteps, startingTitle, stepListStyles } from "./step-list";
import { AckBatcher, FULL_RESET, isTyping, newTerminal, xtermTheme } from "./nsb-terminal";
import "@nanosandbox/ui/button";

const RESIZE_MS = 50;
/** What is typed goes out in parts of this size, one after the other. */
const PART = 8 * 1024;
/** The add-on takes no more just now: asked again after this. */
const FULL_MS = 30;

/** Connected and without a word for this long, it says so. */
export const SILENT_MS = 20_000;
/** How often the running step's time is counted again (as `nsb-pane`). */
const TICK_MS = 100;
/** A start that ended longer ago is no longer shown: the agent runs already. */
const START_MS = 120_000;

type At = "opening" | "live" | "again" | "ended";

const bytesOf = (b64: string): Uint8Array => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
const b64Of = (bytes: Uint8Array): string => btoa(String.fromCharCode(...bytes));
const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/**
 * The terminal of a sandbox in one of the add-on's places, or a shell in it
 * (docs/desktop-addons.md). It connects when it is first shown; removing it
 * leaves the sandbox running. Keys are taken only while it is connected, and
 * never sent twice.
 */
export class NsbPlaceTerminal extends LitElement {
  static properties = {
    row: { attribute: false },
    what: {},
    at: { state: true },
    said: { state: true },
    link: { state: true },
    empty: { state: true },
    now: { state: true }
  };

  row: PlaceRow | null = null;
  what: "agent" | "shell" = "agent";
  at: At = "opening";
  /** How it ended. */
  said = "";
  /** A link behind a text of the program, until the person has seen its address. */
  link: { url: string; host: string } | null = null;

  /** Nothing to read has come yet: how far it is stands over the screen, until the person asks for the screen. */
  empty = true;
  /** For the time of the step that runs. */
  now = Date.now();
  /** When it was opened, and when it was connected without having said anything. */
  private since = Date.now();
  private liveAt: number | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;

  private term: Terminal | null = null;
  private fit: FitAddon | null = null;
  private observer: ResizeObserver | null = null;
  private resizeTimer: ReturnType<typeof setTimeout> | undefined;
  /** The open terminal's number, once it is known. */
  private no: number | null = null;
  /** The next open starts the agent with this conversation. */
  private next: AddOnTerminalOf | null = null;
  /** Counts opens: what an earlier one still says is dropped. */
  private turn = 0;
  private drawn = 0;
  /** Output being drawn that was on a screen before. */
  private replaying = 0;
  private typed: Uint8Array[] = [];
  private sending = false;
  private readonly acks = new AckBatcher((total) => {
    this.drawn = total;
    this.tellDrawn();
  });
  private readonly onTheme = () => {
    if (this.term) this.term.options.theme = xtermTheme(this);
  };

  static styles = [
    boxSizing,
    unsafeCSS(xtermCss),
    stepListStyles,
    css`
      :host {
        position: relative;
        display: flex;
        flex-direction: column;
        flex: 1;
        min-height: 0;
        background: var(--bg-term);
      }
      :host([hidden]) {
        display: none;
      }
      /* Over the screen, which is made after it. */
      .loading {
        z-index: 1;
      }
      .screen {
        flex: 1;
        min-height: 0;
        padding: 8px 10px;
        /* (The terminal's own layers stay below what stands over it.) */
        isolation: isolate;
      }
      .status,
      .link {
        flex: none;
        display: flex;
        align-items: center;
        gap: 8px;
        padding: 6px 12px;
        border-top: 1px solid var(--border-subtle);
        color: var(--text-muted);
        font-size: var(--fs-sm);
      }
      .status[hidden] {
        display: none;
      }
      .status > span {
        flex: 1;
        min-width: 0;
        overflow-wrap: anywhere;
      }
      .host {
        height: 100%;
      }
      .link > span {
        flex: 1;
        min-width: 0;
        max-height: 60px;
        overflow: auto;
        overflow-wrap: anywhere;
      }
      .url {
        color: var(--text-muted);
      }
      .off .host {
        opacity: 0.5;
      }
    `
  ];

  protected firstUpdated(): void {
    const host = this.renderRoot.querySelector<HTMLDivElement>(".host");
    if (!host) return;
    const { term, fit } = newTerminal(
      this,
      host,
      (url) => void this.openLink(url),
      (url, at) => (this.link = { url, host: at })
    );
    this.term = term;
    this.fit = fit;
    const enc = new TextEncoder();
    term.onData((data) => this.input(enc.encode(data)));
    term.onBinary((data) => this.input(Uint8Array.from(data, (c) => c.charCodeAt(0) & 0xff)));
    this.observer = new ResizeObserver(() => {
      clearTimeout(this.resizeTimer);
      this.resizeTimer = setTimeout(() => this.sized(), RESIZE_MS);
    });
    this.observer.observe(host);
    window.addEventListener(THEME_EVENT, this.onTheme);
  }

  protected updated(): void {
    followStep(this.renderRoot);
    const runs = this.isConnected && !this.hidden && this.empty && this.at !== "ended";
    if (runs && !this.timer) this.timer = setInterval(() => (this.now = Date.now()), TICK_MS);
    if (!runs) this.rest();
  }

  private rest(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.leave();
    this.rest();
    clearTimeout(this.resizeTimer);
    this.observer?.disconnect();
    window.removeEventListener(THEME_EVENT, this.onTheme);
    this.acks.dispose();
    this.term?.dispose();
    this.term = null;
  }

  private get size() {
    return { cols: this.term?.cols ?? 80, rows: this.term?.rows ?? 24 };
  }

  /** The screen has its size: the first one opens the terminal. */
  private sized(): void {
    // (Not shown now: it keeps its size, and does not connect yet.)
    if (!this.term || !this.renderRoot.querySelector(".host")?.clientWidth) return;
    const before = this.size;
    this.fit?.fit();
    if (this.turn === 0) {
      void this.open();
      return;
    }
    const now = this.size;
    if (this.no !== null && (now.cols !== before.cols || now.rows !== before.rows)) void this.resize();
  }

  private async resize(): Promise<void> {
    const { no, turn } = this;
    try {
      while (no !== null && turn === this.turn && this.at !== "ended" && !(await addonTerminalResize(no, this.size))) await wait(FULL_MS);
    } catch (err) {
      console.warn(`nanosb: terminal not resized: ${errorText(err)}`);
    }
  }

  private async open(): Promise<void> {
    const row = this.row;
    if (!row) return;
    const turn = ++this.turn;
    this.at = "opening";
    this.said = "";
    this.empty = true;
    this.since = this.now = Date.now();
    this.liveAt = null;
    this.no = null;
    this.drawn = 0;
    this.typed = [];
    this.acks.reset();
    const asked = this.size;
    const what = this.next ?? { is: this.what };
    // Opened again, it is the agent as it runs then.
    this.next = null;
    try {
      const no = await addonTerminalOpen(row.place.id, row.box.id, what, asked, (event) => {
        if (turn === this.turn) this.take(event);
      });
      if (turn !== this.turn) {
        await addonTerminalClose(no);
        return;
      }
      this.no = no;
      this.tellDrawn();
      const now = this.size;
      if (now.cols !== asked.cols || now.rows !== asked.rows) void this.resize();
    } catch (err) {
      if (turn === this.turn) this.end(errorText(err));
    }
  }

  private take(event: AddOnTerminalEvent): void {
    switch (event.is) {
      case "live":
        this.at = "live";
        this.liveAt = Date.now();
        break;
      case "again":
        // What was typed may have arrived or not: it is not sent again.
        this.typed = [];
        this.at = "again";
        break;
      case "data": {
        const { b64, replayed } = event;
        const turn = this.turn;
        if (replayed) this.replaying++;
        const done = () => {
          if (replayed) this.replaying--;
          if (turn === this.turn) this.acks.add(b64.length);
        };
        let bytes: Uint8Array;
        try {
          bytes = bytesOf(b64);
        } catch {
          done();
          break;
        }
        if (this.empty && visibleLines(new TextDecoder().decode(bytes)).length > 0) this.empty = false;
        this.term?.write(bytes, done);
        break;
      }
      case "reset":
        this.term?.write(FULL_RESET + event.modes);
        break;
      case "end":
        this.end(event.error ?? (event.code === null ? "The terminal was closed." : `The program ended with code ${event.code}.`));
    }
  }

  private end(said: string): void {
    this.typed = [];
    this.at = "ended";
    this.said = said;
  }

  private tellDrawn(): void {
    if (this.no === null || this.drawn === 0) return;
    addonTerminalDrawn(this.no, this.drawn).catch((err: unknown) => console.warn(`nanosb: terminal not acknowledged: ${errorText(err)}`));
  }

  private input(bytes: Uint8Array): void {
    if (this.at !== "live") return;
    // The terminal's own answer to a question that was answered before.
    if (this.replaying > 0 && !isTyping(bytes)) return;
    for (let i = 0; i < bytes.length; i += PART) this.typed.push(bytes.subarray(i, i + PART));
    void this.send();
  }

  /** One part after the other, so that the keys keep their order. */
  private async send(): Promise<void> {
    if (this.sending) return;
    this.sending = true;
    try {
      while (this.typed.length > 0) {
        const { no, turn } = this;
        const part = this.typed[0];
        const taken = no !== null && (await addonTerminalInput(no, b64Of(part)));
        // Dropped or closed meanwhile: there is nothing to take off.
        if (turn !== this.turn || this.typed[0] !== part) continue;
        if (taken) this.typed.shift();
        else await wait(FULL_MS);
      }
    } catch (err) {
      this.typed = [];
      notifyError("Could not send what you typed", err, { source: "pane" });
    } finally {
      this.sending = false;
    }
  }

  private async openLink(url: string): Promise<void> {
    this.link = null;
    if (!isWebUrl(url)) return;
    try {
      await openUrl(url);
    } catch (err) {
      notifyError("Could not open the browser", err, { source: "pane" });
    }
  }

  private leave(): void {
    const no = this.no;
    this.turn++;
    this.no = null;
    this.typed = [];
    if (no !== null) addonTerminalClose(no).catch((err: unknown) => console.warn(`nanosb: terminal not closed: ${errorText(err)}`));
  }

  private again(): void {
    this.leave();
    this.term?.write(FULL_RESET);
    void this.open();
    this.term?.focus();
  }

  /** The agent goes on with a saved conversation, or null: with a new one. */
  converse(id: string | null): void {
    this.next = { is: "session", id };
    // (Not opened yet: it opens so when it has its size.)
    if (this.turn > 0) this.again();
  }

  /** The keyboard goes to it. */
  focusTerminal(): void {
    this.term?.focus();
  }

  private get status(): string {
    switch (this.at) {
      case "opening":
        return "Connecting…";
      case "live":
        return "";
      case "again":
        return "Not connected. Trying again… What you type now is not sent.";
      case "ended":
        return this.said;
    }
  }

  /** Until there is something to read: the start with the agent as its last step, or why nothing comes. */
  private renderWait(box: PlaceRow["box"]) {
    const ended = this.at === "ended";
    const silent = this.at === "live" && this.liveAt !== null && this.now - this.liveAt >= SILENT_MS;
    const agent = this.what === "agent" ? box.agent : null;
    const last = box.steps.at(-1);
    const fresh = this.what === "agent" && !!last && (last.started_ms ?? 0) + (last.elapsed_ms ?? 0) > this.since - START_MS;
    const name = this.what === "shell" ? "a shell" : agent ? agentName(agent) : "the terminal";
    const heading = ended || silent ? "Nothing to show yet" : fresh ? startingTitle(box.agent) : `Opening ${name}`;
    const detail = this.at === "opening" ? "Connecting" : this.at === "again" ? "Not connected. Trying again" : "Waiting for its first output";
    const steps = ended || silent ? [] : agentWaitSteps(fresh ? box.steps : [], { agent: name, startedMs: this.since, detail, show: true });
    const why = ended ? plainFailure(this.said) : silent ? "The terminal is connected, but nothing has come from it. It may still be starting." : null;
    return html`<div class="sr" role="status">${launchSays(heading, steps, why ?? detail)}</div>
      <div class="loading centred">
        <div class="steps startup ${steps.length === 0 ? "bare" : ""}">
          ${renderLaunchHead(agent, heading, box.name, ended)}
          ${steps.length > 0 ? renderSteps(steps, this.now) : nothing}
          ${why ? html`<div class="msg ${ended ? "" : "plain"}">${why}</div>` : nothing}
          <div class="foot">
            ${ended || silent || this.at === "again" ? html`<nsb-button variant="filled" size="sm" @click=${() => this.again()}>Try again</nsb-button>` : nothing}
            ${ended ? nothing : html`<nsb-button variant="ghost" size="sm" @click=${() => this.uncover()}>Show terminal</nsb-button>`}
          </div>
        </div>
      </div>`;
  }

  private uncover(): void {
    this.empty = false;
    this.term?.focus();
  }

  render() {
    return html`${this.empty && this.row ? this.renderWait(this.row.box) : nothing}<div class="screen ${this.at === "live" ? "" : "off"}"><div class="host"></div></div>
      ${this.link
        ? html`<div class="link">
            <span>Open ${this.link.host}? <span class="url">${this.link.url}</span></span>
            <nsb-button size="sm" @click=${() => this.link && void this.openLink(this.link.url)}>Open in browser</nsb-button>
            <nsb-button size="sm" @click=${() => (this.link = null)}>Don't open</nsb-button>
          </div>`
        : nothing}
      <div class="status" role="status" ?hidden=${this.at === "live" || this.empty}>
        <span>${this.status}</span>
        ${this.at === "ended" ? html`<nsb-button size="sm" @click=${() => this.again()}>Open again</nsb-button>` : nothing}
      </div>`;
  }
}

customElements.define("nsb-place-terminal", NsbPlaceTerminal);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-place-terminal": NsbPlaceTerminal;
  }
}
