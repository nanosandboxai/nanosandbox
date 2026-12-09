import { css, html, svg, type SVGTemplateResult } from "lit";

/**
 * The app's monochrome stroke icons: the sketch's `<symbol>` defs
 * (desktop/design/sketches/index.html), drawn on a 24×24 grid. Render inside
 * `<svg viewBox="0 0 24 24">` with {@link strokeIconStyles}.
 */
export const ICONS = {
  grid: svg`<rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/>`,
  box: svg`<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="M3 8l9 5 9-5M12 13v8"/>`,
  layers: svg`<path d="m12 3 9 5-9 5-9-5z"/><path d="m3 13 9 5 9-5"/>`,
  key: svg`<circle cx="8" cy="15" r="4"/><path d="m11 12 9-9M17 6l3 3"/>`,
  disk: svg`<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>`,
  gear: svg`<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/>`,
  terminal: svg`<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>`,
  info: svg`<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>`
} satisfies Record<string, SVGTemplateResult>;

export type IconName = keyof typeof ICONS;

/** The rail's icon look: 18 px, `currentColor` stroke 1.6, round caps. */
export const strokeIconStyles = css`
  svg.icon {
    width: 18px;
    height: 18px;
    flex: none;
    stroke: currentColor;
    fill: none;
    stroke-width: 1.6;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
`;

/**
 * The toolbar's 16×16 icons (`toolbar-variants.html` `<symbol>`s). Render
 * inside `<svg class="i" viewBox="0 0 16 16">` with {@link barIconStyles}.
 */
export const BAR_ICONS = {
  search: svg`<circle cx="7" cy="7" r="4.5"/><path d="m10.5 10.5 3 3"/>`,
  plus: svg`<path d="M8 3v10M3 8h10"/>`,
  chev: svg`<path d="m4.5 6.5 3.5 3.5 3.5-3.5"/>`,
  folder: svg`<path d="M2 4.5V12a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1H8L6.5 3.5H3A1 1 0 0 0 2 4.5z"/>`,
  bell: svg`<path d="M4 11V7a4 4 0 0 1 8 0v4l1 1H3z"/><path d="M6.5 13.5a1.5 1.5 0 0 0 3 0"/>`
} satisfies Record<string, SVGTemplateResult>;

export type BarIconName = keyof typeof BAR_ICONS;

/** `<svg class="i">` for a toolbar icon (16 px; `.chev` 12 px). */
export function barIcon(name: BarIconName, cls = "i") {
  return html`<svg class=${cls} viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS[name]}</svg>`;
}

/** The toolbar's icon look: 16 px, `currentColor` stroke 1.6, round caps. */
export const barIconStyles = css`
  svg.i {
    width: 16px;
    height: 16px;
    flex: none;
    stroke: currentColor;
    fill: none;
    stroke-width: 1.6;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  svg.i.chev {
    width: 12px;
    height: 12px;
  }
`;
