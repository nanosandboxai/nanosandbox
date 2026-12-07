import { LitElement, css, html, unsafeCSS } from "lit";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import xtermCss from "@xterm/xterm/css/xterm.css?inline";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onPtyExit, ptyAck, ptyClose, ptyInput, ptyOpen, ptyResize, toApiError } from "../ipc/client";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { PtyExit } from "../ipc/bindings/PtyExit";
import { extractUrls, offerableAuthUrls, urlDedupKey } from "../urls";

/** Acknowledge rendered output once this much is pending (or after ACK_DELAY_MS). */
const ACK_BYTES = 256 * 1024;
const ACK_DELAY_MS = 20;
/** Debounce for PTY resizes while the pane is being resized. */
const RESIZE_DEBOUNCE_MS = 50;

let nextPaneId = 1;

/** A fresh id for a terminal pane (unique for this WebView's lifetime). */
export function allocatePaneId(): number {
  return nextPaneId++;
}

/**
 * Accumulates rendered byte counts and acknowledges them in batches, so flow
 * control costs one IPC call per ~256 KiB rather than one per write.
 */
export class AckBatcher {
  private pending = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    private readonly send: (bytes: number) => void,
    private readonly threshold = ACK_BYTES,
    private readonly delayMs = ACK_DELAY_MS
  ) {}

  add(bytes: number): void {
    this.pending += bytes;
    if (this.pending >= this.threshold) this.flush();
    else if (this.timer === null) this.timer = setTimeout(() => this.flush(), this.delayMs);
  }

  flush(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    if (this.pending === 0) return;
    const n = this.pending;
    this.pending = 0;
    this.send(n);
  }

  dispose(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.pending = 0;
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

/**
 * One xterm.js terminal bound to an exec-pty session in `sandbox`.
 * Fires `nsb-auth-url` (detail: url), `nsb-pty-exit` (detail: PtyExit) and
 * `nsb-pty-error` (detail: ApiError).
 */
export class NsbTerminal extends LitElement {
  static properties = {
    sandbox: {},
    paneId: { type: Number }
  };

  sandbox = "";
  paneId = allocatePaneId();

  private term: Terminal | null = null;
  private fit: FitAddon | null = null;
  private observer: ResizeObserver | null = null;
  private resizeTimer: ReturnType<typeof setTimeout> | null = null;
  private unlistenExit: UnlistenFn | null = null;
  private opened = false;
  private closed = false;
  private size = { cols: 0, rows: 0 };
  private readonly scanner = new AuthUrlScanner();
  private readonly acks = new AckBatcher((n) => {
    ptyAck(this.paneId, n).catch((err: unknown) => this.warn("pty_ack", err));
  });

  static styles = [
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
        inset: 8px 4px 4px 10px;
      }
    `
  ];

  render() {
    return html`<div class="host"></div>`;
  }

  firstUpdated(): void {
    const host = this.renderRoot.querySelector<HTMLDivElement>(".host");
    if (!host) return;
    const term = new Terminal({
      allowProposedApi: true, // unicode11
      cursorBlink: true,
      fontFamily: getComputedStyle(this).getPropertyValue("--mono").trim() || "ui-monospace, monospace",
      fontSize: 12,
      lineHeight: 1.2,
      scrollback: 5000,
      theme: { background: "#0c0b11", foreground: "#d7d3de", cursor: "#ff6b6b", selectionBackground: "#8b7bff55" }
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new Unicode11Addon());
    term.unicode.activeVersion = "11";
    term.loadAddon(
      new WebLinksAddon((_event, uri) => {
        this.dispatchEvent(new CustomEvent<string>("nsb-open-url", { detail: uri, bubbles: true, composed: true }));
      })
    );
    term.open(host);
    this.loadWebgl(term);
    this.term = term;
    this.fit = fit;
    fit.fit();
    this.size = { cols: term.cols, rows: term.rows };

    const enc = new TextEncoder();
    term.onData((data) => this.input(enc.encode(data)));
    term.onBinary((data) => this.input(Uint8Array.from(data, (c) => c.charCodeAt(0) & 0xff)));

    this.observer = new ResizeObserver(() => this.scheduleResize());
    this.observer.observe(this);
    void this.open();
    term.focus();
  }

  /** WebGL renderer; on failure or context loss xterm's DOM renderer takes over. */
  private loadWebgl(term: Terminal): void {
    try {
      const webgl = new WebglAddon();
      webgl.onContextLoss(() => webgl.dispose());
      term.loadAddon(webgl);
    } catch (err) {
      console.warn(`nanosb: WebGL renderer unavailable, using the DOM renderer: ${String(err)}`);
    }
  }

  private async open(): Promise<void> {
    const unlisten = await onPtyExit((exit) => this.handleExit(exit));
    if (this.closed) {
      unlisten();
      return;
    }
    this.unlistenExit = unlisten;
    try {
      await ptyOpen(this.paneId, this.sandbox, this.size.cols, this.size.rows, (bytes) => this.output(bytes));
      if (this.closed) {
        this.closeSession();
        return;
      }
      this.opened = true;
    } catch (err) {
      this.fail(toApiError(err));
    }
  }

  private output(bytes: Uint8Array): void {
    const term = this.term;
    if (!term) return;
    term.write(bytes, () => this.acks.add(bytes.length));
    for (const url of this.scanner.scan(bytes)) {
      this.dispatchEvent(new CustomEvent<string>("nsb-auth-url", { detail: url, bubbles: true, composed: true }));
    }
  }

  private input(bytes: Uint8Array): void {
    if (!this.opened) return;
    ptyInput(this.paneId, bytes).catch((err: unknown) => this.warn("pty_input", err));
  }

  private scheduleResize(): void {
    if (this.resizeTimer !== null) clearTimeout(this.resizeTimer);
    this.resizeTimer = setTimeout(() => {
      this.resizeTimer = null;
      const term = this.term;
      if (!term || !this.fit) return;
      this.fit.fit();
      if (term.cols === this.size.cols && term.rows === this.size.rows) return;
      this.size = { cols: term.cols, rows: term.rows };
      if (!this.opened) return;
      ptyResize(this.paneId, term.cols, term.rows).catch((err: unknown) => this.warn("pty_resize", err));
    }, RESIZE_DEBOUNCE_MS);
  }

  private handleExit(exit: PtyExit): void {
    if (exit.pane_id !== this.paneId) return;
    this.opened = false;
    this.acks.flush();
    const what = exit.code !== null ? `exited with code ${exit.code}` : "disconnected";
    this.term?.write(`\r\n\x1b[2m[process ${what}${exit.error ? `: ${exit.error}` : ""}]\x1b[0m\r\n`);
    this.dispatchEvent(new CustomEvent<PtyExit>("nsb-pty-exit", { detail: exit, bubbles: true, composed: true }));
  }

  private fail(error: ApiError): void {
    this.term?.write(`\x1b[31m${error.message}\x1b[0m\r\n`);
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

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.closed = true;
    if (this.opened) this.closeSession();
    this.opened = false;
    this.observer?.disconnect();
    this.observer = null;
    if (this.resizeTimer !== null) clearTimeout(this.resizeTimer);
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
