import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ProjectPill } from "../ipc/bindings/ProjectPill";
import type { RecentProject } from "../ipc/bindings/RecentProject";
import { paletteShortcut, shortcut } from "../keymap";
import { DRAG_REGION, onDragRegion, windowAction } from "../window";
import "./nsb-window-controls";

/** Last path segment of a project path (`~/code/app` → `app`). */
export function projectName(path: string): string {
  return path.replace(/\/+$/, "").split("/").pop() || path;
}

/** The switcher pill's text: `◇ app · main ▾`, `◇ All projects ▾`. */
export function pillText(pill: ProjectPill | null): string {
  if (!pill) return "◇ All projects ▾";
  return `◇ ${pill.name}${pill.branch ? ` · ${pill.branch}` : ""} ▾`;
}

/** The dropdown's projects: the selected one first if `recent.json` lacks it, then recent. */
export function switcherProjects(pill: ProjectPill | null, recent: readonly RecentProject[]): string[] {
  const paths = recent.map((r) => r.path);
  return pill && !paths.includes(pill.path) ? [pill.path, ...paths] : paths;
}

/**
 * The 38 px title bar (sketch `tpl-title`): traffic-light room, the project
 * switcher (a dropdown of All projects, recent projects and Open folder…),
 * the centred ⌕ search box and ＋ New sandbox. Fires `nsb-select-project`
 * (detail: path or null for all), `nsb-open-folder`, `nsb-open-palette` and
 * `nsb-new-agent`.
 */
export class NsbTitlebar extends LitElement {
  static properties = {
    pill: { attribute: false },
    recent: { attribute: false },
    open: { state: true }
  };

