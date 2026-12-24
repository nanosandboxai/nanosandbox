import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { shortcut } from "../keymap";
import { KeyHints, keyHint } from "../key-hints";
import logoUrl from "../assets/logo.svg";
import type { ViewKey } from "./nsb-rail";
import { barIcon, barIconStyles } from "./icons";

/** One entry of the empty Workspace's "Recent projects" list. */
export interface RecentProject {
  /** Host path of the project. */
  path: string;
  /** Extra detail after the parent directory (e.g. `2 branches`). */
  detail?: string;
  /** When it was last used, already formatted (e.g. `2h ago`). */
  when?: string;
}

/** `~/code/app` → [`app`, `~/code`]. */
function splitPath(path: string): [string, string] {
  const trimmed = path.replace(/\/+$/, "");
  const at = trimmed.lastIndexOf("/");
  return at < 0 ? [trimmed, ""] : [trimmed.slice(at + 1), trimmed.slice(0, at) || "/"];
}

/**
 * The empty Workspace (sketch screen 6 `#first`): the Nanosandbox logo, "No agents
 * running", New sandbox / Browse sandboxes, recent projects (hidden when
 * none). Runtime facts live in Settings → Runtime & storage. Fires `nsb-navigate` (detail:
 * ViewKey) from Browse sandboxes, and `nsb-new-agent` (detail: the sheet's
 * prefill, `{ project }` for a recent project) from New sandbox / a project.
 */
export class NsbFirstRun extends LitElement {
  /** Re-render when the shortcuts change (the hints are read at render time). */
  protected readonly hints = new KeyHints(this);

  static properties = {
    recent: { attribute: false }
  };

  recent: RecentProject[] = [];

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      flex: 1;
      display: grid;
      place-items: center;
      text-align: center;
      color: var(--text-muted);
      min-height: 0;
      overflow: auto;
    }
    .logo {
      display: block;
      width: 56px;
      height: 56px;
      margin: 0 auto;
    }
    h3 {
      color: var(--text);
      font-size: 15px;
      margin: 10px 0 4px;
    }
    .cta {
      display: flex;
      gap: 8px;
      justify-content: center;
      margin: 16px 0 22px;
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: var(--bg-elevated);
      color: var(--text);
      border-radius: 6px;
      padding: 5px 10px;
      font: 500 12px var(--sans);
      white-space: nowrap;
      cursor: pointer;
    }
    .btn.primary {
      background: var(--accent);
      border-color: var(--accent);
      color: #1a0a0c;
    }
    .btn:disabled {
      cursor: default;
    }
    .more {
      text-align: left;
      width: 420px;
      max-width: 100%;
      margin: 0 auto;
    }
    .label {
      font-size: 11px;
      text-transform: uppercase;
      letter-spacing: 0.06em;
      margin-bottom: 6px;
    }
    .list {
      border: 1px solid var(--border);
      border-radius: 8px;
      overflow: hidden;
    }
    .it {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 7px 14px;
      font-size: 13px;
    }
    button.it {
      width: 100%;
      border: 0;
      background: transparent;
      color: inherit;
      text-align: left;
      font-family: inherit;
      line-height: inherit;
      cursor: pointer;
    }
    button.it:hover {
      background: rgba(var(--accent-rgb), 0.06);
    }
    .it + .it {
      border-top: 1px solid var(--border-subtle);
    }
    .it code {
      font: 12px var(--mono);
      color: var(--text);
      min-width: 180px;
    }
    .it .d {
      color: var(--text-muted);
    }
    .it .k {
      margin-left: auto;
    }
  `;

  private browse(): void {
    this.dispatchEvent(new CustomEvent<ViewKey>("nsb-navigate", { detail: "sandboxes", bubbles: true, composed: true }));
  }

  private newAgent(project?: string): void {
    this.dispatchEvent(
      new CustomEvent<{ project?: string }>("nsb-new-agent", {
        detail: project === undefined ? {} : { project },
        bubbles: true,
        composed: true
      })
    );
  }

  private renderRecent() {
    if (this.recent.length === 0) return nothing;
    return html`<div class="label">Recent projects</div>
      <div class="list">
        ${this.recent.map((p) => {
          const [name, dir] = splitPath(p.path);
          const detail = [dir, p.detail].filter((v): v is string => !!v).join(" · ");
          return html`<button class="it" title=${`New sandbox in ${p.path}`} @click=${() => this.newAgent(p.path)}>
            <code>${name}</code><span class="d">${detail}</span>${p.when ? html`<span class="k d">${p.when}</span>` : nothing}
          </button>`;
        })}
      </div>`;
  }

  render() {
    return html`<div>
      <img class="logo" src=${logoUrl} alt="Nanosandbox" width="56" height="56" />
      <h3>No sandbox running</h3>
      <div>Start an agent in a microVM, or open an existing sandbox.</div>
      <div class="cta">
        <button class="btn primary" @click=${() => this.newAgent()}>${barIcon("plus")}New sandbox ${keyHint("new-sandbox", shortcut("N"))}</button>
        <button class="btn" @click=${() => this.browse()}>Browse sandboxes ${keyHint("focus-2", shortcut("2"))}</button>
      </div>
      <div class="more">
        ${this.renderRecent()}
      </div>
    </div>`;
  }
}

customElements.define("nsb-first-run", NsbFirstRun);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-first-run": NsbFirstRun;
  }
}
