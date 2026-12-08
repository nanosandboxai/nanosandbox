import { LitElement, css, html } from "lit";
import { boxSizing } from "../styles/shared";
import type { Settings } from "../ipc/bindings/Settings";
import { THEMES, storedTheme, themeSet, type Theme } from "../theme";
import { keymap } from "../keymap";
import { defaultSettings } from "../settings";
import { cardTitle, settingRow } from "./settings-row";
import { settingsStyles } from "./settings.styles";

const THEME_LABEL: Record<Theme, string> = { dark: "Dark", light: "Light", system: "System" };

/** Settings → Terminal & appearance: theme and the keyboard shortcuts. */
export class NsbSettingsTerminal extends LitElement {
  static properties = {
    query: {},
    settings: { attribute: false },
    theme: { state: true }
  };

  query = "";
  settings: Settings = defaultSettings();
  theme: Theme = storedTheme();

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      td.keys {
        font: 12px var(--mono);
        color: var(--text);
        width: 40%;
      }
    `
  ];

  private pickTheme(t: Theme): void {
    themeSet(t);
    this.theme = t;
  }

  render() {
    const q = this.query;
    return html`<div><h2 class="h2">Terminal &amp; appearance</h2><div class="sub">How the app and its terminals look. Changes apply right away.</div></div>
      <section class="card" aria-label="Appearance">
        ${cardTitle("terminal", "Appearance", q)}
        <p class="hint">Also <span class="mono">/theme dark|light|system</span> in the Workspace.</p>
        ${settingRow(
          "terminal",
          "Theme",
          q,
          html`<div class="seg" role="group" aria-label="Theme">
            ${THEMES.map(
              (t) => html`<button class=${t === this.theme ? "on" : ""} aria-pressed=${t === this.theme ? "true" : "false"} @click=${() => this.pickTheme(t)}>${THEME_LABEL[t]}</button>`
            )}
          </div>`
        )}
      </section>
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
