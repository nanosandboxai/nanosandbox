import { LitElement, css, html, unsafeCSS } from "lit";
import { errorText, notifyError } from "../errors";
import { notify } from "../notices";
import { boxSizing } from "../styles/shared";
import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import xtermCss from "@xterm/xterm/css/xterm.css?inline";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onPtyExit, paneNewConversation, ptyAck, ptyClose, ptyInput, ptyOpen, ptyResize, toApiError } from "../ipc/client";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { PtyExit } from "../ipc/bindings/PtyExit";
import { isWebUrl } from "../panes";
import { extractUrls, offerableAuthUrls, urlDedupKey } from "../urls";
import { THEME_EVENT } from "../theme";
import { RUNTIME_RESTARTED_EVENT } from "../runtime-state";
import { onSettings, settings, xtermOptions } from "../settings";
import { AgentReadiness, type AgentWait } from "../agent-ready";

/** How often a starting agent's readiness (quiet time, cap) and its step's detail are checked. */
const READY_POLL_MS = 200;
/**
 * A continued conversation whose agent exits with an error this soon after
 * the open, before it was ready, could not be continued: the pane reopens
 * on a new conversation (once: that open does not continue one).
 */
export const RESUME_FALLBACK_MS = 10_000;
/** Exit status of a process ended by Ctrl-C (128 + SIGINT). */
const SIGINT_EXIT = 130;
/** Escape sequences (the terminal's own reports, keys such as arrows): not counted as typing. */
const ESCAPE_SEQ = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)?|P[^\x1b]*(?:\x1b\\)?|O.|.)/g;

/** Whether input is the user's typing: anything left once escape sequences are dropped (Ctrl-C included). */
export function isTyping(bytes: Uint8Array): boolean {
  return new TextDecoder().decode(bytes).replace(ESCAPE_SEQ, "").length > 0;
}

/**
 * Detail of `nsb-agent-state`: `opening` while an open has not answered
 * (the pane, which knows whether it runs an agent, keeps its view for an
 * agent pane); then `wait` while the agent the open started is not ready
 * (what the pane shows), or null (show the terminal).
 */
export interface AgentStateDetail {
  opening: boolean;
  wait: AgentWait | null;
}

/**
 * Leave the modes a full-screen agent may have left on, keeping the
 * scrollback: mouse tracking and its encodings, focus events, then a soft
 * reset (DECSTR: cursor shown, colours, application cursor keys and keypad,
 * bracketed paste, origin mode, scroll region).
 */
const LEAVE_MODES = "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[!p";
/** Back to the normal screen; only sent from the alternate one (it restores the saved cursor). */
const LEAVE_ALT_SCREEN = "\x1b[?1049l";
/** A full reset (RIS), queued after any output still being written. */
export const FULL_RESET = "\x1bc";

/** Acknowledge rendered output once this much is pending (or after ACK_DELAY_MS). */
const ACK_BYTES = 256 * 1024;
const ACK_DELAY_MS = 20;
/** Debounce for PTY resizes while the pane is being resized. */
const RESIZE_DEBOUNCE_MS = 50;
/** Keystrokes kept while the session is opening (a paste larger than this is cut). */
const MAX_PENDING_INPUT = 1024 * 1024;

/**
 * Counts rendered bytes and acknowledges the cumulative total in batches, so
 * flow control costs one IPC call per ~256 KiB rather than one per write, and
 * a lost ack is repaired by the next one (the backend keeps the max).
 */
export class AckBatcher {
  private total = 0;
  private sent = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    private readonly send: (total: number) => void,
    private readonly threshold = ACK_BYTES,
    private readonly delayMs = ACK_DELAY_MS
  ) {}

  add(bytes: number): void {
    this.total += bytes;
    if (this.total - this.sent >= this.threshold) this.flush();
    else if (this.timer === null) this.timer = setTimeout(() => this.flush(), this.delayMs);
  }

  flush(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    if (this.total === this.sent) return;
    this.sent = this.total;
    this.send(this.total);
  }

  /** Start over for a new session (its byte count starts at 0). */
  reset(): void {
    this.dispose();
    this.total = 0;
    this.sent = 0;
  }

  dispose(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
  }
}

