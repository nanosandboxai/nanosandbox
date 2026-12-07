import { LitElement, css, html, nothing } from "lit";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { appBootstrap, onRuntime, toApiError } from "../ipc/client";
import type { ApiError } from "../ipc/bindings/ApiError";
import type { AppBootstrap } from "../ipc/bindings/AppBootstrap";
import type { RuntimeUpdate } from "../ipc/bindings/RuntimeUpdate";
import { majorMinor } from "../format";
import { RAIL_ITEMS, SETTINGS_ITEM, type ViewKey } from "./nsb-rail";
import "./nsb-rail";
import "./nsb-statusbar";

/** Banner text for a helper outside protocol 1.x (version unknown → omitted). */
export function incompatibleMessage(runtimeVersion: string | null): string {
  const which = runtimeVersion ? `Runtime ${majorMinor(runtimeVersion)}` : "The running runtime";
  return `${which} is incompatible with this app (needs protocol 1.x). Update Nanosandbox.`;
}

/** App window: 38 px title bar, 52 px rail, main view, 24 px status bar. */
export class NsbShell extends LitElement {
  static properties = {
    bootstrap: { attribute: false },
    error: { attribute: false },
    view: {}
  };

  bootstrap: AppBootstrap | null = null;
  error: ApiError | null = null;
  view: ViewKey = "workspace";

  private unlisten: UnlistenFn | null = null;

  static styles = css`
    :host {
      display: grid;
      grid-template-rows: 38px auto 1fr 24px;
      height: 100vh;
      background: var(--bg-app);
      color: var(--text);
    }
    .titlebar {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 0 12px;
      border-bottom: 1px solid var(--border-subtle);
      background: var(--bg-header);
      user-select: none;
    }
    .brand {
      font-weight: 600;
      color: var(--text-subtle);
      font-size: 12px;
    }
    .search {
      margin: 0 auto;
      width: min(380px, 50%);
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 4px 10px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--bg-input);
      color: var(--text-muted);
      font-size: 12px;
    }
    .kbd {
      margin-left: auto;
      font: 11px var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: 4px;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--accent);
      background: var(--accent);
      color: #1a0a0c;
      border-radius: 6px;
      padding: 5px 10px;
      font: 500 12px var(--sans);
      white-space: nowrap;
    }
    .btn:disabled {
      opacity: 0.5;
    }
    .btn.ghost {
      background: transparent;
      border-color: var(--border);
      color: var(--text);
      cursor: pointer;
    }
    .banner {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 8px 14px;
      font-size: 12.5px;
      border-bottom: 1px solid var(--border-subtle);
    }
    .banner.warn {
      background: rgba(252, 211, 77, 0.1);
      color: var(--warn);
    }
    .banner.err {
      background: rgba(241, 76, 76, 0.1);
      color: var(--err);
    }
    .banner .btn {
      margin-left: auto;
    }
    .body {
      display: grid;
      grid-template-columns: 52px 1fr;
      min-height: 0;
    }
    main {
      min-width: 0;
      min-height: 0;
      display: grid;
      place-items: center;
      color: var(--text-muted);
    }
    main h2 {
      margin: 0 0 6px;
      font-size: 15px;
      font-weight: 600;
      color: var(--text-subtle);
      text-align: center;
    }
    main p {
      margin: 0;
      font-size: 12.5px;
      text-align: center;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.subscribe();
    void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unlisten?.();
    this.unlisten = null;
  }

  private async subscribe(): Promise<void> {
    const unlisten = await onRuntime((u) => this.applyRuntimeUpdate(u));
    if (this.isConnected) this.unlisten = unlisten;
    else unlisten();
  }

  /** Fetch the bootstrap (ensures the runtime helper). */
  async load(): Promise<void> {
    try {
      this.bootstrap = await appBootstrap();
      this.error = null;
    } catch (err) {
      this.error = toApiError(err);
    }
  }

  applyRuntimeUpdate(update: RuntimeUpdate): void {
    if (update.error) {
      this.error = update.error;
      return;
    }
    if (update.status && this.bootstrap) {
      this.bootstrap = { ...this.bootstrap, runtime: update.status };
      this.error = null;
    } else if (update.status) {
      void this.load();
    }
  }

  private renderBanner() {
    if (this.error?.code === "RuntimeIncompatible") {
      return html`<div class="banner warn" role="alert">${incompatibleMessage(null)}</div>`;
    }
    if (this.error) {
      return html`<div class="banner err" role="alert">
        <span>Runtime unavailable: ${this.error.message}</span>
        <button class="btn ghost" @click=${() => void this.load()}>Retry</button>
      </div>`;
    }
    const rt = this.bootstrap?.runtime;
    if (rt && !rt.compatible) {
      return html`<div class="banner warn" role="alert">${incompatibleMessage(rt.runtime_version)}</div>`;
    }
    return nothing;
  }

  private renderView() {
    const item = [...RAIL_ITEMS, SETTINGS_ITEM].find((i) => i.key === this.view);
    const title = item ? item.title : "";
    const hint = this.view === "workspace" ? "No agents yet. Agent terminals appear here." : "Nothing to show yet.";
    return html`<div><h2>${title}</h2><p>${hint}</p></div>`;
  }

  render() {
    return html`
      <header class="titlebar" data-tauri-drag-region>
        <span class="brand">Nanosandbox</span>
        <div class="search" aria-disabled="true">⌕ Search sandboxes, run /commands… <span class="kbd">⌘K</span></div>
        <button class="btn" disabled>＋ New agent</button>
      </header>
      ${this.renderBanner()}
      <div class="body">
        <nsb-rail .active=${this.view} @nsb-navigate=${(e: CustomEvent<ViewKey>) => (this.view = e.detail)}></nsb-rail>
        <main>${this.renderView()}</main>
      </div>
      <nsb-statusbar .bootstrap=${this.bootstrap} .error=${this.error}></nsb-statusbar>
    `;
  }
}

customElements.define("nsb-shell", NsbShell);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-shell": NsbShell;
  }
}
