import { html, nothing, type TemplateResult } from "lit";
import "@nanosandbox/ui/row";
import { highlight, isHit, type SettingsSection } from "../settings-search";

/**
 * One Settings line as the kit's `nsb-row` (label + help on the LEFT, the
 * control(s) at the RIGHT END; the row rule), made findable by "Find a
 * setting": a hit gets the `hit` class and its label is slotted with the
 * matched text in a `<mark>`. `help` is the row's help text; a template
 * (mono spans, a status line) goes into the row's `help` slot instead.
 */
export function findRow(
  section: SettingsSection,
  label: string,
  query: string,
  control: unknown,
  help?: string | TemplateResult
): TemplateResult {
  const hit = isHit(section, label, query);
  const rich = help !== undefined && typeof help !== "string";
  return html`<nsb-row class=${hit ? "hit" : ""} data-setting=${label} label=${label} help=${typeof help === "string" ? help : ""}>
    ${hit ? html`<span slot="label">${highlight(label, query)}</span>` : nothing}${rich ? html`<span slot="help">${help}</span>` : nothing}${control}
  </nsb-row>`;
}

/** Whether a card's heading is the setting "Find a setting" is looking for. */
export function cardHit(section: SettingsSection, heading: string, query: string): string {
  return isHit(section, heading, query) ? "hit" : "";
}

/**
 * A hit card's heading for the kit card's `heading` slot, with only the
 * matched text in a `<mark>` (the `heading` attribute stays for the rest).
 */
export function cardHeading(section: SettingsSection, heading: string, query: string): TemplateResult | typeof nothing {
  return isHit(section, heading, query) ? html`<span slot="heading">${highlight(heading, query)}</span>` : nothing;
}
