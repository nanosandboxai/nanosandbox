import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import { boxSizing } from "../styles/shared";
import { settingsSnapshot } from "../ipc/client";
import type { Settings } from "../ipc/bindings/Settings";
import type { RuntimeState } from "../ipc/bindings/RuntimeState";
import type { SettingsSnapshot } from "../ipc/bindings/SettingsSnapshot";
import { SECTIONS, findSettings, isSection, visibleSections, type SettingsSection } from "../settings-search";
import { onSettings, settings, settingsReadOnly } from "../settings";
import { ICONS, strokeIconStyles } from "./icons";
import "@nanosandbox/ui/nav-list";
import "@nanosandbox/ui/text-field";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import "./nsb-settings-defaults";
import "./nsb-settings-keys";
import "./nsb-settings-env";
import "./nsb-settings-storage";
import "./nsb-settings-terminal";
import "./nsb-settings-shortcuts";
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
 * (desktop/design/sketches/settings-variants.html): the kit's sidebar
 * `nsb-nav-list` with "Find a setting" (filters the list, jumps to the first
 * matching setting and highlights it) and one section at a time on the right. Every
 * choice is saved by the app to `$NANOSB_HOME/desktop/settings.json`.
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
    nsb-nav-list {
      border-right: 1px solid var(--border-subtle);
      min-height: 0;
      overflow: auto;
    }
    /* The sketch's group headings are regular weight (the kit's are 600). */
    [data-group] {
      font-weight: 400;
    }
    .find {
      display: block;
      width: auto;
      margin: 0 4px 10px;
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

  private renderNav() {
    const shown = visibleSections(this.query);
    let group = "";
    return html`<nsb-nav-list
      label="Settings sections"
      .value=${this.section}
      @change=${(e: CustomEvent<ValueDetail>) => {
        // The filter field's own change events bubble through the list too.
        if (e.target === e.currentTarget && isSection(e.detail.value)) this.select(e.detail.value);
      }}
    >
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
      ${shown.length === 0 ? html`<div class="none" role="status">No setting matches “${this.query}”.</div>` : nothing}
      ${shown.map((s) => {
        const head = s.group !== group ? html`<div data-group>${s.group}</div>` : nothing;
        group = s.group;
        return html`${head}<nsb-nav-item value=${s.key}><svg slot="icon" class="icon" viewBox="0 0 24 24" aria-hidden="true">${ICONS[s.icon]}</svg>${s.title}</nsb-nav-item>`;
      })}
    </nsb-nav-list>`;
  }

  private renderSection() {
    const q = this.query;
    switch (this.section) {
      case "defaults":
        return html`<nsb-settings-defaults .query=${q} .settings=${this.current}></nsb-settings-defaults>`;
      case "keys":
        return html`<nsb-settings-keys .query=${q} .settings=${this.current}></nsb-settings-keys>`;
      case "env":
        return html`<nsb-settings-env .query=${q} .settings=${this.current}></nsb-settings-env>`;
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
