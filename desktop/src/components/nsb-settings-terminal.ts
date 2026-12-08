import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import { toApiError } from "../ipc/client";
import type { CursorStyle } from "../ipc/bindings/CursorStyle";
import type { Layout } from "../ipc/bindings/Layout";
import type { Settings } from "../ipc/bindings/Settings";
import type { SettingsPatch } from "../ipc/settings";
import { THEMES, themeSet, type Theme } from "../theme";
import { keymap } from "../keymap";
import { defaultSettings, patchSettings } from "../settings";
import { cardTitle, settingRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

const THEME_LABEL: Record<Theme, string> = { dark: "Dark", light: "Light", system: "System" };
const LAYOUT_LABEL: Record<Layout, string> = { tabs: "Tabs", grid: "Grid" };
const CURSOR_LABEL: Record<CursorStyle, string> = { block: "Block", bar: "Bar", underline: "Underline" };

/** Terminal font sizes and scrollback the app accepts (settings_store.rs). */
export const FONT_SIZE = { min: 10, max: 20 } as const;
export const SCROLLBACK = { min: 1000, max: 100000 } as const;

/**
 * Settings → Terminal & appearance: theme, the default Workspace layout,
 * terminal font size / scrollback / cursor (applied live to every terminal)
 * and the keyboard shortcuts. Saved in settings.json.
 */
export class NsbSettingsTerminal extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    error: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  error: string | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      td.keys {
        font: 12px var(--mono);
        color: var(--text);
        width: 40%;
      }
      input[type="range"] {
        width: 160px;
        accent-color: var(--accent);
      }
    `
  ];

  private async save(patch: SettingsPatch): Promise<void> {
    try {
      await patchSettings(patch);
      this.error = null;
    } catch (err) {
      this.error = toApiError(err).message;
    }
  }

  private seg<T extends string>(label: string, values: readonly T[], names: Record<T, string>, current: T, pick: (v: T) => void) {
    return html`<div class="seg" role="group" aria-label=${label}>
      ${values.map((v) => html`<button class=${v === current ? "on" : ""} aria-pressed=${v === current ? "true" : "false"} @click=${() => pick(v)}>${names[v]}</button>`)}
    </div>`;
  }

  private renderAppearance() {
    const q = this.query;
    const a = this.settings.appearance;
    return html`<section class="card" aria-label="Appearance">
      ${cardTitle("terminal", "Appearance", q)}
      <p class="hint">Also <span class="mono">/theme dark|light|system</span> in the Workspace.</p>
      ${settingRow("terminal", "Theme", q, this.seg("Theme", THEMES, THEME_LABEL, a.theme, (t) => themeSet(t)))}
      ${settingRow(
        "terminal",
        "Default workspace layout",
        q,
        this.seg("Default workspace layout", ["tabs", "grid"] as const, LAYOUT_LABEL, a.default_layout, (l) => void this.save({ appearance: { default_layout: l } })),
        { help: "For a new (empty) workspace at launch; the Workspace's own toggle still switches." }
      )}
    </section>`;
  }

  private renderTerminal() {
    const q = this.query;
    const t = this.settings.terminal;
    return html`<section class="card" aria-label="Terminal">
      ${cardTitle("terminal", "Terminal", q)}
      <p class="hint">Applies to every open terminal and to new ones.</p>
      ${settingRow(
        "terminal",
        "Font size",
        q,
        html`<input id="font-size" type="range" min=${FONT_SIZE.min} max=${FONT_SIZE.max} step="1" .value=${String(t.font_size)} @change=${(e: Event) => void this.save({ terminal: { font_size: Number((e.target as HTMLInputElement).value) } })} /><span class="mono">${t.font_size} px</span>`,
        { forId: "font-size" }
      )}
      ${settingRow(
        "terminal",
        "Scrollback",
        q,
        html`<input id="scrollback" class="field mono" type="number" min=${SCROLLBACK.min} max=${SCROLLBACK.max} step="1000" .value=${String(t.scrollback)} @change=${(e: Event) => {
            const v = Number((e.target as HTMLInputElement).value);
            if (!Number.isInteger(v) || v < SCROLLBACK.min || v > SCROLLBACK.max) {
              this.error = `Scrollback must be ${SCROLLBACK.min.toLocaleString("en-US")}–${SCROLLBACK.max.toLocaleString("en-US")} lines`;
              return;
            }
            void this.save({ terminal: { scrollback: v } });
          }} /><span class="muted">lines</span>`,
        { forId: "scrollback" }
      )}
      ${settingRow(
        "terminal",
        "Cursor",
        q,
        html`${this.seg("Cursor style", ["block", "bar", "underline"] as const, CURSOR_LABEL, t.cursor_style, (c) => void this.save({ terminal: { cursor_style: c } }))}
          <button class="tog ${t.cursor_blink ? "on" : ""}" role="switch" aria-checked=${t.cursor_blink ? "true" : "false"} aria-label="Cursor blink" @click=${() => void this.save({ terminal: { cursor_blink: !t.cursor_blink } })}></button><span class="muted">Blink</span>`
      )}
    </section>`;
  }

  render() {
    const q = this.query;
    return html`<div><h2 class="h2">Terminal &amp; appearance</h2><div class="sub">How the app and its terminals look. Changes apply right away.</div></div>
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.renderAppearance()} ${this.renderTerminal()}
      <section class="card" aria-label="Keyboard shortcuts">
        ${cardTitle("terminal", "Keyboard shortcuts", q)}
        <table>
          <tbody>
            ${keymap().map((k) => html`<tr><td class="keys">${k.keys}</td><td>${k.action}</td></tr>`)}
          </tbody>
        </table>
      </section>`;
  }
}

customElements.define("nsb-settings-terminal", NsbSettingsTerminal);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-terminal": NsbSettingsTerminal;
  }
}
