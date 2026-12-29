import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import { boxSizing, pageStyles } from "../styles/shared";
import { settingsSnapshot } from "../ipc/client";
import type { Settings } from "../ipc/bindings/Settings";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import { SECTIONS, findSettings, isSection, visibleSections, type SettingsSection } from "../settings-search";
import { onSettings, settings, settingsReadOnly } from "../settings";
import "@nanosandbox/ui/nav-list";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { ICONS, type IconName } from "./icons";
import "./nsb-settings-defaults";
import "./nsb-settings-keys";
import "./nsb-settings-storage";
import "./nsb-settings-terminal";
import "./nsb-settings-shortcuts";
import "./nsb-settings-about";

/** Each section's icon in the list. */
const SECTION_ICONS: Record<SettingsSection, IconName> = {
  defaults: "box",
  keys: "key",
  storage: "disk",
  terminal: "terminal",
  shortcuts: "keyboard",
  about: "info"
};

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
 * Settings page: the title line, and under it the sections' list on the left
 * with "Find a setting" above it (narrows the list, jumps to the first
 * matching setting and highlights it), and the chosen section beside it.
 * Every choice is saved by the app to `$NANOSB_HOME/desktop/settings.json`.
 */
export class NsbSettings extends LitElement {
  static properties = {
    section: { state: true },
    query: { state: true },
    snap: { state: true },
    current: { state: true },
    error: { state: true },
    runtimeState: { attribute: false }
  };

  section: SettingsSection = storedSection();
  /** The runtime's lifecycle (from the shell), for Runtime & storage. */
  runtimeState: RuntimeState | null = null;
  query = "";
  snap: SettingsSnapshot | null = null;
  current: Settings = settings();
  error: string | null = null;

  private unsubscribe: (() => void) | null = null;

  static styles = css`
    ${boxSizing}
    ${pageStyles}
    :host {
      display: flex;
      flex-direction: column;
      gap: 14px;
      flex: 1;
      min-height: 0;
      min-width: 0;
      align-self: stretch;
      justify-self: stretch;
    }
    .columns {
      flex: 1;
      display: grid;
      grid-template-columns: 216px minmax(0, 1fr);
      gap: 20px;
      min-height: 0;
    }
    .places {
      overflow: hidden auto;
      display: flex;
      flex-direction: column;
      gap: 10px;
      min-height: 0;
    }
    .find {
      flex: none;
      --nsb-control-width: 100%;
      width: 100%;
    }
    /* The kit list's own padding: outside, so that it starts where the field does. */
    nsb-nav-list {
      width: calc(100% + 20px);
      margin: -14px -10px;
      background: transparent;
    }
    nsb-nav-item svg {
      fill: none;
      stroke: currentColor;
      stroke-width: 1.7;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
    .none {
      padding: 0 11px;
      color: var(--text-muted);
      font-size: var(--fs-sm);
    }
    .content {
      flex: 1;
      overflow: auto;
      min-height: 0;
    }
    .notice {
      padding: 6px 10px;
      margin-bottom: 12px;
      border-radius: var(--radius-sm);
      font-size: var(--fs-sm);
      background: rgba(var(--err-rgb), 0.1);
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
      this.error = errorText(err);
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
    const target = page?.shadowRoot?.querySelector(".hit");
    target?.scrollIntoView({ block: "nearest" });
  }

  private renderPlaces() {
    const shown = visibleSections(this.query);
    return html`<div class="places">
      <!-- free text: "Find a setting" matches any typed text -->
      <nsb-text-field
        class="find"
        type="search"
        label="Find a setting"
        placeholder="Find a setting"
        .value=${this.query}
        @input=${(e: CustomEvent<ValueDetail>) => void this.find(e.detail.value)}
        @keydown=${(e: KeyboardEvent) => {
          if (e.key === "Escape" && this.query !== "") {
            e.stopPropagation();
            void this.find("");
          }
        }}
      ></nsb-text-field>
      ${shown.length === 0
        ? html`<div class="none" role="status">No setting matches “${this.query}”.</div>`
        : html`<nsb-nav-list
            label="Settings sections"
            .value=${this.section}
            @change=${(e: CustomEvent<ValueDetail>) => {
              if (isSection(e.detail.value)) this.select(e.detail.value);
            }}
            >${shown.map(
              (s) => html`<nsb-nav-item value=${s.key}><svg slot="icon" viewBox="0 0 24 24" aria-hidden="true">${ICONS[SECTION_ICONS[s.key]]}</svg>${s.title}</nsb-nav-item>`
            )}</nsb-nav-list
          >`}
    </div>`;
  }

  private renderSection() {
    const q = this.query;
    switch (this.section) {
      case "defaults":
        return html`<nsb-settings-defaults .query=${q} .settings=${this.current}></nsb-settings-defaults>`;
      case "keys":
        return html`<nsb-settings-keys .query=${q} .settings=${this.current}></nsb-settings-keys>`;
      case "storage":
        return html`<nsb-settings-storage .query=${q} .snap=${this.snap} .runtimeState=${this.runtimeState}></nsb-settings-storage>`;
      case "terminal":
        return html`<nsb-settings-terminal .query=${q} .settings=${this.current}></nsb-settings-terminal>`;
      case "shortcuts":
        return html`<nsb-settings-shortcuts .query=${q} .settings=${this.current}></nsb-settings-shortcuts>`;
      case "about":
        return html`<nsb-settings-about .query=${q} .snap=${this.snap}></nsb-settings-about>`;
    }
  }

  render() {
    const title = SECTIONS.find((s) => s.key === this.section)?.title ?? "";
    return html`<div class="pagehead"><h2>Settings</h2></div>
      <div class="columns">
      ${this.renderPlaces()}
      <div class="content" aria-label=${title}>
        ${settingsReadOnly() ? html`<div class="notice" role="alert">Settings were saved by a newer Nanosandbox — changes can't be saved here.</div>` : nothing}
        ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}${this.renderSection()}
      </div>
      </div>`;
  }
}

customElements.define("nsb-settings", NsbSettings);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings": NsbSettings;
  }
}
