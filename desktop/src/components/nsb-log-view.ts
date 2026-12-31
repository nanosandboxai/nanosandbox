import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { logsFollow, logsStop, toApiError } from "../ipc/client";
import type { LogEvent } from "../ipc/bindings/LogEvent";
import type { LogLineDto } from "../ipc/bindings/LogLineDto";
import type { LogsHandle } from "../ipc/bindings/LogsHandle";
import { appendLines, formatLogLine } from "../drawer";
import { RUNTIME_RESTARTED_EVENT } from "../runtime-state";

/** How long new lines are batched before a render (ms). */
const FLUSH_MS = 50;

/**
 * A headless pane's body: the sandbox's log stream, read-only (headless
 * agents and imported sandboxes have no exec PTY to attach a terminal to).
 * Follows while `active` (the pane is shown and its sandbox exists) and
 * stops the stream (`logs_stop`) when it turns inactive or is removed — the
 * pane hidden, killed or closed; it resumes after the last line it got.
 */
export class NsbLogView extends LitElement {
  static properties = {
    sandbox: {},
    active: { type: Boolean },
    lines: { state: true },
    ended: { state: true },
    error: { state: true }
  };

  sandbox = "";
  active = false;
  lines: LogLineDto[] = [];
  /** Why the stream ended (`""` for a clean end), or null while following / idle. */
  ended: string | null = null;
  error: string | null = null;

  private handle: LogsHandle | null = null;
  /** Bumped on every start/stop, so a late event or open is dropped. */
  private gen = 0;
  private following = false;
  private cursor: string | null = null;
  private pending: LogLineDto[] = [];
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private stick = true;

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      flex: 1;
      background: var(--bg-term);
      color: var(--term-fg);
    }
    .logs {
      flex: 1;
      min-height: 0;
      overflow: auto;
      margin: 0;
      padding: 8px 10px;
      font: var(--fs-sm)/1.45 var(--mono);
      white-space: pre-wrap;
      overflow-wrap: anywhere;
    }
    .muted {
      color: var(--text-muted);
    }
    .end {
      flex: none;
      padding: 4px 10px;
      font: var(--fs-xs) var(--mono);
      color: var(--text-muted);
      border-top: 1px solid var(--border-subtle);
    }
    .end.err {
      color: var(--err);
    }
  `;

  /** The runtime answers again after a restart: follow again if its stream was cut. */
  private readonly onRuntimeRestarted = () => {
    if (this.active && !this.following && (this.error !== null || (this.ended !== null && this.ended !== ""))) void this.restart();
  };

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(RUNTIME_RESTARTED_EVENT, this.onRuntimeRestarted);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(RUNTIME_RESTARTED_EVENT, this.onRuntimeRestarted);
    this.stop();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("sandbox") && changed.get("sandbox") !== undefined) {
      this.stop();
      this.lines = [];
      this.cursor = null;
    }
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("active") || changed.has("sandbox")) {
      if (this.active && this.isConnected && !this.following) void this.start();
      else if (!this.active && this.following) this.stop();
    }
    const box = this.renderRoot.querySelector<HTMLElement>(".logs");
    if (box && this.stick) box.scrollTop = box.scrollHeight;
  }

  /** Follow from the last line received (from the recent history when none). */
  private async start(): Promise<void> {
    if (!this.sandbox) return;
    const gen = ++this.gen;
    this.following = true;
    this.ended = null;
    this.error = null;
    try {
      const handle = await logsFollow(this.sandbox, this.cursor, (ev) => {
        if (gen === this.gen) this.onEvent(ev);
      });
      if (gen !== this.gen) {
        void this.release(handle);
        return;
      }
      this.handle = handle;
    } catch (err) {
      if (gen === this.gen) {
        this.following = false;
        this.error = errorText(err);
      }
    }
  }

  /** Stop the stream (idempotent). */
  stop(): void {
    this.gen++;
    this.following = false;
    const handle = this.handle;
    this.handle = null;
    this.flush();
    if (handle) void this.release(handle);
  }

  /** `/reconnect`: follow again after the last line (e.g. after the stream ended). */
  async restart(): Promise<void> {
    this.stop();
    if (this.active) await this.start();
  }

  /** The text shown (`/copy`). */
  text(): string {
    return this.lines.map(formatLogLine).join("\n");
  }

  private async release(handle: LogsHandle): Promise<void> {
    try {
      await logsStop(handle);
    } catch (err) {
      console.warn(`nanosb: logs_stop failed: ${toApiError(err).message}`);
    }
  }

  private onEvent(ev: LogEvent): void {
    if (ev.kind === "Line") {
      this.pending.push(ev.line);
      this.flushTimer ??= setTimeout(() => this.flush(), FLUSH_MS);
      return;
    }
    this.flush();
    this.handle = null;
    this.following = false;
    this.ended = ev.error ?? "";
  }

  private flush(): void {
    if (this.flushTimer) clearTimeout(this.flushTimer);
    this.flushTimer = null;
    if (this.pending.length === 0) return;
    this.lines = appendLines(this.lines, this.pending);
    this.cursor = this.pending[this.pending.length - 1].cursor;
    this.pending = [];
  }

  private onScroll(e: Event): void {
    const box = e.target as HTMLElement;
    this.stick = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
  }

  render() {
    const footer = this.error
      ? html`<div class="end err" role="alert">Logs unavailable: ${this.error}</div>`
      : this.ended !== null
        ? html`<div class="end">${this.ended ? `Log stream ended: ${this.ended}` : "Log stream ended"}</div>`
        : nothing;
    return html`<pre class="logs" role="log" aria-label="Output of ${this.sandbox} (read-only)" @scroll=${(e: Event) => this.onScroll(e)}>${this.lines.length > 0
        ? this.text()
        : html`<span class="muted">${this.active ? "Waiting for output…" : ""}</span>`}</pre>
      ${footer}`;
  }
}

customElements.define("nsb-log-view", NsbLogView);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-log-view": NsbLogView;
  }
}