  /** The selected project, or null for all projects. */
  pill: ProjectPill | null = null;
  /** `recent.json`, most recent first. */
  recent: RecentProject[] = [];
  /** The switcher's dropdown is open. */
  open = false;

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 0 12px;
      border-bottom: 1px solid var(--border-subtle);
      background: var(--bg-header);
      user-select: none;
      -webkit-user-select: none;
      min-width: 0;
      position: relative;
      z-index: 40;
    }
    .sep {
      width: 1px;
      height: 20px;
      flex: none;
      background: var(--border);
    }
    .proj {
      display: flex;
      align-items: center;
      gap: 6px;
      padding: 3px 10px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: transparent;
      color: var(--text-subtle);
      font: 12px/1.45 var(--sans);
      white-space: nowrap;
      cursor: pointer;
      max-width: 260px;
      overflow: hidden;
    }
    .proj b {
      color: var(--text);
      font-weight: 500;
    }
    /* The sketch's search box sits where its flex layout puts it: centred
       between the traffic lights + "◇ nanosandbox · main ▾" switcher
       (50 + 12 + 164.66 px) and New sandbox. Reserving that width keeps the box
       there whatever the project's name. */
    .left {
      display: flex;
      align-items: center;
      gap: 12px;
      flex: none;
      min-width: 226.66px;
      position: relative;
    }
    .right {
      display: flex;
      flex: none;
    }
    .search {
      margin-left: auto;
      margin-right: auto;
      width: 380px;
      max-width: 100%;
      min-width: 0;
      display: flex;
      cursor: pointer;
      text-align: left;
      font-family: var(--sans);
      align-items: center;
      gap: 8px;
      padding: 4px 10px;
      border: 1px solid var(--border);
      border-radius: 6px;
      background: var(--bg-input);
      color: var(--text-muted);
      font-size: 12px;
      white-space: nowrap;
      overflow: hidden;
    }
    .kbd {
      margin-left: auto;
      font: 11px var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: 4px;
      color: var(--text-muted);
    }
    .btn {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: var(--accent);
      border-color: var(--accent);
      color: #1a0a0c;
      border-radius: 6px;
      padding: 5px 10px;
      font: 500 12px var(--sans);
      white-space: nowrap;
      cursor: pointer;
    }
    .backdrop {
      position: fixed;
      inset: 0;
      z-index: 1;
    }
    .menu {
      position: absolute;
      top: 30px;
      left: 62px;
      z-index: 2;
      width: 300px;
      padding: 4px;
      background: var(--bg-surface);
      border: 1px solid var(--border);
      border-radius: 8px;
      box-shadow: 0 16px 40px rgba(0, 0, 0, 0.5);
    }
    .menu button {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      width: 100%;
      border: 0;
      border-radius: 6px;
      background: transparent;
      color: var(--text);
      padding: 6px 8px;
      font: 12.5px var(--sans);
      text-align: left;
      cursor: pointer;
    }
    .menu button:hover,
    .menu button:focus-visible {
      background: var(--bg-elevated);
      outline: 0;
    }
    .menu button.on {
      color: var(--accent);
    }
    .menu small {
      color: var(--text-muted);
      font: 11px var(--mono);
      max-width: 100%;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .menu hr {
      border: 0;
      border-top: 1px solid var(--border-subtle);
      margin: 4px 0;
    }
  `;

  constructor() {
    super();
    // A double-click on empty bar space toggles maximise (macOS convention).
    // Ours handles it on every platform, so Tauri's drag-region script (on
    // `document`) must not toggle it a second time.
    const onDouble = (e: MouseEvent) => {
      if (e.button !== 0 || e.detail !== 2 || !onDragRegion(e)) return;
      e.stopPropagation();
      if (e.type === "mousedown") {
        e.preventDefault();
        void windowAction("zoom");
      }
    };
    this.addEventListener("mousedown", onDouble);
    this.addEventListener("mouseup", onDouble);
  }

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute(DRAG_REGION, "");
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  private choose(path: string | null): void {
    this.open = false;
    this.fire("nsb-select-project", path);
  }

  private renderMenu() {
    if (!this.open) return nothing;
    const current = this.pill?.path ?? null;
    return html`<div class="backdrop" @click=${() => (this.open = false)}></div>
      <div class="menu" role="menu" aria-label="Projects" @keydown=${(e: KeyboardEvent) => e.key === "Escape" && (this.open = false)}>
        <button role="menuitem" class=${current === null ? "on" : ""} @click=${() => this.choose(null)}>All projects</button>
        <hr />
        ${switcherProjects(this.pill, this.recent).map(
          (p) => html`<button role="menuitem" class=${p === current ? "on" : ""} title=${p} @click=${() => this.choose(p)}>
            ${projectName(p)}<small>${p}</small>
          </button>`
        )}
        ${this.recent.length > 0 || this.pill ? html`<hr />` : nothing}
        <button
          role="menuitem"
          @click=${() => {
            this.open = false;
            this.fire("nsb-open-folder", null);
          }}
        >
          Open folder…
        </button>
      </div>`;
  }

  render() {
    const pill = this.pill;
    return html`
      <div class="left" data-tauri-drag-region>
        <nsb-window-controls></nsb-window-controls>
        <span class="sep" data-tauri-drag-region></span>
        <button
          class="proj"
          aria-haspopup="menu"
          aria-expanded=${this.open ? "true" : "false"}
          title=${pill ? pill.path : "Show the panes of every project"}
          @click=${() => (this.open = !this.open)}
        >
          ◇ <b>${pill ? pill.name : "All projects"}</b>${pill?.branch ? ` · ${pill.branch}` : ""} ▾
        </button>
        ${this.renderMenu()}
      </div>
      <button class="search" title="Command palette (${paletteShortcut()})" @click=${() => this.fire("nsb-open-palette", "")}>
        ⌕ Search sandboxes, run /commands… <span class="kbd">${paletteShortcut()}</span>
      </button>
      <div class="right" data-tauri-drag-region>
        <button class="btn primary" title="New sandbox (${shortcut("N")})" @click=${() => this.fire("nsb-new-agent", {})}>＋ New sandbox</button>
      </div>
    `;
  }
}

customElements.define("nsb-titlebar", NsbTitlebar);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-titlebar": NsbTitlebar;
  }
}
