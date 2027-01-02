import { css, html, nothing, svg, type SVGTemplateResult } from "lit";

/**
 * The app's monochrome stroke icons, drawn on a 24×24 grid. The web app has the
 * same drawings: change one only together with it. Render inside
 * `<svg viewBox="0 0 24 24">` with {@link strokeIconStyles}.
 */
export const ICONS = {
  grid: svg`<rect x="3" y="3" width="8" height="10" rx="1.5"/><rect x="13" y="3" width="8" height="6" rx="1.5"/><rect x="3" y="15" width="8" height="6" rx="1.5"/><rect x="13" y="11" width="8" height="10" rx="1.5"/>`,
  box: svg`<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="M3 8l9 5 9-5M12 13v8"/>`,
  layers: svg`<path d="m12 3 9 5-9 5-9-5zM3 13l9 5 9-5"/>`,
  key: svg`<circle cx="8" cy="15" r="4"/><path d="m11 12 9-9M17 6l3 3"/>`,
  disk: svg`<ellipse cx="12" cy="5.5" rx="8" ry="3"/><path d="M4 5.5v13c0 1.7 3.6 3 8 3s8-1.3 8-3v-13M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>`,
  terminal: svg`<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/>`,
  info: svg`<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>`,
  braces: svg`<path d="M8 4H7a2 2 0 0 0-2 2v3a2 2 0 0 1-2 2 2 2 0 0 1 2 2v3a2 2 0 0 0 2 2h1M16 4h1a2 2 0 0 1 2 2v3a2 2 0 0 0 2 2 2 2 0 0 0-2 2v3a2 2 0 0 1-2 2h-1"/>`,
  book: svg`<path d="M5 4h13v13H7a2 2 0 0 0-2 2zM5 19a2 2 0 0 0 2 2h11M9 8h5"/>`,
  /** MCP servers: a two-prong plug and its cable. */
  plug: svg`<path d="M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4"/>`,
  lines: svg`<path d="M5 6h14M5 10.500h9M5 15h14M5 19.500h6"/>`,
  sliders: svg`<path d="M4 7h9M19 7h1M4 17h1M11 17h9"/><circle cx="16" cy="7" r="3"/><circle cx="8" cy="17" r="3"/>`,
  /** Identities: a badge with a person. */
  badge: svg`<rect x="4" y="5" width="16" height="16" rx="2"/><path d="M9.500 3h5v4h-5z"/><circle cx="12" cy="12" r="2"/><path d="M8.500 18a3.500 3.500 0 0 1 7 0"/>`,
  file: svg`<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>`,
  folder: svg`<path d="M3 7a2 2 0 0 1 2-2h4l2 2.500h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>`,
  down: svg`<path d="m5 9 7 7 7-7"/>`,
  plus: svg`<path d="M12 5v14M5 12h14"/>`,
  search: svg`<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/>`,
  /** The account button at the menu's foot. */
  user: svg`<circle cx="12" cy="8.500" r="3.500"/><path d="M5 20a7 7 0 0 1 14 0"/>`,
  /** The menu's last button: widen or shrink it. */
  rail: svg`<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M9 4v16"/>`,
  keyboard: svg`<rect x="2.5" y="6" width="19" height="12" rx="2.5"/><path d="M6.5 10h.01M10 10h.01M14 10h.01M17.5 10h.01M8 14h8"/>`,
  // For the small icons below.
  x: svg`<path d="M6 6l12 12M18 6 6 18"/>`,
  renew: svg`<path d="M4 12a8 8 0 0 1 14-5.300L20 9M20 4v5h-5M20 12a8 8 0 0 1-14 5.300L4 15M4 20v-5h5"/>`,
  check: svg`<path d="m5 12.5 4.5 4.5L19 7.5"/>`,
  more: svg`<path d="M5 12h.01M12 12h.01M19 12h.01" stroke-width="3"/>`,
  stop: svg`<rect x="6" y="6" width="12" height="12" rx="2"/>`,
  play: svg`<path d="M7 5l12 7-12 7z"/>`,
  pause: svg`<path d="M8 5v14M16 5v14"/>`,
  copy: svg`<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15H4V5a1 1 0 0 1 1-1h10v1"/>`,
  right: svg`<path d="m9 5 7 7-7 7"/>`,
  left: svg`<path d="m15 5-7 7 7 7"/>`,
  lock: svg`<rect x="5" y="10.5" width="14" height="10" rx="2.5"/><path d="M8 10.500V7.500a4 4 0 0 1 8 0v3"/>`,
  pencil: svg`<path d="m4 20 1-4.5L16.5 4a2.1 2.1 0 0 1 3 0l.5.5a2.1 2.1 0 0 1 0 3L8.5 19zM14.5 6l3.5 3.5"/>`,
  clock: svg`<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3.5 2"/>`,
  chat: svg`<path d="M4 5h16v11H10l-5 4v-4H4z"/>`,
  pr: svg`<circle cx="6" cy="6" r="2"/><circle cx="6" cy="18" r="2"/><circle cx="18" cy="18" r="2"/><path d="M6 8v8M18 16V9a3 3 0 0 0-3-3h-3M14 3l-3 3 3 3"/>`,
  alert: svg`<circle cx="12" cy="12" r="9"/><path d="M12 7.5v5.5M12 16.5v.1"/>`,
  upload: svg`<path d="M12 15V4M7 9l5-5 5 5M4 20h16"/>`,
  out: svg`<path d="M14 4h6v6M20 4l-9 9M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/>`,
  panel: svg`<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M15 4v16"/>`,
  download: svg`<path d="M12 4v11M7 11l5 5 5-5M4 20h16"/>`,
  bookmark: svg`<path d="M6 3h12v18l-6-4.500L6 21z"/>`,
  trash: svg`<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5"/>`,
  eyeOff: svg`<path d="M4 4l16 16M10 10a3 3 0 0 0 4 4M6.8 7.200C4 9 2.5 12 2.5 12S6 18.5 12 18.500c1.9 0 3.5-.600 4.9-1.500M10.5 5.600c.500-.100 1-.100 1.5-.100 6 0 9.5 6.5 9.5 6.500s-.700 1.4-2.1 2.9"/>`,
  cloud: svg`<path d="M7 18.500a4.5 4.5 0 0 1-.45-8.950 5.7 5.7 0 0 1 10.9-.9A4.950 4.950 0 0 1 17 18.500z"/>`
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

/** One of the icons above on the 16×16 grid, with lines as thick as those of the others there. */
const small = (shape: SVGTemplateResult) => svg`<g transform="scale(.6667)" stroke-width="2.4">${shape}</g>`;

/**
 * The toolbar's 16×16 icons (`toolbar-variants.html` `<symbol>`s). Render
 * inside `<svg class="i" viewBox="0 0 16 16">` with {@link barIconStyles}.
 */
export const BAR_ICONS = {
  lines: small(ICONS.lines),
  search: small(ICONS.search),
  plus: small(ICONS.plus),
  chev: small(ICONS.down),
  folder: small(ICONS.folder),
  bell: svg`<path d="M4 11V7a4 4 0 0 1 8 0v4l1 1H3z"/><path d="M6.5 13.5a1.5 1.5 0 0 0 3 0"/>`,
  // The ui-kit.html 24-grid symbols redrawn on the 16 grid (x, full are the
  // toolbar sketch's own).
  x: small(ICONS.x),
  refresh: small(ICONS.renew),
  check: small(ICONS.check),
  ring: svg`<circle cx="8" cy="8" r="3.5"/>`,
  dot: svg`<circle cx="8" cy="8" r="2.5" fill="currentColor"/>`,
  more: small(ICONS.more),
  full: svg`<path d="M3 6V3h3M10 3h3v3M13 10v3h-3M6 13H3v-3"/>`,
  hide: svg`<circle cx="8" cy="8" r="5.5"/><path d="M5.5 8h5"/>`,
  stop: small(ICONS.stop),
  play: small(ICONS.play),
  pause: small(ICONS.pause),
  copy: small(ICONS.copy),
  layout: svg`<rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="9" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="2.5" y="9" width="4.5" height="4.5" rx="1"/><rect x="9" y="9" width="4.5" height="4.5" rx="1"/>`,
  chevUp: svg`<path d="m4.5 9.5 3.5-3.5 3.5 3.5"/>`,
  chevRight: small(ICONS.right),
  chevLeft: small(ICONS.left),
  lock: small(ICONS.lock),
  edit: small(ICONS.pencil),
  reset: svg`<path d="M2.7 8a5.3 5.3 0 1 0 1.5-3.8L2.7 5.7"/><path d="M2.7 2.7v3h3"/>`,
  // index.html b-snapshot (the panel's More → Snapshots).
  snapshot: small(ICONS.clock),
  // index.html b-file (sketch 3r: an output's row).
  file: small(ICONS.file),
  // index.html b-fork (sketch 2c″: the Sandboxes drawer's More → Fork).
  fork: svg`<circle cx="4.5" cy="3.8" r="1.5"/><circle cx="11.5" cy="3.8" r="1.5"/><circle cx="8" cy="12.2" r="1.5"/><path d="M4.5 5.3v1.2A1.5 1.5 0 0 0 6 8h4a1.5 1.5 0 0 0 1.5-1.5V5.3M8 8v2.7"/>`,
  // Sketch 3t: a diff block's Undo in the editor (the sketch's "↶").
  undo: svg`<path d="M5.5 3.5 2.5 6.5l3 3"/><path d="M2.5 6.5h7a3.5 3.5 0 0 1 0 7H7"/>`,
  // Sketch 3f / 3i / 3j: the Changes screen's back arrow and Create PR (Open in editor uses `open`).
  back: small(ICONS.left),
  // The pane's More / Start menus: Conversations, Choose conversation.
  chat: small(ICONS.chat),
  pr: small(ICONS.pr),
  // Sketch 3h: a picker row with a problem (its reason in the tooltip).
  warn: small(ICONS.alert),
  info: svg`<circle cx="8" cy="8" r="6"/><path d="M8 7.5v3.5M8 5.3h.01"/>`,
  // panel-variants.html (variant C's actions bar).
  diff: svg`<path d="M5 3v6M2 6h6M3 13h6M11 3v10"/>`,
  upload: small(ICONS.upload),
  term: small(ICONS.terminal),
  open: small(ICONS.out),
  tabs: svg`<rect x="2" y="4.5" width="12" height="8.5" rx="1.5"/><path d="M6 4.5V3.3a.8.8 0 0 1 .8-.8h2.4a.8.8 0 0 1 .8.8v1.2"/>`,
  panel: small(ICONS.panel),
  /** Copy a file out of the library (Artifacts). */
  download: small(ICONS.download),
  /** Keep a file in the library (Artifacts). */
  bookmark: small(ICONS.bookmark),
  // The sandbox panel's sections Skills and MCP servers.
  book: small(ICONS.book),
  plug: small(ICONS.plug),
  // Sandbox panel Sessions (sketch 3f, 3k): switch the pane to a conversation, delete one.
  attach: svg`<path d="M9.5 2.8h2.7a1 1 0 0 1 1 1v8.4a1 1 0 0 1-1 1H9.5"/><path d="M2.8 8h7.4M7.4 5.2 10.2 8l-2.8 2.8"/>`,
  trash: small(ICONS.trash),
  eyeOff: small(ICONS.eyeOff),
  // The account menu and the Settings sections.
  sliders: small(ICONS.sliders),
  keyboard: small(ICONS.keyboard),
  key: small(ICONS.key),
  disk: small(ICONS.disk),
  box: small(ICONS.box),
  /** Where a project or a sandbox runs: this computer, or a place. */
  laptop: svg`<rect x="3" y="3.300" width="10" height="7" rx="1.200"/><path d="M1.700 12.700h12.600"/>`,
  cloud: small(ICONS.cloud)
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