/**
 * Finds sign-in URLs in a pane's output stream (decoding UTF-8 across chunk
 * boundaries) and reports each dedup key once.
 */
export class AuthUrlScanner {
  private readonly decoder = new TextDecoder();
  private buffer = "";
  private readonly seen = new Set<string>();

  /** New offerable sign-in URLs in `bytes`. */
  scan(bytes: Uint8Array): string[] {
    const text = this.decoder.decode(bytes, { stream: true });
    const { urls, buffer } = extractUrls(text, this.buffer);
    this.buffer = buffer;
    const fresh: string[] = [];
    for (const url of offerableAuthUrls(urls)) {
      const key = urlDedupKey(url);
      if (this.seen.has(key)) continue;
      this.seen.add(key);
      fresh.push(url);
    }
    return fresh;
  }
}

/** Concatenate buffered keystrokes into one write (keeps their order). */
function concat(chunks: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.length;
  }
  return out;
}

/** xterm colours from the current theme tokens (sketch `.term`). */
export function xtermTheme(el: Element): ITheme {
  const css = getComputedStyle(el);
  // Unset (no token sheet, as in a unit test): xterm's own colour.
  const v = (name: string) => css.getPropertyValue(name).trim() || undefined;
  const rgb = v("--accent-2-rgb");
  return {
    background: v("--bg-term"),
    foreground: v("--term-fg"),
    cursor: v("--text"),
    cursorAccent: v("--bg-term"),
    selectionBackground: rgb && `rgba(${rgb}, 0.35)`,
    red: v("--err"),
    green: v("--ok"),
    yellow: v("--warn"),
    magenta: v("--accent-2"),
    brightBlack: v("--text-muted")
  };
}

/** WebGL renderer; on failure or context loss xterm's DOM renderer takes over. */
function loadWebgl(term: Terminal): void {
  try {
    const webgl = new WebglAddon();
    webgl.onContextLoss(() => webgl.dispose());
    term.loadAddon(webgl);
  } catch (err) {
    console.warn(`nanosb: WebGL renderer unavailable, using the DOM renderer: ${String(err)}`);
  }
}

/**
 * An xterm.js terminal in `host` with the app's look (`el`'s tokens) and
 * settings. `onLink`: an address in the text was clicked. `onMarked`: one the
 * program put behind a text of its own, which the person must see first.
 */
