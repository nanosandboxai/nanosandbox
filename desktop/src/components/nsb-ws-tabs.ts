import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { boxSizing } from "../styles/shared";
import { shortcut } from "../keymap";
import { KeyHints, keyHint, withHint } from "../key-hints";
import type { Pane } from "../ipc/bindings/Pane";
import { asksHome, isAttaching, shortId, statusDot } from "../panes";
import { duplicateNames, tabName } from "../workspace";
import { placeState, type PlaceRow } from "../places";
import { barIcon, barIconStyles } from "./icons";

/** What a tab asks the workspace to do: show its pane, or hide it (its x, same as ⌘W); `place` and `leave` for a sandbox of an add-on's place. */
export type TabAction = { kind: "select"; id: number } | { kind: "hide"; id: number } | { kind: "place" | "leave"; key: string };

/** One tab: a visible pane and its index among all panes (`/kill <n>`, the TUI's `[n]`). */
export interface TabItem {
  pane: Pane;
  index: number;
  /** Its sandbox is paused (the core's state). */
  paused?: boolean;
}

/**
 * The Workspace tab strip (the TUI's `render_agent_tabs`): one tab per visible pane (status dot, name, mono short id), the
 * active one washed in the accent. When
 * two tabs share a name every tab shows its pane index. Hide (x) on hover hides the
 * pane. Overflow scrolls horizontally (fading at the edges); tabs never
 * wrap. Fires `nsb-tab` (detail: TabAction).
 */
export class NsbWsTabs extends LitElement {
  /** Re-render when the shortcuts change (the hints are read at render time). */
  protected readonly hints = new KeyHints(this);

  static properties = {
    tabs: { attribute: false },
    active: { attribute: false },
    places: { attribute: false },
    activePlace: { attribute: false }
  };

  tabs: TabItem[] = [];
  active: number | null = null;
  /** The open sandboxes of the add-on's places, after this computer's. */
  places: PlaceRow[] = [];
  activePlace: string | null = null;

