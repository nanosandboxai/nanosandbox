import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { settingsSnapshot, toApiError } from "../ipc/client";
import type { Settings } from "../ipc/bindings/Settings";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import { SECTIONS, findSettings, isSection, visibleSections, type SettingsSection } from "../settings-search";
import { onSettings, settings, settingsReadOnly } from "../settings";
import { ICONS, strokeIconStyles } from "./icons";
import "./nsb-settings-defaults";
import "./nsb-settings-keys";
import "./nsb-settings-storage";
import "./nsb-settings-terminal";
import "./nsb-settings-about";

const SECTION_KEY = "nsb.settings.section";

/** The section the page opened on last (per viewer; Sandboxes when none). */
export function storedSection(): SettingsSection {
  try {
    const v = window.localStorage.getItem(SECTION_KEY);
    return v !== null && isSection(v) ? v : "defaults";
  } catch (err) {
    console.warn(`nanosb: could not read the last Settings section: ${String(err)}`);
    return "defaults";
  }
}

function rememberSection(section: SettingsSection): void {
  try {
    window.localStorage.setItem(SECTION_KEY, section);
  } catch (err) {
    console.warn(`nanosb: could not remember the Settings section: ${String(err)}`);
  }
}

/**
 * Settings page (gear), Variant A "Sidebar sections"
 * (desktop/design/sketches/settings-variants.html): a 220 px sub-navigation
 * with "Find a setting" (filters the list, jumps to the first matching
 * setting and highlights it) and one section at a time on the right. Every
 * choice is saved by the app to `$NANOSB_HOME/desktop/settings.json`.
 */
export class NsbSettings extends LitElement {
  static properties = {
    section: { state: true },
    query: { state: true },
    snap: { state: true },
    current: { state: true },
    error: { state: true }
  };

  section: SettingsSection = storedSection();
  query = "";
  snap: SettingsSnapshot | null = null;
  current: Settings = settings();
  error: string | null = null;

  private unsubscribe: (() => void) | null = null;

