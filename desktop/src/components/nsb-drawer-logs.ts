import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { logsFollow, logsStop, toApiError } from "../ipc/client";
import type { LogEvent } from "../ipc/bindings/LogEvent";
import type { LogLineDto } from "../ipc/bindings/LogLineDto";
import type { LogsHandle } from "../ipc/bindings/LogsHandle";
import { appendLines, formatLogLine } from "../drawer";
import { drawerStyles } from "./drawer.styles";

/** How long new lines are batched before a render (ms). */
const FLUSH_MS = 50;

/**
 * Drawer Logs tab: follows the sandbox's log stream while it is shown. The
 * stream stops (`logs_stop`) when the tab is removed — another tab, another
 * sandbox, the drawer closing — and Resume picks up after the last line.
 */
export class NsbDrawerLogs extends LitElement {
  static properties = {
    sandbox: {},
    tail: { attribute: false },
    lines: { state: true },
    ended: { state: true },
    error: { state: true }
  };

  sandbox = "";
  /** History lines a fresh follow starts with (`/logs n`); null = the runtime default. */
  tail: number | null = null;
  lines: LogLineDto[] = [];
  /** Why the stream ended (`""` for a clean end), or null while following. */
  ended: string | null = null;
  error: string | null = null;

  private handle: LogsHandle | null = null;
  /** Bumped on every (re)start/stop, so a late event or open is dropped. */
  private gen = 0;
  private pending: LogLineDto[] = [];
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private stick = true;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 8px;
      min-height: 0;
      flex: 1;
    }
    .logs {
      flex: 1;
      min-height: 0;
      overflow: auto;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    if (this.sandbox) void this.start(null);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.stop();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("sandbox") && changed.get("sandbox") !== undefined && this.isConnected) {
      this.stop();
      this.lines = [];
      this.cursor = null;
      void this.start(null);
    }
  }

  protected updated(): void {
    const box = this.renderRoot.querySelector<HTMLElement>(".logs");
    if (box && this.stick) box.scrollTop = box.scrollHeight;
  }

  /** The last line received (Resume continues after it, even after Clear). */
  cursor: string | null = null;

  /** Start following, after `cursor` when given. */
  async start(cursor: string | null): Promise<void> {
    const gen = ++this.gen;
    this.ended = null;
    this.error = null;
    try {
      const handle = await logsFollow(
        this.sandbox,
        cursor,
        (ev) => {
          if (gen === this.gen) this.onEvent(ev);
        },
        cursor === null ? this.tail : null
      );
      if (gen !== this.gen) {
        // Stopped (or restarted) while opening: end this one now.
        void this.release(handle);
        return;
      }
      this.handle = handle;
    } catch (err) {
      if (gen === this.gen) this.error = errorText(err);
    }
  }

  /** The text shown. */
  text(): string {
    return this.lines.map(formatLogLine).join("\n");
  }

  /** Start over from the last `tail` lines (`/logs n` on a tab already showing). */
  restart(): void {
    this.stop();
    this.lines = [];
    this.cursor = null;
    void this.start(null);
  }

  /** Stop the stream (idempotent). */
  stop(): void {
    this.gen++;
    const handle = this.handle;
    this.handle = null;
    this.flush();
    if (handle) void this.release(handle);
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

  private renderStatus() {
    if (this.error) return html`<div class="notice" role="alert">${this.error}</div>`;
    if (this.ended === null) return html`<span>Following · ${this.lines.length} lines</span>`;
    return html`<span>${this.ended ? `Stream ended: ${this.ended}` : "Stream ended"}</span>`;
  }

  render() {
    const stopped = this.ended !== null || this.error !== null;
    return html`
      <div class="bar">
        ${this.renderStatus()}
        <span class="r">
          ${stopped ? html`<button class="btn" @click=${() => void this.start(this.cursor)}>Resume</button>` : nothing}
          <button class="btn ghost" ?disabled=${this.lines.length === 0} @click=${() => (this.lines = [])}>Clear</button>
        </span>
      </div>
      <div class="logs" role="log" aria-label="Logs of ${this.sandbox}" @scroll=${(e: Event) => this.onScroll(e)}>${this.lines.length > 0
          ? this.lines.map(formatLogLine).join("\n")
          : html`<span class="muted">${stopped ? "No log lines." : "Waiting for log lines…"}</span>`}</div>
    `;
  }
}

customElements.define("nsb-drawer-logs", NsbDrawerLogs);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-drawer-logs": NsbDrawerLogs;
  }
}
