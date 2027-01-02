import { css, html, nothing, svg, type SVGTemplateResult } from "lit";

/**
 * The app's monochrome stroke icons: the sketch's `<symbol>` defs
 * (desktop/design/sketches/index.html), drawn on a 24×24 grid. Render inside
 * `<svg viewBox="0 0 24 24">` with {@link strokeIconStyles}.
 */
export const ICONS = {
  grid: svg`<rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/>`,
  box: svg`<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="M3 8l9 5 9-5M12 13v8"/>`,
  layers: svg`<path d="m12 3 9 5-9 5-9-5zM3 13l9 5 9-5"/>`,
  key: svg`<circle cx="8" cy="15" r="4"/><path d="m11 12 9-9M17 6l3 3"/>`,
  disk: svg`<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>`,
  terminal: svg`<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>`,
  info: svg`<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>`,
  braces: svg`<path d="M8 4H7a2 2 0 0 0-2 2v3a2 2 0 0 1-2 2 2 2 0 0 1 2 2v3a2 2 0 0 0 2 2h1M16 4h1a2 2 0 0 1 2 2v3a2 2 0 0 0 2 2 2 2 0 0 0-2 2v3a2 2 0 0 1-2 2h-1"/>`,
  book: svg`<path d="M5 4h13v13H7a2 2 0 0 0-2 2zM5 19a2 2 0 0 0 2 2h11M9 8h5"/>`,
  /** MCP servers: a two-prong plug and its cable. */
  plug: svg`<path d="M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4"/>`,
  lines: svg`<path d="M5 6h14M5 10.500h9M5 15h14M5 19.500h6"/>`,
  sliders: svg`<path d="M4 7h9M19 7h1M4 17h1M11 17h9"/><circle cx="16" cy="7" r="3"/><circle cx="8" cy="17" r="3"/>`,
  file: svg`<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>`,
  folder: svg`<path d="M3 7a2 2 0 0 1 2-2h4l2 2.500h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>`,
  down: svg`<path d="m5 9 7 7 7-7"/>`,
  plus: svg`<path d="M12 5v14M5 12h14"/>`,
  search: svg`<circle cx="11" cy="11" r="6.500"/><path d="m16 16 4 4"/>`,
  /** The account button at the menu's foot. */
  user: svg`<circle cx="12" cy="8.500" r="3.500"/><path d="M5 20a7 7 0 0 1 14 0"/>`,
  /** The menu's last button: widen or shrink it. */
  rail: svg`<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M9 4v16"/>`,
  keyboard: svg`<rect x="2.5" y="6" width="19" height="12" rx="2"/><path d="M6.5 10h.01M10 10h.01M14 10h.01M17.5 10h.01M8 14h8"/>`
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
  lines: svg`<path d="M3 3.500h10M3 6.500h6M3 9.500h10M3 12.500h4"/>`,
  search: svg`<circle cx="7" cy="7" r="4.5"/><path d="m10.5 10.5 3 3"/>`,
  plus: svg`<path d="M8 3v10M3 8h10"/>`,
  chev: svg`<path d="m4.5 6.5 3.5 3.5 3.5-3.5"/>`,
  folder: svg`<path d="M2 4.5V12a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1H8L6.5 3.5H3A1 1 0 0 0 2 4.5z"/>`,
  bell: svg`<path d="M4 11V7a4 4 0 0 1 8 0v4l1 1H3z"/><path d="M6.5 13.5a1.5 1.5 0 0 0 3 0"/>`,
  // The ui-kit.html 24-grid symbols redrawn on the 16 grid (x, full are the
  // toolbar sketch's own).
  x: svg`<path d="M4 4l8 8M12 4l-8 8"/>`,
  refresh: svg`<path d="M13.3 8a5.3 5.3 0 1 1-1.5-3.8l1.5 1.5"/><path d="M13.3 2.7v3h-3"/>`,
  check: svg`<path d="m3.3 8.3 3 3L12.7 5"/>`,
  ring: svg`<circle cx="8" cy="8" r="3.5"/>`,
  dot: svg`<circle cx="8" cy="8" r="2.5" fill="currentColor"/>`,
  more: svg`<circle cx="3.7" cy="8" r=".7"/><circle cx="8" cy="8" r=".7"/><circle cx="12.3" cy="8" r=".7"/>`,
  full: svg`<path d="M3 6V3h3M10 3h3v3M13 10v3h-3M6 13H3v-3"/>`,
  hide: svg`<circle cx="8" cy="8" r="5.5"/><path d="M5.5 8h5"/>`,
  stop: svg`<rect x="4" y="4" width="8" height="8" rx="1.3"/>`,
  play: svg`<path d="M5 3.3v9.4l7.3-4.7z"/>`,
  pause: svg`<path d="M5.5 3.5v9M10.5 3.5v9"/>`,
  copy: svg`<rect x="6" y="6" width="7.3" height="7.3" rx="1.3"/><path d="M3.3 10V4a1.3 1.3 0 0 1 1.3-1.3H10"/>`,
  layout: svg`<rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="9" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="2.5" y="9" width="4.5" height="4.5" rx="1"/><rect x="9" y="9" width="4.5" height="4.5" rx="1"/>`,
  chevUp: svg`<path d="m4.5 9.5 3.5-3.5 3.5 3.5"/>`,
  chevRight: svg`<path d="m6.5 4.5 3.5 3.5-3.5 3.5"/>`,
  chevLeft: svg`<path d="m9.5 4.5-3.5 3.5 3.5 3.5"/>`,
  lock: svg`<rect x="3.5" y="7" width="9" height="6.5" rx="1.3"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/>`,
  edit: svg`<path d="M10.5 3.2 12.8 5.5 6 12.3H3.7V10z"/><path d="m9.2 4.5 2.3 2.3"/>`,
  reset: svg`<path d="M2.7 8a5.3 5.3 0 1 0 1.5-3.8L2.7 5.7"/><path d="M2.7 2.7v3h3"/>`,
  // index.html b-snapshot (the panel's More → Snapshots).
  snapshot: svg`<circle cx="8" cy="8" r="5.5"/><path d="M8 5.2V8l2 1.4"/>`,
  // index.html b-file (sketch 3r: an output's row).
  file: svg`<path d="M4 1.8h5l3 3V14a.2.2 0 0 1-.2.2H4.2A.2.2 0 0 1 4 14z"/><path d="M9 1.8V5h3"/>`,
  // index.html b-fork (sketch 2c″: the Sandboxes drawer's More → Fork).
  fork: svg`<circle cx="4.5" cy="3.8" r="1.5"/><circle cx="11.5" cy="3.8" r="1.5"/><circle cx="8" cy="12.2" r="1.5"/><path d="M4.5 5.3v1.2A1.5 1.5 0 0 0 6 8h4a1.5 1.5 0 0 0 1.5-1.5V5.3M8 8v2.7"/>`,
  // Sketch 3t: a diff block's Undo in the editor (the sketch's "↶").
  undo: svg`<path d="M5.5 3.5 2.5 6.5l3 3"/><path d="M2.5 6.5h7a3.5 3.5 0 0 1 0 7H7"/>`,
  // Sketch 3f / 3i / 3j: the Changes screen's back arrow and Create PR (Open in editor uses `open`).
  back: svg`<path d="M13 8H3M7 4 3 8l4 4"/>`,
  // The pane's More / Start menus: Conversations, Choose conversation.
  chat: svg`<path d="M2.5 4a1 1 0 0 1 1-1h9a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H7l-3 2.5v-2.5h-.5a1 1 0 0 1-1-1z"/>`,
  pr: svg`<circle cx="4.5" cy="3.8" r="1.5"/><circle cx="4.5" cy="12.2" r="1.5"/><circle cx="11.5" cy="12.2" r="1.5"/><path d="M4.5 5.3v5.4M11.5 10.7V6.5a1.5 1.5 0 0 0-1.5-1.5H7.5M9 3.5 7.5 5 9 6.5"/>`,
  // Sketch 3h: a picker row with a problem (its reason in the tooltip).
  warn: svg`<path d="M8 2.5 1.8 13.5h12.4z"/><path d="M8 6.8v3M8 11.6h.01"/>`,
  info: svg`<circle cx="8" cy="8" r="6"/><path d="M8 7.5v3.5M8 5.3h.01"/>`,
  // panel-variants.html (variant C's actions bar).
  diff: svg`<path d="M5 3v6M2 6h6M3 13h6M11 3v10"/>`,
  upload: svg`<path d="M8 11V3M5 6l3-3 3 3M3 13h10"/>`,
  term: svg`<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="m5 7 2 1.5L5 10M9 10h2"/>`,
  open: svg`<path d="M9 3h4v4M13 3 7.5 8.5"/><path d="M11.5 9.5V13H3V4.5h3.5"/>`,
  tabs: svg`<rect x="2" y="4.5" width="12" height="8.5" rx="1.5"/><path d="M6 4.5V3.3a.8.8 0 0 1 .8-.8h2.4a.8.8 0 0 1 .8.8v1.2"/>`,
  panel: svg`<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M10 3v10"/>`,
  /** Copy a file out of the library (Artifacts). */
  download: svg`<path d="M8 3v8M5 8l3 3 3-3M3 13h10"/>`,
  /** Keep a file in the library (Artifacts). */
  bookmark: svg`<path d="M4 2h8v12l-4-3-4 3z"/>`,
  // The sandbox panel's sections Skills and MCP servers.
  book: svg`<path d="M3.3 2.7H12v8.600H4.700a1.400 1.400 0 0 0-1.400 1.400zM3.300 12.700a1.400 1.400 0 0 0 1.400 1.300H12M6 5.300h3.300"/>`,
  plug: svg`<path d="M6 2v3.300M10 2v3.300M4 5.300h8v2a4 4 0 0 1-8 0zM8 11.300V14"/>`,
  // Sandbox panel Sessions (sketch 3f, 3k): switch the pane to a conversation, delete one.
  attach: svg`<path d="M9.5 2.8h2.7a1 1 0 0 1 1 1v8.4a1 1 0 0 1-1 1H9.5"/><path d="M2.8 8h7.4M7.4 5.2 10.2 8l-2.8 2.8"/>`,
  trash: svg`<path d="M2.8 4.3h10.4M6.3 4.3V2.8h3.4v1.5M4.3 4.3l.6 8.2a1 1 0 0 0 1 .9h4.2a1 1 0 0 0 1-.9l.6-8.2M6.8 6.8v4M9.2 6.8v4"/>`,
  eyeOff: svg`<path d="M2 2l12 12M6.6 6.6a2 2 0 0 0 2.8 2.8M4.3 4.6C2.6 5.8 1.5 8 1.5 8s2.5 4.5 6.5 4.5c1.3 0 2.5-.4 3.4-1M7 3.6l1-.1c4 0 6.5 4.5 6.5 4.5s-.5 1-1.5 2.1"/>`,
  // The account menu and the Settings sections.
  sliders: svg`<path d="M2.700 4.700h6M12.700 4.700h.6M2.700 11.300h.6M7.300 11.300h6"/><circle cx="10.700" cy="4.700" r="2"/><circle cx="5.300" cy="11.300" r="2"/>`,
  keyboard: svg`<rect x="1.700" y="4" width="12.600" height="8" rx="1.300"/><path d="M4.300 6.700h.01M6.700 6.700h.01M9 6.700h.01M11.700 6.700h.01M5.300 9.300h5.300"/>`,
  key: svg`<circle cx="5.300" cy="10" r="2.700"/><path d="m7.300 8 6-6M11.300 4l2 2"/>`,
  disk: svg`<ellipse cx="8" cy="4" rx="5.300" ry="2"/><path d="M2.700 4v8c0 1.100 2.400 2 5.300 2s5.300-.9 5.300-2V4M2.700 8c0 1.100 2.400 2 5.300 2s5.300-.9 5.300-2"/>`,
  box: svg`<path d="M14 5.300 8 2 2 5.300v5.400L8 14l6-3.300z"/><path d="m2 5.300 6 3.400 6-3.400M8 8.700V14"/>`,
  /** Where a project or a sandbox runs: this computer, or a place. */
  laptop: svg`<rect x="3" y="3.300" width="10" height="7" rx="1.200"/><path d="M1.700 12.700h12.600"/>`,
  cloud: svg`<path d="M4.700 12.300a3 3 0 0 1-.3-5.970 3.800 3.800 0 0 1 7.250-.6 3.300 3.300 0 0 1-.35 6.570z"/>`
} satisfies Record<string, SVGTemplateResult>;

