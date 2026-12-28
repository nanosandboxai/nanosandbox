// When the agent a pane's terminal started is ready to use (pure: fed the
// session's output bytes, whether xterm shows the alternate screen, and the
// time; no DOM, no IPC).
//
// Every terminal open runs the pane command anew (`desktop-pane.json`:
// create, Start, Restart, Recreate, Retry, Apply and recreate, a reconnect,
// a restored pane; the agent continues its last conversation when it has
// one, resume.rs), so the pane keeps its start-up view over the terminal,
// with a last step "Starting <agent>", until the agent is ready:
//
// 1. it enters the alternate screen (its full-screen UI is up), or
// 2. it printed meaningful output — at least MIN_LINES different visible
//    lines (a leading spinner frame or bullet ignored), or a last line that
//    looks like a prompt (ends in > $ # % : ?, an angle quote, or a yes / no
//    choice such as "(y/N)") — and then no visible output for
//    READY_QUIET_MS, or any visible output whose last line is not progress
//    (ending in "...", "…", a percentage or a spinner frame) and then none
//    for READY_QUIET_ANY_MS, or
// 3. READY_CAP_MS passed: the terminal is shown as it is.
//
// Lines and escapes are read whole across chunks. A spinner redrawing one
// line keeps it waiting (never quiet), and so does a static progress line
// ("Starting background server..."). A quiet rule can still reveal an
// agent mid-start (three lines of banner, then 1.5 s of silence). The step is drawn only once SHOW_AFTER_MS passed, so an agent
// ready sooner never flashes it. The session stays attached throughout.
import type { StartupStep } from "./ipc/bindings/StartupStep";

/** Quiet time after meaningful output that counts as ready. */
export const READY_QUIET_MS = 1500;
/** Quiet time after any visible output that counts as ready (an agent waiting for input after a line or two). */
export const READY_QUIET_ANY_MS = 3000;
/** The longest the terminal is hidden: then it is shown as it is. */
export const READY_CAP_MS = 90_000;
/** The step "Starting <agent>" is drawn only after this (no flash for a fast agent). */
export const SHOW_AFTER_MS = 300;
/** Different visible lines that make output meaningful. */
export const MIN_LINES = 3;
/** The detail line's length at most. */
const DETAIL_MAX = 120;

/** Why the terminal was revealed. */
export type ReadyReason = "alt-screen" | "quiet" | "cap";

