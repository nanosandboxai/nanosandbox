import { html, nothing, type TemplateResult } from "lit";
import { highlight, isHit, type SettingsSection } from "../settings-search";

/**
 * One `.row` of a Settings card: the 170 px label (highlighted when it matches
 * the filter) and the value; `help` goes under the value in muted text.
 */
export function settingRow(
  section: SettingsSection,
  label: string,
  query: string,
  value: unknown,
  opts: { help?: unknown; forId?: string } = {}
): TemplateResult {
  const hit = isHit(section, label, query);
  return html`<div class="row ${hit ? "hit" : ""}" data-setting=${label}>
    ${opts.forId ? html`<label for=${opts.forId}>${highlight(label, query)}</label>` : html`<span class="label">${highlight(label, query)}</span>`}
    <div class="val">${value}</div>
    ${opts.help === undefined ? nothing : html`<div class="help">${opts.help}</div>`}
  </div>`;
}

/** A card's heading (highlighted like a row label when it is findable). */
export function cardTitle(section: SettingsSection, title: string, query: string): TemplateResult {
  const hit = isHit(section, title, query);
  return html`<h4 class=${hit ? "hit" : ""} data-setting=${title}>${highlight(title, query)}</h4>`;
}