export function newTerminal(el: Element, host: HTMLElement, onLink: (url: string) => void, onMarked: (url: string, host: string) => void): { term: Terminal; fit: FitAddon } {
  const term = new Terminal({
    allowProposedApi: true, // unicode11
    ...xtermOptions(settings().terminal),
    fontFamily: getComputedStyle(el).getPropertyValue("--mono").trim() || "ui-monospace, monospace",
    lineHeight: 1.2,
    theme: xtermTheme(el),
    // A link the program marks (OSC 8) can have any text: its address is shown first.
    linkHandler: {
      activate: (_event, uri) => {
        const host = isWebUrl(uri) ? URL.parse(uri)?.host : undefined;
        if (host) onMarked(uri, host);
      }
    }
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.loadAddon(new Unicode11Addon());
  term.unicode.activeVersion = "11";
  term.loadAddon(new WebLinksAddon((_event, uri) => onLink(uri)));
  term.open(host);
  loadWebgl(term);
  return { term, fit };
}

/**
 * One xterm.js terminal bound to an exec-pty session in `sandbox`, keyed by
 * the workspace pane id. Fires `nsb-auth-url` (detail: url), `nsb-pty-exit`
 * (detail: PtyExit), `nsb-pty-error` (detail: ApiError) and
 * `nsb-agent-state` (detail: {@link AgentStateDetail}; not bubbling).
 *
 * Lifecycle rules:
 * - keystrokes typed while the session opens are buffered and sent after it
 *   opens; a resize during the open is applied right after it;
 * - an exit that arrives before the open resolves leaves the pane exited
 *   (no later input or close);
 * - the exit line is written only after every output byte sent before the
 *   exit has arrived (`PtyExit.bytes`);
 * - moving the element (re-insertion in the same task) keeps the session;
 *   only a real removal closes it;
 * - every open starts the pane command anew: when it runs an agent
 *   (`PtyHandle.agent`), the terminal reports it starting until it is ready
 *   (`agent-ready.ts`: alternate screen, quiet after meaningful output, or
 *   the cap; also an exit, a failed open or {@link revealAgent}); the
 *   session is attached all along (keystrokes pass through, output is
 *   drawn, resizes are sent). A login shell is ready when the open resolves.
 */
export class NsbTerminal extends LitElement {
  static properties = {
    sandbox: {},
    paneId: { type: Number },
    active: { type: Boolean },
    paused: { type: Boolean }
  };

  sandbox = "";
  paneId = 0;
  /**
   * Whether the session may open. A restored pane that waits for the runtime
   * or whose sandbox exited is not `active` until it should connect; the
   * first time it becomes active the session opens. (`/reconnect` always
   * opens.)
   */
  active = true;
  /** The sandbox is paused: nothing typed is sent (it would all run at once on the resume). */
  paused = false;

  private term: Terminal | null = null;
  private fit: FitAddon | null = null;
  private observer: ResizeObserver | null = null;
  private resizeTimer: ReturnType<typeof setTimeout> | null = null;
  private unlistenExit: UnlistenFn | null = null;
  private opened = false;
  /** The exit listener is registered (an open may now begin). */
  private listening = false;
  /** An open was started at least once. */
  private everOpened = false;
  private exited = false;
  /** The session ended without an exit status (its stream was lost, e.g. the runtime restarted). */
  private lost = false;
  private closed = false;
  /** Bumped per open so late output of an earlier session is ignored. */
  private session = 0;
  /** The terminal's current size, and the size the backend last got. */
  private size = { cols: 0, rows: 0 };
  private sentSize = { cols: 0, rows: 0 };
  private pendingInput: Uint8Array[] = [];
  private pendingInputBytes = 0;
  /** Output bytes received this session, and an exit waiting for the rest. */
  private received = 0;
  private pendingExit: PtyExit | null = null;
  private scanner = new AuthUrlScanner();
  /** The starting agent's readiness (null: ready, or nothing is opening). */
  private readiness: AgentReadiness | null = null;
  /** The starting agent's display name ("" until the open says). */
  private agentName = "";
  /** The session's agent continues its last conversation (`PtyHandle.resumed`). */
  private resumed = false;
  /** Epoch ms the session's agent started (its open answered). */
  private agentStartMs = 0;
  /** It only may continue (`PtyHandle.resume_uncertain`): no fallback. */
  private resumeUncertain = false;
  /** It opens a conversation chosen in *Conversations* (`PtyHandle.resumed_by_id`): a failure is shown, no fallback. */
  private resumedById = false;
  /** The user typed into this session (not the terminal's own reports). */
  private typed = false;
  private readyTimer: ReturnType<typeof setInterval> | null = null;
  /** The last state sent ("ready" before any), so an unchanged one is not sent again. */
  private lastAgentState = "ready";
  private readonly acks = new AckBatcher((total) => {
    ptyAck(this.paneId, total).catch((err: unknown) => this.warn("pty_ack", err));
  });
  /** The runtime answers again after a restart: reopen a session it cut. */
  private readonly onRuntimeRestarted = () => {
    if (this.lost && !this.closed) void this.reconnect();
  };
  private readonly onTheme = () => {
    if (this.term) this.term.options.theme = xtermTheme(this);
  };
  private unlistenSettings: (() => void) | null = null;

  /** Settings → Terminal, live: font size, scrollback, cursor (refit on a new size). */
  private applySettings(): void {
    const term = this.term;
    if (!term) return;
    const next = xtermOptions(settings().terminal);
    const resize = term.options.fontSize !== next.fontSize;
    if (resize) term.options.fontSize = next.fontSize;
    if (term.options.scrollback !== next.scrollback) term.options.scrollback = next.scrollback;
    if (term.options.cursorStyle !== next.cursorStyle) term.options.cursorStyle = next.cursorStyle;
    if (term.options.cursorBlink !== next.cursorBlink) term.options.cursorBlink = next.cursorBlink;
    if (resize) this.scheduleResize();
  }

  static styles = [
    boxSizing,
    unsafeCSS(xtermCss),
    css`
      :host {
        display: block;
        position: relative;
        min-height: 0;
        min-width: 0;
        background: var(--bg-term);
      }
      .host {
        position: absolute;
        inset: 8px 10px;
      }
    `
  ];

  render() {
    return html`<div class="host"></div>`;
  }

  firstUpdated(): void {
    const host = this.renderRoot.querySelector<HTMLDivElement>(".host");
    if (!host) return;
    const openLink = (uri: string) => {
      this.dispatchEvent(new CustomEvent<string>("nsb-open-url", { detail: uri, bubbles: true, composed: true }));
    };
    const { term, fit } = newTerminal(this, host, openLink, (uri, at) =>
      notify({ tone: "info", title: `Open ${at}?`, detail: uri, action: { label: "Open in browser", run: () => openLink(uri) }, source: "pane" })
    );
    this.term = term;
    this.fit = fit;
    fit.fit();
    this.size = { cols: term.cols, rows: term.rows };

    const enc = new TextEncoder();
    term.onData((data) => this.input(enc.encode(data)));
    term.onBinary((data) => this.input(Uint8Array.from(data, (c) => c.charCodeAt(0) & 0xff)));

    this.observer = new ResizeObserver(() => this.scheduleResize());
    this.observer.observe(this);
    window.addEventListener(THEME_EVENT, this.onTheme);
    window.addEventListener(RUNTIME_RESTARTED_EVENT, this.onRuntimeRestarted);
    this.unlistenSettings = onSettings(() => this.applySettings());
    void this.listenAndOpen();
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("active") && this.active && this.listening && !this.everOpened && !this.closed) {
      void this.open();
    }
  }

  private async listenAndOpen(): Promise<void> {
    const unlisten = await onPtyExit((exit) => this.handleExit(exit));
    if (this.closed) {
      unlisten();
      return;
    }
    this.unlistenExit = unlisten;
    this.listening = true;
    if (this.active) await this.open();
  }

  private async open(): Promise<void> {
    this.everOpened = true;
    const session = ++this.session;
    this.opened = false;
    this.exited = false;
    this.lost = false;
    this.received = 0;
    this.pendingExit = null;
    this.acks.reset();
    this.sentSize = { ...this.size };
    this.beginReadiness();
    let agent: string | null;
    let resumed = false;
    let uncertain = false;
    let byId = false;
    try {
      const handle = await ptyOpen(this.paneId, this.sandbox, this.sentSize.cols, this.sentSize.rows, (bytes) => {
        if (session === this.session) this.output(bytes);
      });
      agent = handle?.agent ?? null;
      resumed = handle?.resumed ?? false;
      uncertain = handle?.resume_uncertain ?? false;
      byId = handle?.resumed_by_id ?? false;
    } catch (err) {
      if (session === this.session) this.fail(toApiError(err));
      return;
    }
    if (session !== this.session) return;
    if (this.closed) {
      this.closeSession();
      return;
    }
    if (this.exited) {
      // The process ended before the open resolved: nothing to send to.
      this.dropPendingInput();
      return;
    }
    this.opened = true;
    // A login shell is ready now; an agent is watched until it is.
    if (agent === null) this.agentReady();
    else this.watchAgent(agent, resumed, uncertain, byId);
    if (this.pendingInput.length > 0) {
      const bytes = concat(this.pendingInput);
      this.dropPendingInput();
      this.sendInput(bytes);
    }
    if (this.size.cols !== this.sentSize.cols || this.size.rows !== this.sentSize.rows) this.sendResize();
  }

  /**
   * Reopen the session. `fresh`: the sandbox runs again (Start, Restart,
   * Recreate), so its agent starts over on an empty terminal — the old
   * screen, scrollback and modes are dropped. Otherwise (`/reconnect`) the
   * scrollback stays, but the old agent's screen modes (alternate screen,
   * colours, hidden cursor, mouse and paste modes) are reset first, so the
   * new session doesn't draw over its leftovers.
   */
  async reconnect(opts: { fresh?: boolean } = {}): Promise<void> {
    if (this.closed) return;
    const term = this.term;
    if (opts.fresh) {
      term?.write(FULL_RESET);
      this.scanner = new AuthUrlScanner();
    } else if (term) {
      const alt = term.buffer.active.type === "alternate" ? LEAVE_ALT_SCREEN : "";
      term.write(`${alt}${LEAVE_MODES}\r\n\x1b[2m[reconnecting…]\x1b[0m\r\n`);
    }
    await this.open();
  }

  /**
   * A new session opens: its output is read from the start; until the open
   * answers it is only `opening` (an earlier wait's time and detail are
   * dropped), then an agent's wait or ready.
   */
  private beginReadiness(): void {
    this.stopReadyTimer();
    this.readiness = new AgentReadiness();
    this.agentName = "";
    this.resumed = false;
    this.resumeUncertain = false;
    this.resumedById = false;
    this.typed = false;
    this.opening = true;
    this.sendAgentState();
  }

  /** An open is under way and has not answered. */
  private opening = false;

  /** The session runs `agent`: its clock starts; readiness is checked on output and every {@link READY_POLL_MS}. */
  private watchAgent(agent: string, resumed: boolean, uncertain: boolean, byId = false): void {
    const r = this.readiness;
    if (!r) return;
    this.agentName = agent;
    this.resumed = resumed;
    this.resumeUncertain = uncertain;
    this.resumedById = byId;
    this.agentStartMs = Date.now();
    this.opening = false;
    r.start(Date.now());
    this.readyTimer = setInterval(() => this.checkAgent(), READY_POLL_MS);
    this.checkAgent();
  }

  private checkAgent(): void {
    const r = this.readiness;
    if (!r) return;
    if (r.check(Date.now(), this.term?.buffer.active.type === "alternate") !== null) this.agentReady();
    else this.sendAgentState();
  }

  /** Show the terminal now, the agent ready or not (the pane's *Show terminal*). */
  revealAgent(): void {
    this.agentReady();
  }

  /** The agent is ready (or the session ended): the terminal shows. */
  private agentReady(): void {
    this.stopReadyTimer();
    this.readiness = null;
    this.opening = false;
    this.sendAgentState();
  }

  private stopReadyTimer(): void {
    if (this.readyTimer !== null) clearInterval(this.readyTimer);
    this.readyTimer = null;
  }

  private sendAgentState(): void {
    const r = this.readiness;
    const now = Date.now();
    const wait: AgentWait | null = r && this.agentName !== "" ? { agent: this.agentName, startedMs: r.startedAt ?? now, detail: r.detail, show: r.showStep(now), resumed: this.resumed, uncertain: this.resumeUncertain, chosen: this.resumedById } : null;
    const opening = this.opening && wait === null;
    const key = wait ? JSON.stringify(wait) : opening ? "opening" : "ready";
    if (key === this.lastAgentState) return;
    this.lastAgentState = key;
    this.dispatchEvent(new CustomEvent<AgentStateDetail>("nsb-agent-state", { detail: { opening, wait } }));
  }

  private output(bytes: Uint8Array): void {
    this.received += bytes.length;
    this.readiness?.output(bytes, Date.now());
    const term = this.term;
    if (term) {
      // Checked once xterm has parsed it (the alternate screen is then known).
      term.write(bytes, () => {
        this.acks.add(bytes.length);
        if (this.readiness) this.checkAgent();
      });
      for (const url of this.scanner.scan(bytes)) {
        this.dispatchEvent(new CustomEvent<string>("nsb-auth-url", { detail: url, bubbles: true, composed: true }));
      }
    }
    this.finishExit();
  }

  private input(bytes: Uint8Array): void {
    if (this.exited || this.closed || this.paused) return;
    if (isTyping(bytes)) this.typed = true;
    if (!this.opened) {
      if (this.pendingInputBytes + bytes.length > MAX_PENDING_INPUT) return;
      this.pendingInput.push(bytes);
      this.pendingInputBytes += bytes.length;
      return;
    }
    this.sendInput(bytes);
  }

  /** Text sent now reaches the session (it is attached and not paused). */
  get ready(): boolean {
    return this.opened && !this.exited && !this.closed && !this.paused;
  }

  /** Send keystrokes/text to the session (also used for a palette line that is not a /command). */
  sendText(text: string): void {
    this.input(new TextEncoder().encode(text));
  }

  private sendInput(bytes: Uint8Array): void {
    ptyInput(this.paneId, bytes).catch((err: unknown) => this.warn("pty_input", err));
  }

  private dropPendingInput(): void {
    this.pendingInput = [];
    this.pendingInputBytes = 0;
  }

  private sendResize(): void {
    this.sentSize = { ...this.size };
    ptyResize(this.paneId, this.size.cols, this.size.rows).catch((err: unknown) => this.warn("pty_resize", err));
  }

  private scheduleResize(): void {
    if (this.resizeTimer !== null) clearTimeout(this.resizeTimer);
    this.resizeTimer = setTimeout(() => {
      this.resizeTimer = null;
      const term = this.term;
      if (!term || !this.fit) return;
      this.fit.fit();
      this.size = { cols: term.cols, rows: term.rows };
      // Before the open resolves the size is applied right after it.
      if (!this.opened) return;
      if (term.cols === this.sentSize.cols && term.rows === this.sentSize.rows) return;
      this.sendResize();
    }, RESIZE_DEBOUNCE_MS);
  }

  private handleExit(exit: PtyExit): void {
    if (exit.pane_id !== this.paneId) return;
    // A continued conversation that failed: decided before the exit ends the wait.
    // Not Goose's may-continue (its wrapper decides), not the user's own end
    // (Ctrl-C's 130, or anything typed since the open).
    const code = exit.code;
    const failed = this.resumed && !this.resumeUncertain && code !== null && code !== 0 && code !== SIGINT_EXIT && !exit.stopped;
    // A conversation chosen in Conversations is never swapped for a new one: the failure is shown.
    const chosen = this.resumedById;
    const atStart = failed && !chosen && !this.typed && this.readiness !== null && Date.now() - this.agentStartMs < RESUME_FALLBACK_MS;
    const agent = this.agentName || "The agent";
    const title = `${agent} exited (code ${code ?? "?"}) while ${chosen ? "opening the chosen conversation" : "continuing the last conversation"}`;
    this.resumed = false;
    this.resumedById = false;
    this.opened = false;
    this.exited = true;
    // A stopped sandbox has nothing to reconnect to (the pane offers Start).
    this.lost = exit.code === null && !exit.stopped;
    this.dropPendingInput();
    this.pendingExit = exit;
    // Nothing left to wait for: the terminal shows the exit.
    this.agentReady();
    this.finishExit();
    if (atStart) void this.newConversation(title);
    else if (failed)
      notify({
        tone: chosen ? "warning" : "info",
        title,
        action: { label: "Start new conversation", run: () => void this.newConversation(null) },
        source: "pane"
      });
  }

  /**
   * Reopen the session on a new conversation (`pane_new_conversation`, then a
   * fresh open). `fallback`: the title of the automatic fallback's notice
   * (the continued session ended at once), null when the user asked.
   */
  private async newConversation(fallback: string | null): Promise<void> {
    try {
      await paneNewConversation(this.paneId);
    } catch (err) {
      notifyError("Could not start a new conversation", err, { source: "pane" });
      return;
    }
    if (fallback !== null) notify({ tone: "info", title: fallback, detail: "Started a new one.", source: "pane" });
    await this.reconnect({ fresh: true });
  }

  /** Show a pending exit once all output sent before it has arrived. */
  private finishExit(): void {
    const exit = this.pendingExit;
    if (!exit || this.received < exit.bytes) return;
    this.pendingExit = null;
    this.acks.flush();
    const what = exit.code !== null ? `exited with code ${exit.code}` : "disconnected";
    const line = exit.stopped ? "sandbox stopped" : `process ${what}${exit.error ? `: ${exit.error}` : ""}`;
    this.term?.write(`\r\n\x1b[2m[${line}]\x1b[0m\r\n`);
    this.dispatchEvent(new CustomEvent<PtyExit>("nsb-pty-exit", { detail: exit, bubbles: true, composed: true }));
  }

  private fail(error: ApiError): void {
    this.agentReady();
    this.exited = true;
    this.lost = error.code === "RuntimeUnavailable";
    this.dropPendingInput();
    this.term?.write(`\x1b[31m${errorText(error)}\x1b[0m\r\n`);
    this.dispatchEvent(new CustomEvent<ApiError>("nsb-pty-error", { detail: error, bubbles: true, composed: true }));
  }

  private warn(what: string, err: unknown): void {
    console.warn(`nanosb: ${what}(pane ${this.paneId}) failed: ${toApiError(err).message}`);
  }

  private closeSession(): void {
    ptyClose(this.paneId).catch((err: unknown) => this.warn("pty_close", err));
  }

  focusTerminal(): void {
    this.term?.focus();
  }

  /** The terminal's text (scrollback included), for `/copy`. */
  bufferText(): string {
    const buf = this.term?.buffer.active;
    if (!buf) return "";
    const lines: string[] = [];
    for (let i = 0; i < buf.length; i++) lines.push(buf.getLine(i)?.translateToString(true) ?? "");
    return lines.join("\n").replace(/\s+$/, "");
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    // A move (removed and re-inserted in the same task) keeps the session.
    queueMicrotask(() => {
      if (!this.isConnected) this.teardown();
    });
  }

  private teardown(): void {
    if (this.closed) return;
    this.closed = true;
    if (this.opened) this.closeSession();
    this.opened = false;
    this.session++;
    this.dropPendingInput();
    this.stopReadyTimer();
    this.readiness = null;
    this.observer?.disconnect();
    this.observer = null;
    if (this.resizeTimer !== null) clearTimeout(this.resizeTimer);
    window.removeEventListener(THEME_EVENT, this.onTheme);
    window.removeEventListener(RUNTIME_RESTARTED_EVENT, this.onRuntimeRestarted);
    this.unlistenSettings?.();
    this.unlistenSettings = null;
    this.acks.dispose();
    this.unlistenExit?.();
    this.unlistenExit = null;
    this.term?.dispose();
    this.term = null;
    this.fit = null;
  }
}

customElements.define("nsb-terminal", NsbTerminal);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-terminal": NsbTerminal;
  }
}