/** CSI sequences that move the cursor (a new place on the screen: a line break for counting). */
const CURSOR_MOVE = /\x1b\[[0-9;?]*[ABEFGHdf]/g;
/** Any other escape: CSI, OSC (BEL or ST ended), DCS / PM / APC strings, charset and two-byte escapes. */
const ESCAPES = /\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b[P^_][^\x1b]*(?:\x1b\\)?|\x1b[()*+][0-9A-Za-z]|\x1b[@-Z\\-_=>78]/g;
/** Control characters other than line breaks. */
const CONTROLS = /[\x00-\x09\x0b\x0c\x0e-\x1f\x7f]/g;
/** Entering the alternate screen (DEC private modes 1049, 1047, 47). */
const ALT_ENTER = /\x1b\[\?(?:1049|1047|47)h/;
/** A spinner frame, bullet or box edge before a line's words (a redrawn spinner line stays one line). */
const LEAD = /^[^\p{L}\p{N}]+/u;
/** A prompt-like line end: > $ # % : ?, a heavy or single angle quote, or a yes / no choice ("(y/N)", "[Y/n]"). */
const PROMPT = /(?:[>$#%:?\u276f\u203a\u00bb]|\([yn]\/[yn]\)|\[[yn]\/[yn]\])$/i;
/** A line that says work goes on: ends in "..." or "…", a percentage, or a spinner frame (braille, | / - \\). */
const PROGRESS = /(?:\.\.\.|\u2026|\d+(?:\.\d+)?\s*%|[\u2800-\u28ff|/\\-])$/;
/** Where a line ends: a line break or a cursor move. */
const BREAKS = /\r|\n|\x1b\[[0-9;?]*[ABEFGHdf]/g;
/** An escape cut off at the end of the output so far (its rest comes in the next chunk). */
const PARTIAL_ESCAPE = /\x1b(?:\[[0-?]*[ -/]*|\][^\x07\x1b]*|[P^_][^\x1b]*|[()*+])?$/;
/** The longest unfinished line kept between chunks. */
const PENDING_MAX = 4096;

/**
 * An unfinished line kept for the next chunk, at most PENDING_MAX long; cut
 * shorter, it starts at an escape (a cut-off escape would leave junk).
 */
function keepTail(text: string): string {
  if (text.length <= PENDING_MAX) return text;
  const cut = text.slice(-PENDING_MAX);
  const esc = cut.indexOf("\x1b");
  return esc > 0 ? cut.slice(esc) : cut;
}

/** The visible lines of a chunk of terminal output, trimmed, blank ones dropped. */
export function visibleLines(text: string): string[] {
  return text
    .replace(CURSOR_MOVE, "\n")
    .replace(ESCAPES, "")
    .replace(CONTROLS, "")
    .split(/[\r\n]+/)
    .map((l) => l.trim())
    .filter((l) => l !== "");
}

/** Tracks one terminal session's agent from open to ready. */
export class AgentReadiness {
  private readonly decoder = new TextDecoder();
  /** The end of the previous chunk, so an escape split across chunks is still seen. */
  private tail = "";
  /** The output since the last line end (an unfinished line, perhaps an escape cut off): read again with the next chunk. */
  private pending = "";
  private startMs: number | null = null;
  private bytes = 0;
  private altSeen = false;
  private readonly distinct = new Set<string>();
  private lastLine = "";
  private lastVisibleMs: number | null = null;
  private readyAt: number | null = null;

  /** The agent's latest visible line ("" before any). */
  get detail(): string {
    return this.lastLine.length > DETAIL_MAX ? `${this.lastLine.slice(0, DETAIL_MAX - 1)}…` : this.lastLine;
  }

  /** Epoch ms the session opened (null before {@link start}). */
  get startedAt(): number | null {
    return this.startMs;
  }

  /** The session is open (the pane connected): the clock starts. Output before it still counts. */
  start(nowMs: number): void {
    this.startMs = nowMs;
  }

  /** Output of this session. */
  output(bytes: Uint8Array, nowMs: number): void {
    this.bytes += bytes.length;
    const text = this.decoder.decode(bytes, { stream: true });
    const joined = this.tail + text;
    if (ALT_ENTER.test(joined)) this.altSeen = true;
    this.tail = joined.slice(-8);
    // Lines are read whole: what follows the last line end waits for the next chunk.
    const before = this.pending;
    const all = before + text;
    let end = 0;
    for (const m of all.matchAll(BREAKS)) end = (m.index ?? 0) + m[0].length;
    const done = visibleLines(all.slice(0, end));
    this.pending = keepTail(all.slice(end));
    const open = visibleLines(this.pending.replace(PARTIAL_ESCAPE, ""));
    for (const l of done) {
      const key = l.replace(LEAD, "");
      if (key !== "" && this.distinct.size < 64) this.distinct.add(key);
    }
    const last = open.at(-1) ?? done.at(-1);
    if (last !== undefined) this.lastLine = last;
    // Something new to see (not only escapes): the quiet time starts over.
    const seen = (s: string) => visibleLines(s.replace(PARTIAL_ESCAPE, "")).join("").length;
    if (seen(all) > seen(before)) this.lastVisibleMs = nowMs;
  }

  /**
   * Whether the agent is ready at `nowMs` (null: not yet). `altScreen`: xterm
   * shows the alternate screen; counted only once this session printed
   * something (before that it is the previous session's screen).
   */
  check(nowMs: number, altScreen: boolean): ReadyReason | null {
    if (this.startMs === null) return null;
    const reason = this.reason(nowMs, altScreen);
    if (reason !== null && this.readyAt === null) this.readyAt = nowMs;
    return reason;
  }

  private reason(nowMs: number, altScreen: boolean): ReadyReason | null {
    if (this.altSeen || (altScreen && this.bytes > 0)) return "alt-screen";
    // A progress line is no prompt ("45%" is not a "%" prompt).
    const meaningful = this.distinct.size >= MIN_LINES || (PROMPT.test(this.lastLine) && !PROGRESS.test(this.lastLine));
    const quiet = this.lastVisibleMs === null ? 0 : nowMs - this.lastVisibleMs;
    if (this.lastVisibleMs !== null && meaningful && quiet >= READY_QUIET_MS) return "quiet";
    // A line or two, then quiet: ready, unless the last line says work goes on ("Starting background server...").
    if (this.lastVisibleMs !== null && !PROGRESS.test(this.lastLine) && quiet >= READY_QUIET_ANY_MS) return "quiet";
    if (this.startMs !== null && nowMs - this.startMs >= READY_CAP_MS) return "cap";
    return null;
  }

  /** Whether the step "Starting <agent>" is drawn at `nowMs`: started, not ready, past the no-flash delay. */
  showStep(nowMs: number): boolean {
    return this.startMs !== null && this.readyAt === null && nowMs - this.startMs >= SHOW_AFTER_MS;
  }
}

/** What a pane shows while its agent starts (`nsb-terminal`'s `nsb-agent-state`). */
export interface AgentWait {
  /** The agent's display name ("Codex"). */
  agent: string;
  /** Epoch ms the session opened (the step's time counts from it). */
  startedMs: number;
  /** The agent's latest output line. */
  detail: string;
  /** Past the no-flash delay: the step is drawn. */
  show: boolean;
  /** The agent continues its last conversation (`PtyHandle.resumed`): the detail says so first. */
  resumed?: boolean;
  /** It only may continue (`PtyHandle.resume_uncertain`: Goose's wrapper asks goose). */
  uncertain?: boolean;
  /** It opens a conversation chosen in *Conversations* (`PtyHandle.resumed_by_id`). */
  chosen?: boolean;
}

/** The detail of "Starting <agent>" when the agent continues its last conversation. */
export const CONTINUING = "Continuing the last conversation";
/** The same when it only may continue (Goose). */
export const MAY_CONTINUE = "Continuing the last conversation if there is one";
/** The same when it opens a conversation chosen in *Conversations*. */
export const OPENING_CHOSEN = "Opening the chosen conversation";

/** The agent step's detail: its latest line, after what it continues. */
function continuingDetail(wait: AgentWait): string | null {
  const lead = wait.chosen ? OPENING_CHOSEN : wait.uncertain ? MAY_CONTINUE : wait.resumed ? CONTINUING : null;
  if (lead === null) return wait.detail === "" ? null : wait.detail;
  return wait.detail === "" ? lead : `${lead} · ${wait.detail}`;
}

/**
 * The start-up list while the agent starts: the steps before it (those of
 * the open that just finished, a running one now done) and, once it shows,
 * "Starting <agent>" running with the agent's latest line as its detail
 * (after "Continuing the last conversation" when it continues one).
 */
export function agentWaitSteps(before: readonly StartupStep[], wait: AgentWait): StartupStep[] {
  const done = before.map((s): StartupStep =>
    s.state === "active" ? { ...s, state: "done", elapsed_ms: s.started_ms !== null ? Math.max(0, wait.startedMs - s.started_ms) : null, detail: null, bytes_done: null, bytes_total: null } : s
  );
  if (!wait.show) return done;
  return [
    ...done,
    {
      id: "agent-ready",
      label: `Starting ${wait.agent}`,
      state: "active",
      started_ms: wait.startedMs,
      elapsed_ms: null,
      detail: continuingDetail(wait),
      bytes_done: null,
      bytes_total: null
    }
  ];
}
