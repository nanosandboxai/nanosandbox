import { LitElement, css, html, nothing, type SVGTemplateResult } from "lit";
import { boxSizing } from "../styles/shared";
import { ICONS } from "./icons";

export type ViewKey = "workspace" | "sandboxes" | "images" | "volumes" | "secrets" | "environment" | "skills" | "mcp" | "settings";

interface RailItem {
  key: ViewKey;
  title: string;
  icon: SVGTemplateResult;
}

export const RAIL_ITEMS: readonly RailItem[] = [
  { key: "workspace", title: "Workspace", icon: ICONS.grid },
  { key: "sandboxes", title: "Sandboxes", icon: ICONS.box },
  { key: "images", title: "Images", icon: ICONS.layers },
  { key: "volumes", title: "Volumes", icon: ICONS.disk },
  { key: "secrets", title: "Secrets", icon: ICONS.key },
  { key: "environment", title: "Environment", icon: ICONS.braces },
  { key: "skills", title: "Skills", icon: ICONS.book },
  { key: "mcp", title: "MCP servers", icon: ICONS.plug }
];

export const SETTINGS_ITEM: RailItem = { key: "settings", title: "Settings", icon: ICONS.gear };

/**
 * 52 px icon rail: the views, a spacer and Settings (no logo: About shows it). Fires `nsb-navigate`
 * (detail: ViewKey) on click.
 */
export class NsbRail extends LitElement {
  static properties = {
    active: {},
    badge: { type: Number }
  };

  active: ViewKey = "workspace";
  /** Count on the Sandboxes item (running sandboxes); hidden when 0/unknown. */
  badge: number | null = null;

  static styles = css`
    ${boxSizing}
    :host {
      display: flex;
      flex-direction: column;
      align-items: center;
      gap: 4px;
      padding: 10px 0;
      border-right: 1px solid var(--border-subtle);
      background: var(--bg-header);
    }
    button {
      width: 36px;
      height: 36px;
      border-radius: 8px;
      display: grid;
      place-items: center;
      color: var(--text-muted);
      background: transparent;
      border: 0;
      padding: 0;
      position: relative;
      cursor: pointer;
    }
    button:hover {
      color: var(--text-subtle);
    }
    button:focus-visible {
      outline: 1px solid var(--border-focus);
    }
    button.on {
      color: var(--text);
      background: rgba(var(--accent-rgb), 0.12);
    }
    button.on::before {
      content: "";
      position: absolute;
      left: -8px;
      top: 9px;
      bottom: 9px;
      width: 2px;
      border-radius: 2px;
      background: var(--accent);
    }
    .badge {
      position: absolute;
      top: 3px;
      right: 3px;
      font: 600 9px var(--sans);
      background: var(--accent);
      color: #1a0a0c;
      border-radius: 6px;
      padding: 0 4px;
    }
    nav {
      display: flex;
      flex-direction: column;
      gap: 4px;
    }
    .sp {
      flex: 1;
    }
    svg {
      width: 18px;
      height: 18px;
      stroke: currentColor;
      fill: none;
      stroke-width: 1.6;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
  `;

  private select(key: ViewKey) {
    this.dispatchEvent(new CustomEvent<ViewKey>("nsb-navigate", { detail: key, bubbles: true, composed: true }));
  }

  private renderItem(item: RailItem) {
    return html`<button
      class=${item.key === this.active ? "on" : ""}
      title=${item.title}
      aria-label=${item.title}
      aria-current=${item.key === this.active ? "page" : "false"}
      @click=${() => this.select(item.key)}
    >
      <svg viewBox="0 0 24 24" aria-hidden="true">${item.icon}</svg>
      ${item.key === "sandboxes" && this.badge ? html`<span class="badge">${this.badge}</span>` : nothing}
    </button>`;
  }

  render() {
    return html`
      <nav>${RAIL_ITEMS.map((i) => this.renderItem(i))}</nav>
      <span class="sp"></span>
      ${this.renderItem(SETTINGS_ITEM)}
    `;
  }
}

customElements.define("nsb-rail", NsbRail);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-rail": NsbRail;
  }
}
