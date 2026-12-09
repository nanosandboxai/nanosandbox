import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { shortcut } from "../keymap";
import { KeyHints, keyHint } from "../key-hints";
import type { RuntimeSource } from "../ipc/bindings/RuntimeSource";
import type { RuntimeStatus } from "../ipc/bindings/RuntimeStatus";
import { majorMinor } from "../format";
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

/** Capabilities the desktop has views for; a missing one gets a hollow-ring line. */
export const DESKTOP_CAPABILITIES: readonly string[] = ["logs", "metrics", "fs", "volumes", "secrets", "snapshots", "images"];

const SOURCE: Record<RuntimeSource, string> = {
  Running: "running",
  SpawnedBundled: "bundled",
  SpawnedInstalled: "installed"
};

export interface CheckLine {
  ok: boolean;
  text: string;
}

/** The runtime/capability check lines under the empty Workspace (sketch screen 6). */
export function runtimeChecks(rt: RuntimeStatus | null): CheckLine[] {
  if (!rt) return [{ ok: false, text: "nanosb-runtime — not connected" }];
  const socket = rt.helper_socket.split("/").pop() ?? rt.helper_socket;
  const lines: CheckLine[] = [
    { ok: true, text: `nanosb-runtime ${rt.runtime_version} (${SOURCE[rt.source]}) · ${socket}` },
    {
      ok: rt.compatible,
      text: `protocol ${majorMinor(rt.protocol_version)} · ${rt.compatible ? rt.capabilities.join(" ") : "incompatible with this app"}`
    }
  ];
  for (const cap of DESKTOP_CAPABILITIES) {
    if (!rt.capabilities.includes(cap)) lines.push({ ok: false, text: `${cap} — not advertised by this runtime` });
  }
  return lines;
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
 * none), and the runtime/capability check. Fires `nsb-navigate` (detail:
 * ViewKey) from Browse sandboxes, and `nsb-new-agent` (detail: the sheet's
 * prefill, `{ project }` for a recent project) from New sandbox / a project.
 */
export class NsbFirstRun extends LitElement {
  /** Re-render when the shortcuts change (the hints are read at render time). */
  protected readonly hints = new KeyHints(this);

  static properties = {
    runtime: { attribute: false },
    recent: { attribute: false }
  };

  runtime: RuntimeStatus | null = null;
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
    .checks {
      margin-top: 16px;
      font: 11.5px/1.8 var(--mono);
    }
    .checks div {
      display: flex;
      align-items: center;
      gap: 6px;
    }
    .checks .ok {
      display: inline-flex;
      color: var(--ok);
    }
    .checks .no {
      display: inline-flex;
      color: var(--warn);
    }
    .hint {
      margin-top: 14px;
      font-size: 12px;
    }
    .hint .kbd {
      font: 11px var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: 4px;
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
      <h3>No agents running</h3>
      <div>Start an agent in a microVM, or open an existing sandbox.</div>
      <div class="cta">
        <button class="btn primary" @click=${() => this.newAgent()}>${barIcon("plus")}New sandbox ${keyHint("new-sandbox", shortcut("N"))}</button>
        <button class="btn" @click=${() => this.browse()}>Browse sandboxes ${keyHint("focus-2", shortcut("2"))}</button>
      </div>
      <div class="more">
        ${this.renderRecent()}
        <div class="checks">
          ${runtimeChecks(this.runtime).map(
            (l) => html`<div><span class=${l.ok ? "ok" : "no"}>${barIcon(l.ok ? "check" : "ring")}</span>${l.text}</div>`
          )}
        </div>
        <div class="hint">Press <span class="kbd">/</span> for the command palette — every TUI /command.</div>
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
