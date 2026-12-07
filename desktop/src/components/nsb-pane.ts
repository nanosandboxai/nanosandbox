import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { Pane } from "../ipc/bindings/Pane";
import type { PaneStatus } from "../ipc/bindings/PaneStatus";
import type { PtyExit } from "../ipc/bindings/PtyExit";
import { toApiError } from "../ipc/client";
import type { NsbTerminal } from "./nsb-terminal";
import "./nsb-terminal";
import "./nsb-toast";

/** What a pane header asks the workspace to do. */
export type PaneAction = "focus" | "zoom" | "hide" | "kill";

export interface PaneActionDetail {
  id: number;
  action: PaneAction;
}

/** Header status text for a pane. */
export function paneStatusText(status: PaneStatus): string {
  switch (status.kind) {
    case "Loading":
      return status.step;
    case "Connected":
      return "live";
    case "Exited":
      return status.code !== null ? `exited ${status.code}` : "disconnected";
    case "Error":
      return `failed: ${status.msg}`;
  }
}

/** `Loading` step of a restored pane waiting for the runtime (`persist.rs` `WAITING_STEP`). */
export const WAITING_STEP = "Waiting for runtime";

/**
 * Whether the pane's terminal may open its session now. Not while a restored
 * pane waits for the runtime, and not for a sandbox that already exited
 * (`/reconnect` still opens it on request).
 */
export function canOpenTerminal(status: PaneStatus): boolean {
  switch (status.kind) {
    case "Loading":
      return status.step !== WAITING_STEP;
    case "Exited":
      return false;
    case "Connected":
    case "Error":
      return true;
  }
}

/** Status-dot modifier class (sketch: none = live, w = starting, i = idle, e = error). */
export function statusDot(status: PaneStatus): string {
  switch (status.kind) {
    case "Loading":
      return "w";
    case "Connected":
      return "";
    case "Exited":
      return "i";
    case "Error":
      return "e";
  }
}

/** The short id shown next to the agent: `nanosb/<id>` → `<id>`, else the sandbox name. */
export function shortId(pane: Pick<Pane, "sandbox" | "branch">): string {
  const m = pane.branch?.match(/^nanosb\/(.+)$/);
  return m ? m[1] : pane.sandbox;
}

/** Only web URLs are handed to the OS opener (the capability allows nothing else). */
export function isWebUrl(url: string): boolean {
  return /^https?:\/\//i.test(url);
}

/**
 * One workspace pane (sketch `.pane` / `.ph`): header with status dot, agent,
 * short id, branch and model chips and ⤢ ⊖ ⋯ actions, around one
 * `nsb-terminal`. Fires `nsb-pane-action` (detail: PaneActionDetail). Offers
 * detected sign-in links in a toast.
 */
export class NsbPane extends LitElement {
  static properties = {
    pane: { attribute: false },
    focused: { type: Boolean, reflect: true },
    zoomed: { type: Boolean, reflect: true },
    menuOpen: { state: true },
    authUrl: { state: true },
    notice: { state: true }
  };

  pane: Pane | null = null;
  focused = false;
  zoomed = false;
  menuOpen = false;
  /** A detected sign-in link awaiting the user's choice. */
  authUrl: string | null = null;
  /** Outcome of the last toast action (e.g. a failed open). */
  notice: string | null = null;

  static styles = css`
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      border: 1px solid var(--border);
      border-radius: 8px;
      background: var(--bg-term);
      overflow: hidden;
      position: relative;
    }
    :host([focused]) {
      border-color: var(--border-focus);
      box-shadow: 0 0 0 1px rgba(var(--accent-rgb), 0.15);
    }
    .ph {
      height: 28px;
      flex: none;
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 0 10px;
      background: var(--bg-header);
      border-bottom: 1px solid var(--border-subtle);
      font-size: 12px;
      min-width: 0;
    }
    .dot {
      width: 7px;
      height: 7px;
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
      font-weight: 600;
      white-space: nowrap;
    }
    .m {
      color: var(--text-muted);
      font: 11px var(--mono);
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .chip {
      font: 10.5px var(--mono);
      padding: 0 6px;
      border-radius: 4px;
      border: 1px solid var(--border);
      color: var(--text-subtle);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
      max-width: 160px;
    }
    .chip.br {
      color: var(--accent-2);
      border-color: rgba(139, 123, 255, 0.35);
    }
    .act {
      margin-left: auto;
      display: flex;
      gap: 6px;
      color: var(--text-muted);
      position: relative;
    }
    .act button {
      border: 0;
      background: transparent;
      color: inherit;
      cursor: pointer;
      font: 13px var(--sans);
      padding: 0 3px;
    }
    .act button:hover {
      color: var(--text);
    }
    .menu {
      position: absolute;
      top: 22px;
      right: 0;
      z-index: 5;
      min-width: 150px;
      display: flex;
      flex-direction: column;
      padding: 4px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--bg-elevated);
      box-shadow: 0 8px 24px rgba(0, 0, 0, 0.35);
    }
    .menu button {
      text-align: left;
      padding: 5px 8px;
      border-radius: 4px;
      font-size: 12px;
      color: var(--text);
    }
    .menu button:hover {
      background: var(--bg-input);
    }
    .menu button.danger {
      color: var(--err);
    }
    nsb-terminal {
      flex: 1;
    }
  `;

