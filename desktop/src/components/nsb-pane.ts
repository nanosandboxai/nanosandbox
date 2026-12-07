import { LitElement, css, html, nothing } from "lit";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { PtyExit } from "../ipc/bindings/PtyExit";
import { toApiError } from "../ipc/client";
import "./nsb-terminal";
import "./nsb-toast";

export type PaneState = "live" | "exited" | "failed";

/** Header status text for a pane. */
export function paneStatus(state: PaneState, exit: PtyExit | null, error: ApiError | null): string {
  switch (state) {
    case "live":
      return "live";
    case "exited":
      return exit?.code !== null && exit?.code !== undefined ? `exited ${exit.code}` : "disconnected";
    case "failed":
      return error ? `failed: ${error.message}` : "failed";
  }
}

/** Only web URLs are handed to the OS opener (the capability allows nothing else). */
export function isWebUrl(url: string): boolean {
  return /^https?:\/\//i.test(url);
}

/**
 * Terminal pane chrome (sketch `.pane` / `.ph` / `.term`) around one
 * `nsb-terminal`. Offers detected sign-in links in a toast. Fires `nsb-close`.
 */
export class NsbPane extends LitElement {
  static properties = {
    sandbox: {},
    state: { attribute: false },
    exit: { attribute: false },
    error: { attribute: false },
    authUrl: { attribute: false },
    notice: { attribute: false }
  };

  sandbox = "";
  state: PaneState = "live";
  exit: PtyExit | null = null;
  error: ApiError | null = null;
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
    :host(:focus-within) {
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
    }
    .dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: var(--ok);
    }
    .dot.i {
      background: var(--idle);
    }
    .dot.e {
      background: var(--err);
    }
    .n {
      font-weight: 600;
    }
    .m {
      color: var(--text-muted);
      font: 11px var(--mono);
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .act {
      margin-left: auto;
      display: flex;
      gap: 10px;
      color: var(--text-muted);
    }
    .act button {
      border: 0;
      background: transparent;
      color: inherit;
      cursor: pointer;
      font: 12px var(--sans);
      padding: 0 2px;
    }
    .act button:hover {
      color: var(--text);
    }
    nsb-terminal {
      flex: 1;
    }
  `;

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

  private async copy(url: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(url);
      this.notice = "Copied to the clipboard.";
    } catch (err) {
      this.notice = `Could not copy: ${toApiError(err).message}`;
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
        { label: "Copy", run: () => void this.copy(url) }
      ]}
      @nsb-dismiss=${() => (this.authUrl = null)}
    ></nsb-toast>`;
  }

  render() {
    const dot = this.state === "live" ? "" : this.state === "failed" ? "e" : "i";
    return html`
      <div class="ph">
        <span class="dot ${dot}"></span>
        <span class="n">${this.sandbox}</span>
        <span class="m">${paneStatus(this.state, this.exit, this.error)}</span>
        <span class="act">
          <button aria-label="Close terminal" title="Close terminal" @click=${() => this.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }))}>✕</button>
        </span>
      </div>
      <nsb-terminal
        .sandbox=${this.sandbox}
        @nsb-auth-url=${(e: CustomEvent<string>) => this.onAuthUrl(e.detail)}
        @nsb-open-url=${(e: CustomEvent<string>) => void this.open(e.detail)}
        @nsb-pty-exit=${(e: CustomEvent<PtyExit>) => {
          this.exit = e.detail;
          this.state = "exited";
        }}
        @nsb-pty-error=${(e: CustomEvent<ApiError>) => {
          this.error = e.detail;
          this.state = "failed";
        }}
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
