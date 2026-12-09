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
 * Kit number fields in Settings carry no `min` / `max`: the kit would clamp a
 * typed value on blur and the section's own message ("vCPUs: '-1' is not a
 * positive number", "Scrollback must be …") would never show. The stepper
 * and ↑ / ↓ still stop at the bounds: `arm` (a capture listener for keydown
 * and click on the field) marks a step, and `value()` clamps only a stepped
 * value, writing it back to the field.
 */
export class StepBounds {
  private stepping = false;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(
    private readonly min: number,
    private readonly max = Number.POSITIVE_INFINITY
  ) {}

  /** Listener object for `@keydown` and `@click` (capture: it runs before the field steps). */
  readonly arm = {
    capture: true,
    handleEvent: (e: Event): void => {
      if (e instanceof KeyboardEvent && e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
      this.stepping = true;
      // After the whole dispatch: the field steps and reports `change` within it.
      clearTimeout(this.timer);
      this.timer = setTimeout(() => (this.stepping = false), 0);
    }
  };

  /** The value to use for a `change` of `field`: a stepped value kept within the bounds. */
  value(field: { value: string }, text: string): string {
    if (!this.stepping || text.trim() === "") return text;
    const n = Number(text);
    if (!Number.isFinite(n)) return text;
    const bounded = Math.min(this.max, Math.max(this.min, n));
    if (bounded === n) return text;
    field.value = String(bounded);
    return field.value;
  }
}
