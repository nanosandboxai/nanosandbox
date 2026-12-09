import { svg, type SVGTemplateResult } from "lit";

/** Monochrome 24-grid stroke glyphs the kit draws itself (from ui-kit.html). */
const glyph = (body: SVGTemplateResult, cls = "i") =>
  svg`<svg class=${cls} viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`;

export const icons = {
  check: (cls?: string) => glyph(svg`<path d="m5 12.5 4.5 4.5L19 7.5"/>`, cls),
  chevDown: (cls?: string) => glyph(svg`<path d="m6 9 6 6 6-6"/>`, cls),
  plus: (cls?: string) => glyph(svg`<path d="M12 5v14M5 12h14"/>`, cls),
  minus: (cls?: string) => glyph(svg`<path d="M5 12h14"/>`, cls),
  search: (cls?: string) => glyph(svg`<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>`, cls),
  eye: (cls?: string) =>
    glyph(svg`<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="3"/>`, cls),
  eyeOff: (cls?: string) =>
    glyph(
      svg`<path d="M3 3l18 18M10.6 5.6A9 9 0 0 1 12 5.5c6 0 9.5 6.5 9.5 6.5a16 16 0 0 1-3 3.8M6.5 7.2C4 9 2.5 12 2.5 12S6 18.5 12 18.5c1.7 0 3.2-.5 4.5-1.2M9.9 9.9a3 3 0 0 0 4.2 4.2"/>`,
      cls
    ),
  err: (cls?: string) => glyph(svg`<circle cx="12" cy="12" r="9"/><path d="m9 9 6 6M15 9l-6 6"/>`, cls),
  ok: (cls?: string) => glyph(svg`<circle cx="12" cy="12" r="9"/><path d="m8 12.2 2.8 2.8L16 9.5"/>`, cls),
  info: (cls?: string) => glyph(svg`<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>`, cls),
  alert: (cls?: string) => glyph(svg`<path d="M12 3.5 2.5 20h19z"/><path d="M12 10v4.5M12 17.2h.01"/>`, cls),
  x: (cls?: string) => glyph(svg`<path d="M6 6l12 12M18 6 6 18"/>`, cls),
  chevRight: (cls?: string) => glyph(svg`<path d="m9 6 6 6-6 6"/>`, cls),
  sort: (cls?: string) => glyph(svg`<path d="m8 9 4-4 4 4M8 15l4 4 4-4"/>`, cls)
};

/** The circular progress glyph (also the button's loading indicator). */
export const spinner = svg`<svg class="spinner" viewBox="0 0 24 24" aria-hidden="true"><circle class="track" cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="9"/></svg>`;