  static styles = css`
    ${boxSizing}
    ${strokeIconStyles}
    :host {
      display: grid;
      grid-template-columns: 220px 1fr;
      flex: 1;
      min-height: 0;
      min-width: 0;
      align-self: stretch;
      justify-self: stretch;
    }
    nav {
      border-right: 1px solid var(--border-subtle);
      padding: 14px 10px;
      display: flex;
      flex-direction: column;
      gap: 2px;
      background: var(--bg-surface);
      min-height: 0;
      overflow: auto;
    }
    .find {
      margin: 0 4px 10px;
      display: flex;
      align-items: center;
      gap: 6px;
      border: 1px solid var(--border);
      background: var(--bg-input);
      border-radius: 6px;
      padding: 5px 10px;
      color: var(--text-subtle);
      font-size: 12px;
    }
    .find:focus-within {
      border-color: var(--border-focus);
    }
    .find input {
      flex: 1;
      min-width: 0;
      border: 0;
      outline: 0;
      padding: 0;
      background: transparent;
      color: var(--text);
      font: inherit;
    }
    .find input::placeholder {
      color: var(--text-subtle);
      opacity: 1;
    }
    .grp {
      font-size: 10.5px;
      text-transform: uppercase;
      letter-spacing: 0.07em;
      color: var(--text-muted);
      padding: 12px 10px 4px;
    }
    /* Items look like the main rail's: a muted monochrome stroke icon, and
       when active the accent tint, the accent icon and the 2 px indicator. */
    nav button {
      position: relative;
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 7px 10px;
      border-radius: 7px;
      color: var(--text-subtle);
      font: 12.5px var(--sans);
      border: 0;
      background: transparent;
      text-align: left;
      cursor: pointer;
    }
    nav button svg.icon {
      color: var(--text-muted);
    }
    nav button:hover,
    nav button:hover svg.icon {
      color: var(--text);
    }
    nav button:focus-visible {
      outline: 1px solid var(--border-focus);
    }
    nav button.on {
      background: rgba(var(--accent-rgb), 0.12);
      color: var(--text);
    }
    nav button.on svg.icon {
      color: var(--accent);
    }
    nav button.on::before {
      content: "";
      position: absolute;
      left: -8px;
      top: 8px;
      bottom: 8px;
      width: 2px;
      border-radius: 2px;
      background: var(--accent);
    }
    .none {
      padding: 8px 10px;
      color: var(--text-muted);
      font-size: 12px;
    }
    .content {
      overflow: auto;
      min-height: 0;
      padding: 18px 24px;
    }
    .notice {
      padding: 6px 10px;
      margin-bottom: 12px;
      border-radius: 6px;
      font-size: 12px;
      background: rgba(241, 76, 76, 0.1);
      color: var(--err);
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.current = settings();
    this.unsubscribe = onSettings((s) => (this.current = s));
    void this.load();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.unsubscribe?.();
    this.unsubscribe = null;
  }

  async load(): Promise<void> {
    try {
      this.snap = await settingsSnapshot();
      this.error = null;
    } catch (err) {
      this.error = toApiError(err).message;
    }
  }

  /** Show `section` (and remember it). */
  select(section: SettingsSection): void {
    this.section = section;
    rememberSection(section);
  }

  /** Filter the list and jump to the first matching setting. */
  async find(query: string): Promise<void> {
    this.query = query;
    const first = findSettings(query)[0];
    if (!first) return;
    if (first.section !== this.section) this.select(first.section);
    await this.updateComplete;
    const page = this.shadowRoot?.querySelector(".content > :last-child");
    if (page instanceof LitElement) await page.updateComplete;
    const target = page?.shadowRoot?.querySelector(".hit, mark");
    target?.scrollIntoView({ block: "nearest" });
  }

  private renderNav() {
    const shown = visibleSections(this.query);
    let group = "";
    return html`<nav aria-label="Settings sections">
      <label class="find">⌕<input
          type="search"
          placeholder="Find a setting"
          aria-label="Find a setting"
          .value=${this.query}
          @input=${(e: Event) => void this.find((e.target as HTMLInputElement).value)}
          @keydown=${(e: KeyboardEvent) => {
            if (e.key === "Escape" && this.query !== "") {
              e.stopPropagation();
              void this.find("");
            }
          }}
      /></label>
      ${shown.length === 0 ? html`<div class="none" role="status">No setting matches “${this.query}”.</div>` : nothing}
      ${shown.map((s) => {
        const head = s.group !== group ? html`<div class="grp">${s.group}</div>` : nothing;
        group = s.group;
        return html`${head}<button class=${s.key === this.section ? "on" : ""} aria-current=${s.key === this.section ? "page" : "false"} @click=${() => this.select(s.key)}>
            <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">${ICONS[s.icon]}</svg>${s.title}
          </button>`;
      })}
    </nav>`;
  }

  private renderSection() {
    const q = this.query;
    switch (this.section) {
      case "defaults":
        return html`<nsb-settings-defaults .query=${q} .settings=${this.current}></nsb-settings-defaults>`;
      case "keys":
        return html`<nsb-settings-keys .query=${q} .settings=${this.current}></nsb-settings-keys>`;
      case "storage":
        return html`<nsb-settings-storage .query=${q} .snap=${this.snap}></nsb-settings-storage>`;
      case "terminal":
        return html`<nsb-settings-terminal .query=${q} .settings=${this.current}></nsb-settings-terminal>`;
      case "about":
        return html`<nsb-settings-about .query=${q} .snap=${this.snap}></nsb-settings-about>`;
    }
  }

  render() {
    const title = SECTIONS.find((s) => s.key === this.section)?.title ?? "";
    return html`${this.renderNav()}
      <div class="content" aria-label=${title}>
        ${settingsReadOnly() ? html`<div class="notice" role="alert">Settings were saved by a newer Nanosandbox — changes can't be saved here.</div>` : nothing}
        ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}${this.renderSection()}
      </div>`;
  }
}

customElements.define("nsb-settings", NsbSettings);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings": NsbSettings;
  }
}