  private get terminal(): NsbTerminal | null {
    return this.renderRoot.querySelector("nsb-terminal");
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
    this.terminal?.focusTerminal();
  }

  /** `/reconnect`: reopen the terminal session. */
  reconnect(): Promise<void> {
    return this.terminal?.reconnect() ?? Promise.resolve();
  }

  /** `/copy`: copy the terminal's text to the clipboard. */
  async copy(): Promise<void> {
    const text = this.terminal?.bufferText() ?? "";
    await navigator.clipboard.writeText(text);
  }

  /** Plain text typed in the footer, sent like the TUI does (with Enter). */
  sendText(text: string): void {
    this.terminal?.sendText(`${text}\r`);
  }

  private onAuthUrl(url: string): void {
    this.authUrl = url;
    this.notice = null;
  }

  private async open(url: string): Promise<void> {
    if (!isWebUrl(url)) return;
    try {
      await openUrl(url);
      if (url === this.authUrl) this.authUrl = null;
    } catch (err) {
      this.notice = `Could not open the browser: ${toApiError(err).message}`;
    }
  }

  private async copyUrl(url: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(url);
      this.notice = "Copied to the clipboard.";
    } catch (err) {
      this.notice = `Could not copy: ${toApiError(err).message}`;
    }
  }

  private async copyOutput(): Promise<void> {
    this.menuOpen = false;
    try {
      await this.copy();
    } catch (err) {
      console.warn(`nanosb: copy failed: ${toApiError(err).message}`);
    }
  }

  private renderToast() {
    const url = this.authUrl;
    if (!url) return nothing;
    return html`<nsb-toast
      heading="Sign-in link detected"
      .body=${this.notice ?? url}
      .actions=${[
        { label: "Open in browser", run: () => void this.open(url) },
        { label: "Copy", run: () => void this.copyUrl(url) }
      ]}
      @nsb-dismiss=${() => (this.authUrl = null)}
    ></nsb-toast>`;
  }

  private renderMenu() {
    if (!this.menuOpen) return nothing;
    return html`<div class="menu" role="menu">
      <button role="menuitem" @click=${() => {
        this.menuOpen = false;
        void this.reconnect();
      }}>Reconnect</button>
      <button role="menuitem" @click=${() => void this.copyOutput()}>Copy output</button>
      <button role="menuitem" class="danger" @click=${() => this.act("kill")}>Kill…</button>
    </div>`;
  }

  render() {
    const pane = this.pane;
    if (!pane) return nothing;
    return html`
      <div class="ph" @mousedown=${() => !this.focused && this.act("focus")}>
        <span class="dot ${statusDot(pane.status)}"></span>
        <span class="n">${pane.display_name ?? pane.agent ?? pane.sandbox}</span>
        <span class="m">${shortId(pane)}</span>
        ${pane.branch ? html`<span class="chip br">${pane.branch}</span>` : nothing}
        ${pane.model ? html`<span class="chip">${pane.model}</span>` : nothing}
        ${pane.mode === "Headless" ? html`<span class="chip">headless</span>` : nothing}
        ${pane.status.kind === "Connected" ? nothing : html`<span class="m status">${paneStatusText(pane.status)}</span>`}
        <span class="act">
          <button aria-label="Zoom" title="Zoom (⌘⏎)" @click=${() => this.act("zoom")}>⤢</button>
          <button aria-label="Hide" title="Hide (⌘W)" @click=${() => this.act("hide")}>⊖</button>
          <button aria-label="More" title="More" aria-haspopup="menu" @click=${() => (this.menuOpen = !this.menuOpen)}>⋯</button>
          ${this.renderMenu()}
        </span>
      </div>
      <nsb-terminal
        .sandbox=${pane.sandbox}
        .paneId=${pane.id}
        .active=${canOpenTerminal(pane.status)}
        @focusin=${() => !this.focused && this.act("focus")}
        @nsb-auth-url=${(e: CustomEvent<string>) => this.onAuthUrl(e.detail)}
        @nsb-open-url=${(e: CustomEvent<string>) => void this.open(e.detail)}
        @nsb-pty-exit=${(e: CustomEvent<PtyExit>) => e.stopPropagation()}
        @nsb-pty-error=${(e: CustomEvent<ApiError>) => e.stopPropagation()}
      ></nsb-terminal>
      ${this.renderToast()}
    `;
  }
}

customElements.define("nsb-pane", NsbPane);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-pane": NsbPane;
  }
}
