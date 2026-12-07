import { LitElement, css, html, nothing, svg, type SVGTemplateResult } from "lit";
import { boxSizing } from "../styles/shared";

export type ViewKey = "workspace" | "sandboxes" | "images" | "volumes" | "secrets" | "settings";

interface RailItem {
  key: ViewKey;
  title: string;
  icon: SVGTemplateResult;
}

// Icons: the sketch's <symbol> defs (desktop/design/sketches/index.html).
const ICONS = {
  grid: svg`<rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/>`,
  box: svg`<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="M3 8l9 5 9-5M12 13v8"/>`,
  layers: svg`<path d="m12 3 9 5-9 5-9-5z"/><path d="m3 13 9 5 9-5"/>`,
  key: svg`<circle cx="8" cy="15" r="4"/><path d="m11 12 9-9M17 6l3 3"/>`,
  disk: svg`<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>`,
  gear: svg`<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/>`
};

export const RAIL_ITEMS: readonly RailItem[] = [
  { key: "workspace", title: "Workspace", icon: ICONS.grid },
  { key: "sandboxes", title: "Sandboxes", icon: ICONS.box },
  { key: "images", title: "Images", icon: ICONS.layers },
  { key: "volumes", title: "Volumes", icon: ICONS.disk },
  { key: "secrets", title: "Secrets", icon: ICONS.key }
];

export const SETTINGS_ITEM: RailItem = { key: "settings", title: "Settings", icon: ICONS.gear };

/** 52 px icon rail. Fires `nsb-navigate` (detail: ViewKey) on click. */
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