  private observer: ResizeObserver | null = null;

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      display: block;
      position: relative;
      flex: none;
      height: 48px;
      /* The shown pane's actions sit at this line's end (nsb-pane, tabbed). */
      padding: 0 8px;
      container-type: inline-size;
      background: var(--bg-surface);
      border-bottom: 1px solid var(--border);
      border-radius: var(--radius-lg) var(--radius-lg) 0 0;
      font-size: var(--fs-md);
    }
    .strip {
      /* The pane's views (as words when there is room, nsb-pane) and actions. */
      margin-right: 246px;
      display: flex;
      align-items: center;
      gap: 2px;
      height: 100%;
      overflow-x: auto;
      overflow-y: hidden;
      scrollbar-width: none;
    }
    @container (min-width: 860px) {
      .strip {
        margin-right: 400px;
      }
      /* (A place's pane has one view more.) */
      .strip.away {
        margin-right: 440px;
      }
    }
    .strip::-webkit-scrollbar {
      display: none;
    }
    :host([data-fade~="l"]) .strip {
      mask-image: linear-gradient(to right, transparent, #000 24px);
    }
    :host([data-fade~="r"]) .strip {
      mask-image: linear-gradient(to left, transparent, #000 24px);
    }
    :host([data-fade~="l"][data-fade~="r"]) .strip {
      mask-image: linear-gradient(to right, transparent, #000 24px, #000 calc(100% - 24px), transparent);
    }
    .tab {
      position: relative;
      flex: none;
      display: flex;
      align-items: center;
      gap: 8px;
      height: 34px;
      padding: 0 13px;
      border: 0;
      border-radius: var(--radius-sm);
      background: transparent;
      color: var(--text-muted);
      font: inherit;
      white-space: nowrap;
      cursor: pointer;
    }
    .tab:hover {
      color: var(--text);
    }
    .tab[aria-selected="true"] {
      color: var(--text);
      background: var(--wash);
    }
    .tab:focus-visible {
      outline: 2px solid var(--focus-ring);
      outline-offset: -2px;
    }
    .dot {
      width: 8px;
      height: 8px;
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
      font-weight: 500;
    }
    .m,
    .ix {
      color: var(--text-muted);
      font: var(--fs-xs) var(--mono);
    }
    /* Over the tab's end, shown on hover, so tabs are as wide as the sketch's. */
    .x {
      position: absolute;
      top: 0;
      right: 0;
      bottom: 0;
      width: 28px;
      display: grid;
      place-items: center;
      border: 0;
      border-radius: inherit;
      padding: 0;
      background: var(--bg-surface);
      color: var(--text-muted);
      font: var(--fs-xs) var(--sans);
      cursor: pointer;
      visibility: hidden;
    }
    /* The wash over the card, opaque, so that the id does not show through. */
    .tab[aria-selected="true"] .x {
      background: linear-gradient(var(--wash), var(--wash)), var(--bg-surface);
    }
    .tab:hover .x,
    .tab:focus-within .x {
      visibility: visible;
    }
    .x:hover {
      color: var(--text);
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    if (typeof ResizeObserver !== "undefined") {
      this.observer = new ResizeObserver(() => this.measure());
      this.observer.observe(this);
    }
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.observer?.disconnect();
    this.observer = null;
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if (["active", "tabs", "places", "activePlace"].some((p) => changed.has(p))) {
      const on = this.renderRoot.querySelector<HTMLElement>('.tab[aria-selected="true"]');
      if (on && typeof on.scrollIntoView === "function") on.scrollIntoView({ block: "nearest", inline: "nearest" });
      this.measure();
    }
  }

  /** Fade the edges that have more tabs beyond them. */
  private measure(): void {
    const strip = this.renderRoot.querySelector<HTMLElement>(".strip");
    if (!strip) return;
    const fade = [strip.scrollLeft > 0 ? "l" : "", strip.scrollLeft + strip.clientWidth < strip.scrollWidth - 1 ? "r" : ""];
    const value = fade.filter(Boolean).join(" ");
    if (value) this.dataset.fade = value;
    else delete this.dataset.fade;
  }

  private emit(detail: TabAction): void {
    this.dispatchEvent(new CustomEvent<TabAction>("nsb-tab", { detail, bubbles: true, composed: true }));
  }

  private renderPlace(row: PlaceRow) {
    const { key, box, place } = row;
    const on = key === this.activePlace;
    const { text, dot } = placeState(row);
    return html`<div
      class="tab"
      role="tab"
      tabindex=${on ? 0 : -1}
      aria-selected=${on}
      data-key=${key}
      title=${`${box.name} in ${place.name} · ${text}`}
      @click=${() => this.emit({ kind: "place", key })}
      @keydown=${(e: KeyboardEvent) => (e.key === "Enter" || e.key === " ") && this.emit({ kind: "place", key })}
    >
      <span class="dot ${dot}"></span><span class="n">${box.name}</span><span class="m">${place.name}</span>
      <button
        class="x"
        aria-label="Close ${box.name}"
        title=${withHint("Close (the sandbox goes on)", keyHint("hide", shortcut("W")))}
        @click=${(e: Event) => {
          e.stopPropagation();
          this.emit({ kind: "leave", key });
        }}
      >
        ${barIcon("x")}
      </button>
    </div>`;
  }

  render() {
    const withIndex = duplicateNames(this.tabs.map((t) => t.pane));
    return html`<div class="strip ${this.activePlace ? "away" : ""}" role="tablist" aria-label="Panes" @scroll=${() => this.measure()}>
      ${repeat(
        this.tabs,
        (t) => t.pane.id,
        ({ pane, index, paused }) => {
          const on = pane.id === this.active;
          const dot = paused || asksHome(pane) ? "w" : pane.mode === "Headless" && isAttaching(pane.status) ? "" : statusDot(pane.status);
          return html`<div
            class="tab"
            role="tab"
            tabindex=${on ? 0 : -1}
            aria-selected=${on}
            data-id=${pane.id}
            title=${paused ? `${pane.sandbox} · paused` : pane.sandbox}
            @click=${() => this.emit({ kind: "select", id: pane.id })}
            @keydown=${(e: KeyboardEvent) => (e.key === "Enter" || e.key === " ") && this.emit({ kind: "select", id: pane.id })}
          >
            <span class="dot ${dot}"></span><span class="n">${tabName(pane)}</span><span class="m">${shortId(pane)}</span>
            ${withIndex ? html`<span class="ix">[${index}]</span>` : nothing}
            <button
              class="x"
              aria-label="Hide ${tabName(pane)}"
              title=${withHint("Hide", keyHint("hide", shortcut("W")))}
              @click=${(e: Event) => {
                e.stopPropagation();
                this.emit({ kind: "hide", id: pane.id });
              }}
            >
              ${barIcon("x")}
            </button>
          </div>`;
        }
      )}
      ${repeat(this.places, (row) => row.key, (row) => this.renderPlace(row))}
    </div>`;
  }
}

customElements.define("nsb-ws-tabs", NsbWsTabs);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ws-tabs": NsbWsTabs;
  }
}
