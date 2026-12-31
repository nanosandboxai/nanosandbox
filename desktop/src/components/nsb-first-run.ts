import { LitElement, css, html, nothing } from "lit";
import { ProjectNames, projectAt, projectName } from "../projects";
import { boxSizing, buttonStyles } from "../styles/shared";
import { KeyHints } from "../key-hints";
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
 * The empty Workspace : the Nanosandbox logo, "No agents
 * running", New sandbox / Browse sandboxes, recent projects (hidden when
 * none). Runtime facts live in Settings → Runtime & storage. Fires `nsb-navigate` (detail:
 * ViewKey) from Browse sandboxes, and `nsb-new-agent` (detail: the sheet's
 * prefill, `{ project }` for a recent project) from New sandbox / a project.
 */
export class NsbFirstRun extends LitElement {
  /** Draws again when a project is renamed. */
  protected readonly names = new ProjectNames(this);

  /** Re-render when the shortcuts change (the hints are read at render time). */
  protected readonly hints = new KeyHints(this);

  static properties = {
    recent: { attribute: false }
  };

  recent: RecentProject[] = [];

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    ${buttonStyles}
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
      width: 96px;
      height: 96px;
      margin: 0 auto;
    }
    h3 {
      color: var(--text);
      font-size: var(--fs-title);
      font-weight: 600;
      letter-spacing: -0.03em;
      margin: 14px 0 6px;
    }
    .cta {
      display: flex;
      gap: 8px;
      justify-content: center;
      margin: 16px 0 22px;
    }
    .more {
      text-align: left;
      width: 480px;
      max-width: 100%;
      margin: 0 auto;
    }
    .label {
      font-size: var(--fs-sm);
      margin: 0 4px 8px;
    }
    .list {
      border: 1px solid var(--border);
      border-radius: var(--radius-lg);
      background: var(--bg-surface);
      overflow: hidden;
    }
    .it {
      display: flex;
      align-items: center;
      gap: 12px;
      min-height: 46px;
      padding: 7px 18px;
      font-size: var(--fs-md);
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
      background: rgba(var(--text-rgb), 0.04);
    }
    .it + .it {
      border-top: 1px solid var(--border-subtle);
    }
    .it code {
      font: var(--fs-sm) var(--mono);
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
          const away = projectAt(p.path)?.away?.name;
          const dir = away ?? splitPath(p.path)[1];
          const detail = [dir, p.detail].filter((v): v is string => !!v).join(" · ");
          return html`<button class="it" title=${`New sandbox in ${away ? projectName(p.path) : p.path}`} @click=${() => this.newAgent(p.path)}>
            <code>${projectName(p.path)}</code><span class="d">${detail}</span>${p.when ? html`<span class="k d">${p.when}</span>` : nothing}
          </button>`;
        })}
      </div>`;
  }

  render() {
    return html`<div>
      <img class="logo" src=${logoUrl} alt="Nanosandbox" width="96" height="96" />
      <h3>No sandbox running</h3>
      <div>Start an agent in a microVM, or open an existing sandbox.</div>
      <div class="cta">
        <button class="btn primary" @click=${() => this.newAgent()}>${barIcon("plus")}New sandbox</button>
        <button class="btn" @click=${() => this.browse()}>Browse sandboxes</button>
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
