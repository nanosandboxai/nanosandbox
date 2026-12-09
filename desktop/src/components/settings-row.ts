import { html, nothing, type TemplateResult } from "lit";
import { highlight, isHit, type SettingsSection } from "../settings-search";

/**
 * One `.row` of a Settings card — the layout rule every Settings section (and
 * every future form row) follows: the label (highlighted when it matches the
 * filter) with its optional `help` in muted text under it on the LEFT, and
 * the control(s) or value aligned to the RIGHT end of the row. Tables (keys,
 * shortcuts) keep their table layout. It becomes `nsb-row` in the UI kit.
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
    <div class="lab">
      ${opts.forId ? html`<label for=${opts.forId}>${highlight(label, query)}</label>` : html`<span class="label">${highlight(label, query)}</span>`}
      ${opts.help === undefined ? nothing : html`<div class="help">${opts.help}</div>`}
    </div>
    <div class="val">${value}</div>
  </div>`;
}

/** A card's heading (highlighted like a row label when it is findable). */
export function cardTitle(section: SettingsSection, title: string, query: string): TemplateResult {
  const hit = isHit(section, title, query);
  return html`<h4 class=${hit ? "hit" : ""} data-setting=${title}>${highlight(title, query)}</h4>`;
}
