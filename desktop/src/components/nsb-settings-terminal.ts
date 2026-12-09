import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import { toApiError } from "../ipc/client";
import type { CursorStyle } from "../ipc/bindings/CursorStyle";
import type { Layout } from "../ipc/bindings/Layout";
import type { Settings } from "../ipc/bindings/Settings";
import type { SettingsPatch } from "../ipc/settings";
import { THEMES, themeSet, type Theme } from "../theme";
import { keymap } from "../keymap";
import { defaultSettings, patchSettings } from "../settings";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/slider";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { SegmentedOption } from "@nanosandbox/ui/segmented";
import type { NumberDetail } from "@nanosandbox/ui/slider";
import type { CheckedDetail } from "@nanosandbox/ui/switch";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { StepBounds, cardHit, findRow } from "./settings-row";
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
  /** The scrollback stepper stops at the accepted range; typed values keep their message. */
  private readonly scrollBounds = new StepBounds(SCROLLBACK.min, SCROLLBACK.max);

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      /* The sketch's text size next to the segmented control (12 px). */
      .blink {
        font-size: 12px;
      }
      td.keys {
        font: 12px var(--mono);
        color: var(--text);
        width: 40%;
      }
    `
  ];

  /** Save `patch`; when the app refuses it, `restore` puts a number field back on the saved value. */
  private async save(patch: SettingsPatch, restore?: () => void): Promise<void> {
    try {
      await patchSettings(patch);
      this.error = null;
    } catch (err) {
      this.error = toApiError(err).message;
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
          step="1000"
          .value=${String(t.scrollback)}
          @keydown=${this.scrollBounds.arm}
          @click=${this.scrollBounds.arm}
          @change=${(e: CustomEvent<ValueDetail>) => {
          const v = Number(this.scrollBounds.value(e.currentTarget as NsbTextField, e.detail.value));
          if (!Number.isInteger(v) || v < SCROLLBACK.min || v > SCROLLBACK.max) {
            this.error = `Scrollback must be ${SCROLLBACK.min.toLocaleString("en-US")}–${SCROLLBACK.max.toLocaleString("en-US")} lines`;
            return;
          }
          const field = e.currentTarget as NsbTextField;
          void this.save({ terminal: { scrollback: v } }, () => (field.value = String(t.scrollback)));
        }}><span slot="suffix" class="muted">lines</span></nsb-text-field>`
      )}
      ${findRow(
        "terminal",
        "Cursor",
        q,
        html`${this.seg("Cursor style", ["block", "bar", "underline"] as const, CURSOR_LABEL, t.cursor_style, (c) => void this.save({ terminal: { cursor_style: c } }))}
          <nsb-switch label="Cursor blink" .checked=${live(t.cursor_blink)} @change=${(e: CustomEvent<CheckedDetail>) => void this.save({ terminal: { cursor_blink: e.detail.checked } })}></nsb-switch
          ><span class="muted blink" aria-hidden="true">Blink</span>`
      )}
    </nsb-card>`;
  }

  render() {
    const q = this.query;
    return html`<nsb-section heading="Terminal &amp; appearance" sub="How the app and its terminals look. Changes apply right away.">
      ${this.error ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
      ${this.renderAppearance()} ${this.renderTerminal()}
      <nsb-card role="region" aria-label="Keyboard shortcuts" heading="Keyboard shortcuts" class=${cardHit("terminal", "Keyboard shortcuts", q)} data-setting="Keyboard shortcuts">
        <table>
          <tbody>
            ${keymap().map((k) => html`<tr><td class="keys">${k.keys}</td><td>${k.action}</td></tr>`)}
          </tbody>
        </table>
      </nsb-card>
    </nsb-section>`;
  }
}

customElements.define("nsb-settings-terminal", NsbSettingsTerminal);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-settings-terminal": NsbSettingsTerminal;
  }
}