export type BarIconName = keyof typeof BAR_ICONS;

/** `<svg class="i">` for a 16-grid icon (16 px; `.chev` 12 px, `.sm` 12 px). */
export function barIcon(name: BarIconName, cls = "i") {
  return html`<svg class=${cls} viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS[name]}</svg>`;
}

/**
 * A 16-grid icon that carries its own stroke look (no stylesheet needed):
 * for a kit control's slot (`slot="icon"` of `nsb-button`) or a kit menu
 * item's `icon`, which render it inside the kit's shadow root.
 */
export function kitIcon(name: BarIconName, slot?: string) {
  return html`<svg
    slot=${slot ?? nothing}
    width="16"
    height="16"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.6"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    ${BAR_ICONS[name]}
  </svg>`;
}

/** The icon of where something runs ({@link whereIconStyles}). */
export function whereIcon(name: "laptop" | "cloud", title: string) {
  return html`<svg class="where ${name}" viewBox="0 0 16 16" role="img" aria-label=${title}><title>${title}</title>${BAR_ICONS[name]}</svg>`;
}

/**
 * The same beside a sandbox's name or as a fact: its name is for a screen reader and,
 * with `tip`, in the app's tooltip. Without it, what it stands in says it in its own.
 */
export function whereMark(name: "laptop" | "cloud", label: string, tip = true) {
  return html`<span class="wh" title=${tip ? label : nothing}><svg class="where ${name}" viewBox="0 0 16 16" role="img" aria-label=${label}>${BAR_ICONS[name]}</svg></span>`;
}

export const whereIconStyles = css`
  .wh {
    display: inline-flex;
    flex: none;
    vertical-align: middle;
  }
  svg.where {
    width: 15px;
    height: 15px;
    flex: none;
    stroke: currentColor;
    fill: none;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
    color: var(--text-muted);
  }
  svg.where.cloud {
    color: var(--accent-2);
  }
`;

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
  svg.i.chev,
  svg.i.sm {
    width: 12px;
    height: 12px;
  }
`;

/**
 * `.ib`: an icon-only `<button>` (a {@link barIcon} inside, with `title` and
 * `aria-label`): a 16 px glyph in a 28 px hit target, muted until hovered.
 * Use with {@link barIconStyles}; screens on the kit use `nsb-icon-button`.
 */
export const iconButtonStyles = css`
  button.ib {
    flex: none;
    width: 28px;
    height: 28px;
    display: inline-grid;
    place-items: center;
    margin: 0;
    padding: 0;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
  }
  button.ib:hover:enabled {
    color: var(--text);
    background: rgba(var(--text-rgb), 0.08);
  }
  button.ib:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  button.ib:disabled {
    opacity: 0.5;
    cursor: default;
  }
`;
