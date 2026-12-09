import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { shortcut } from "../keymap";
import { keyHint, withHint } from "../key-hints";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { Pane } from "../ipc/bindings/Pane";
import type { PtyExit } from "../ipc/bindings/PtyExit";
import { toApiError } from "../ipc/client";
import { canFollowLogs, canOpenTerminal, isAttaching, isWebUrl, loadingSteps, paneStatusText, shortId, statusDot } from "../panes";
import { barIcon, barIconStyles, iconButtonStyles } from "./icons";
import type { NsbTerminal } from "./nsb-terminal";
import type { NsbLogView } from "./nsb-log-view";
import "./nsb-terminal";
import "./nsb-log-view";
import "./nsb-toast";
import "@nanosandbox/ui/progress";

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
  static properties = {
    pane: { attribute: false },
    focused: { type: Boolean, reflect: true },
    zoomed: { type: Boolean, reflect: true },
    // Reactive so a hidden headless pane stops following its logs.
    hidden: { type: Boolean, reflect: true },
    menuOpen: { state: true },
    authUrl: { state: true },
    notice: { state: true },
    steps: { state: true }
  };

  pane: Pane | null = null;
  focused = false;
  zoomed = false;
  menuOpen = false;
  /** A detected sign-in link awaiting the user's choice. */
  authUrl: string | null = null;
  /** Outcome of the last toast action (e.g. a failed open). */
  notice: string | null = null;
  /** `Loading` steps seen so far, oldest first (the step list's done items). */
  steps: string[] = [];

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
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
    .chip.e {
      color: var(--err);
    }
    .act {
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
      font: 12px var(--sans);
      padding: 0;
    }
    .act button:hover {
      color: var(--text);
    }
    ${iconButtonStyles}
    /* The 28 px header: icon actions take the 24 px minimum hit target. */
    .act button.ib {
      width: 24px;
      height: 24px;
    }
    .menu {
      position: absolute;
      top: 26px;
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
    .body {
      flex: 1;
      position: relative;
      display: flex;
      min-height: 0;
    }
    nsb-terminal {
      flex: 1;
    }
    .loading {
      position: absolute;
      inset: 0;
      display: grid;
      place-items: center;
      padding: 8px 10px;
      background: var(--bg-term);
      color: var(--text-muted);
      font-family: var(--sans);
    }
    .steps {
      font-size: 12px;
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
  `;

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (!changed.has("pane")) return;
    const status = this.pane?.status;
    if (status?.kind !== "Loading") {
      if (this.steps.length > 0) this.steps = [];
    } else if (this.steps[this.steps.length - 1] !== status.step) {
      this.steps = [...this.steps.filter((s) => s !== status.step), status.step];
    }
  }

  private get terminal(): NsbTerminal | null {
    return this.renderRoot.querySelector("nsb-terminal");
  }

  private get logView(): NsbLogView | null {
    return this.renderRoot.querySelector("nsb-log-view");
  }

  /** Headless panes (no exec PTY) show the sandbox's logs read-only. */
  private get headless(): boolean {
    return this.pane?.mode === "Headless";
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
    if (this.headless) return this.logView?.restart() ?? Promise.resolve();
    return this.terminal?.reconnect() ?? Promise.resolve();
  }

  /** `/copy`: copy the terminal's text to the clipboard. */
  async copy(): Promise<void> {
    const text = (this.headless ? this.logView?.text() : this.terminal?.bufferText()) ?? "";
    await navigator.clipboard.writeText(text);
  }

  /** Plain text run from the palette, sent like the TUI does (with Enter). */
  sendText(text: string): void {
    // A headless pane is read-only.
    if (this.headless) return;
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
      heading=${this.pane?.agent ? `Sign-in link detected · ${this.pane.agent}` : "Sign-in link detected"}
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
      <button role="menuitem" class="danger" @click=${() => this.act("kill")}>Kill</button>
    </div>`;
  }

  private renderChips(pane: Pane) {
    const headless = pane.mode === "Headless";
    if (pane.status.kind === "Loading" && !(headless && isAttaching(pane.status))) return html`<span class="chip">starting</span>`;
    // A headless pane shows its exit in the output; an interactive one in the header.
    const status =
      pane.status.kind === "Error" || (pane.status.kind === "Exited" && !headless)
        ? html`<span class="chip ${pane.status.kind === "Error" ? "e" : ""}" title=${paneStatusText(pane.status)}
            >${paneStatusText(pane.status)}</span
          >`
        : nothing;
    return html`
      ${pane.branch ? html`<span class="chip br">${pane.branch}</span>` : nothing}
      ${pane.model ? html`<span class="chip">${pane.model}</span>` : nothing}
      ${headless ? html`<span class="chip">headless</span>` : nothing}
      ${status}
    `;
  }

  private renderSteps(pane: Pane) {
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
    return html`
      <div class="ph" @mousedown=${() => !this.focused && this.act("focus")}>
        <span class="dot ${pane.mode === "Headless" && isAttaching(pane.status) ? "" : statusDot(pane.status)}"></span>
        <span class="n">${pane.display_name ?? pane.agent ?? pane.sandbox}</span>
        <span class="m">${shortId(pane)}</span>
        ${this.renderChips(pane)}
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
          ? html`<nsb-log-view .sandbox=${pane.sandbox} .active=${canFollowLogs(pane.status) && !this.hidden}></nsb-log-view>`
          : html`<nsb-terminal
          .sandbox=${pane.sandbox}
          .paneId=${pane.id}
          .active=${canOpenTerminal(pane.status)}
          @focusin=${() => !this.focused && this.act("focus")}
          @nsb-auth-url=${(e: CustomEvent<string>) => this.onAuthUrl(e.detail)}
          @nsb-open-url=${(e: CustomEvent<string>) => void this.open(e.detail)}
          @nsb-pty-exit=${(e: CustomEvent<PtyExit>) => e.stopPropagation()}
          @nsb-pty-error=${(e: CustomEvent<ApiError>) => e.stopPropagation()}
        ></nsb-terminal>`}
        ${this.renderSteps(pane)}
      </div>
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
