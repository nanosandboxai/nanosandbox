import { LitElement, html, nothing } from "lit";
import { notifyError } from "../errors";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import type { CursorStyle } from "../ipc/bindings/CursorStyle";
import type { Layout } from "../ipc/bindings/Layout";
import type { Settings } from "../ipc/bindings/Settings";
import type { SettingsPatch } from "../ipc/settings";
import { THEMES, themeSet, type Theme } from "../theme";
import { defaultSettings, patchSettings } from "../settings";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/slider";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import type { NumberDetail } from "@nanosandbox/ui/slider";
import type { CheckedDetail } from "@nanosandbox/ui/switch";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { cardHeading, cardHit, findRow } from "./settings-row";
import { RULES, SCROLLBACK, fieldRules, problem } from "../validation";
import { settingsStyles } from "./settings.styles";

const THEME_LABEL: Record<Theme, string> = { dark: "Dark", light: "Light", system: "System" };
const LAYOUT_LABEL: Record<Layout, string> = { tabs: "Tabs", grid: "Grid" };
const CURSOR_LABEL: Record<CursorStyle, string> = { block: "Block", bar: "Bar", underline: "Underline" };

/** Terminal font sizes and scrollback the app accepts (settings_store.rs). */
export const FONT_SIZE = { min: 10, max: 20 } as const;
export { SCROLLBACK };

/**
 * Settings → Terminal & appearance: theme, the default Workspace layout,
 * terminal font size / scrollback / cursor (applied live to every terminal).
 * Saved in settings.json. The keyboard shortcuts have their own section.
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

  static styles = [boxSizing, settingsStyles];

  /** Save `patch`; when the app refuses it, `restore` puts a number field back on the saved value. */
  private async save(patch: SettingsPatch, restore?: () => void): Promise<void> {
    try {
      await patchSettings(patch);
      this.error = null;
    } catch (err) {
      notifyError("Could not save the setting", err, { source: "settings" });
      restore?.();
      // Re-render even when the message is the same, so live() puts a kit
      // control that already moved back on the saved value.
      this.requestUpdate();
    }
  }

  private seg<T extends string>(label: string, values: readonly T[], names: Record<T, string>, current: T, pick: (v: T) => void) {
    const options: SegmentedOption[] = values.map((v) => ({ value: v, label: names[v] }));
    return html`<nsb-segmented label=${label} .options=${options} .value=${live(current)} @change=${(e: CustomEvent<ValueDetail>) => {
      const v = values.find((x) => x === e.detail.value);
      if (v !== undefined) pick(v);
    }}></nsb-segmented>`;
  }

  private renderAppearance() {
    const q = this.query;
    const a = this.settings.appearance;
    return html`<nsb-card role="region" aria-label="Appearance" heading="Appearance" class=${cardHit("terminal", "Appearance", q)} data-setting="Appearance">
      ${cardHeading("terminal", "Appearance", q)}
      <p class="hint">Also <span class="mono">/theme dark|light|system</span> in the Workspace.</p>
      ${findRow("terminal", "Theme", q, this.seg("Theme", THEMES, THEME_LABEL, a.theme, (t) => themeSet(t)))}
      ${findRow(
        "terminal",
        "Default workspace layout",
        q,
        this.seg("Default workspace layout", ["tabs", "grid"] as const, LAYOUT_LABEL, a.default_layout, (l) => void this.save({ appearance: { default_layout: l } })),
        "For a new (empty) workspace at launch; the Workspace's own toggle still switches."
      )}
    </nsb-card>`;
  }

  private renderTerminal() {
    const q = this.query;
    const t = this.settings.terminal;
    return html`<nsb-card role="region" aria-label="Terminal" heading="Terminal" hint="Applies to every open terminal and to new ones." class=${cardHit("terminal", "Terminal", q)} data-setting="Terminal">
      ${cardHeading("terminal", "Terminal", q)}
      ${findRow(
        "terminal",
        "Font size",
        q,
        html`<nsb-slider
          id="font-size"
          min=${FONT_SIZE.min}
          max=${FONT_SIZE.max}
          step="1"
          unit=" px"
          .value=${live(t.font_size)}
          @change=${(e: CustomEvent<NumberDetail>) => void this.save({ terminal: { font_size: e.detail.value } })}
        ></nsb-slider>`
      )}
      ${findRow(
        "terminal",
        "Scrollback",
        q,
        html`<nsb-text-field
          id="scrollback"
          type="number"
          mono
          ${fieldRules({ ...RULES.scrollback, required: true })}
          .value=${String(t.scrollback)}
          @change=${(e: CustomEvent<ValueDetail>) => {
          // The field shows why a value is refused; only a valid one is saved.
          if (problem(e.detail.value, { ...RULES.scrollback, required: true }) !== "") return;
          const v = Number(e.detail.value);
          const field = e.currentTarget as NsbTextField;
          void this.save({ terminal: { scrollback: v } }, () => (field.value = String(t.scrollback)));
        }}><span slot="suffix" class="muted">lines</span></nsb-text-field>`
      )}
      ${findRow(
        "terminal",
        "Cursor",
        q,
        this.seg("Cursor style", ["block", "bar", "underline"] as const, CURSOR_LABEL, t.cursor_style, (c) => void this.save({ terminal: { cursor_style: c } }))
      )}
      ${findRow(
        "terminal",
        "Cursor blink",
        q,
        html`<nsb-switch label="Cursor blink" .checked=${live(t.cursor_blink)} @change=${(e: CustomEvent<CheckedDetail>) => void this.save({ terminal: { cursor_blink: e.detail.checked } })}></nsb-switch>`
      )}
    </nsb-card>`;
  }

  render() {
    return html`<nsb-section heading="Terminal &amp; appearance" sub="How the app and its terminals look. Changes apply right away.">
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.renderAppearance()} ${this.renderTerminal()}
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-terminal", NsbSettingsTerminal);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-terminal": NsbSettingsTerminal;
  }
}
