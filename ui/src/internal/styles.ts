import { css } from "lit";

/**
 * Token bridge: every component reads the public tokens (ui/src/tokens.css)
 * through private `--_*` names with the dark values as fallbacks, so a
 * component renders even where only part of the token set is defined (the
 * desktop app's own tokens.css defines the colour roles, not the new ones).
 */
// --_reduce: 1 under reduced motion: loops (spinner, bars, skeleton, pulse) switch on it.
export const tokens = css`
  :host {
    --_accent: var(--accent, #ff6b6b);
    --_accent-rgb: var(--accent-rgb, 255, 107, 107);
    --_accent-ink: var(--accent-ink, #ff6b6b);
    --_on-accent: var(--on-accent, #000000);
    --_text: var(--text, #ffffff);
    --_text-subtle: var(--text-subtle, #b0b0b0);
    --_text-muted: var(--text-muted, #8f8f8f);
    --_text-rgb: var(--text-rgb, 255, 255, 255);
    --_err: var(--err, #ff6b6b);
    --_err-rgb: var(--err-rgb, 255, 107, 107);
    --_ok: var(--ok, #28c840);
    --_ok-rgb: var(--ok-rgb, 40, 200, 64);
    --_warn: var(--warn, #e3b341);
    --_warn-rgb: var(--warn-rgb, 227, 179, 65);
    --_info: var(--accent-2, #8fb4ff);
    --_info-rgb: var(--accent-2-rgb, 143, 180, 255);
    --_idle: var(--idle, #8f8f8f);
    --_bg-app: var(--bg-app, #0a0a0a);
    --_bg-surface: var(--bg-surface, #131313);
    --_bg-elevated: var(--bg-elevated, #1f1f1f);
    --_bg-input: var(--bg-input, #0a0a0a);
    --_border: var(--border, #282828);
    --_border-strong: var(--border-strong, #8f8f8f);
    --_border-subtle: var(--border-subtle, #282828);
    --_border-focus: var(--border-focus, #ff6b6b);
    --_focus-ring: var(--focus-ring, #ff6b6b);
    --_scrim: var(--scrim, rgba(0, 0, 0, 0.45));
    --_sans: var(--sans, "Space Grotesk Variable", system-ui, sans-serif);
    --_mono: var(--mono, "JetBrains Mono", ui-monospace, monospace);
    --_fs-micro: var(--fs-micro, 11px);
    --_fs-xs: var(--fs-xs, 12px);
    --_fs-sm: var(--fs-sm, 13px);
    --_fs-md: var(--fs-md, 14px);
    --_fs-lg: var(--fs-lg, 16px);
    --_fs-xl: var(--fs-xl, 21px);
    --_h: var(--control-h, 40px);
    --_h-sm: var(--control-h-sm, 32px);
    --_wash: var(--wash, rgba(255, 107, 107, 0.16));
    --_r-full: var(--radius-full, 999px);
    --_on-err: var(--on-err, #000000);
    --_control-w: var(--nsb-control-width, 280px);
    --_r-xs: var(--radius-xs, 6px);
    --_r-sm: var(--radius-sm, 9px);
    --_r-md: var(--radius-md, 12px);
    --_r-lg: var(--radius-lg, 18px);
    --_r-xl: var(--radius-xl, 24px);
    --_shadow-1: var(--shadow-1, 0 1px 2px rgba(0, 0, 0, 0.35));
    --_shadow-2: var(--shadow-2, 0 18px 50px rgba(0, 0, 0, 0.4));
    --_shadow-3: var(--shadow-3, 0 24px 80px rgba(0, 0, 0, 0.5));
    --_hover: var(--state-hover, 0.08);
    --_focus: var(--state-focus, 0.1);
    --_pressed: var(--state-pressed, 0.12);
    --_disabled: var(--state-disabled, 0.38);
    --_fast: var(--motion-fast, 120ms);
    --_base: var(--motion-base, 200ms);
    --_slow: var(--motion-slow, 320ms);
    --_ease: var(--ease-standard, cubic-bezier(0.2, 0, 0, 1));
    --_ease-emph: var(--ease-emphasized, cubic-bezier(0.05, 0.7, 0.1, 1));
    --_ease-dec: var(--ease-decelerate, cubic-bezier(0, 0, 0, 1));
    --_ease-acc: var(--ease-accelerate, cubic-bezier(0.3, 0, 1, 1));
    --_pop-scale: var(--move-pop-scale, 0.96);
    --_pop-y: var(--move-pop-y, -4px);
    --_move-ind: var(--move-indicator, var(--_base));
    --_toast-y: var(--move-toast-y, 8px);
    --_reduce: var(--motion-reduce, 0);
  }
  @media (prefers-reduced-motion: reduce) {
    :host {
      --_base: var(--_fast);
      --_slow: var(--_fast);
      --_pop-scale: 1;
      --_pop-y: 0px;
      --_move-ind: 0ms;
      --_toast-y: 0px;
      --_reduce: 1;
    }
  }
  *,
  *::before,
  *::after {
    box-sizing: border-box;
  }
`;

/**
 * The state layer (one overlay in currentColor, opacity per state) and the
 * single focus ring. `data-state="hover|focus|pressed"` on the host forces a
 * state so the gallery can draw every state side by side.
 */
export const interaction = css`
  .sl {
    position: relative;
    isolation: isolate;
  }
  .sl::after {
    content: "";
    position: absolute;
    inset: 0;
    border-radius: inherit;
    background: currentColor;
    opacity: 0;
    pointer-events: none;
    transition: opacity var(--_fast) var(--_ease);
  }
  .sl:hover::after,
  :host([data-state="hover"]) .sl::after {
    opacity: var(--_hover);
  }
  .sl:focus-visible::after,
  :host([data-state="focus"]) .sl::after {
    opacity: var(--_focus);
  }
  .sl:active::after,
  :host([data-state="pressed"]) .sl::after {
    opacity: var(--_pressed);
  }
  .fr:focus {
    outline: none;
  }
  .fr:focus-visible,
  :host([data-state="focus"]) .fr {
    outline: var(--focus-ring-width, 2px) solid var(--_focus-ring);
    outline-offset: var(--focus-ring-offset, 2px);
  }
`;

/** Help / error text under a standalone field. */
export const helpText = css`
  .help {
    display: flex;
    align-items: center;
    gap: 5px;
    font: 400 var(--_fs-xs)/1.4 var(--_sans);
    color: var(--_text-muted);
  }
  .help.err {
    color: var(--_err);
  }
  .help svg {
    width: 13px;
    height: 13px;
  }
`;

/**
 * The popover list surface (select list, menu): 4 px padded surface, group
 * labels, 36 px options with an accent-tinted highlight (`.active`), mono
 * `.meta` on the right, `.kbd` hints. Absolute under its anchor (`.up`:
 * above, `.end`: right-aligned) where the top layer is missing.
 */
export const listStyles = css`
  .list {
    position: absolute;
    z-index: 30;
    left: 0;
    top: calc(100% + 4px);
    overflow-y: auto;
    padding: 5px;
    background: var(--_bg-surface);
    border: 1px solid var(--_border);
    border-radius: 14px;
    box-shadow: var(--_shadow-2);
    color: var(--_text);
    font: var(--_fs-sm)/1.2 var(--_sans);
    outline: none;
  }
  .list.up {
    top: auto;
    bottom: calc(100% + 4px);
  }
  .list.end {
    left: auto;
    right: 0;
  }
  .group {
    padding: 6px 8px 3px;
    font: 600 var(--_fs-micro)/1.4 var(--_sans);
    color: var(--_text-muted);
  }
  .option {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 36px;
    padding: 0 12px;
    border-radius: var(--_r-sm);
    color: var(--_text-subtle);
    cursor: pointer;
    white-space: nowrap;
  }
  .option.active {
    background: rgba(var(--_text-rgb), 0.07);
    color: var(--_text);
  }
  .option[aria-disabled="true"] {
    opacity: var(--_disabled);
    cursor: default;
  }
  .meta {
    margin-left: auto;
    padding-left: 16px;
    font: var(--_fs-xs) var(--_mono);
    color: var(--_text-muted);
  }
  .kbd {
    padding: 0 5px;
    border: 1px solid var(--_border);
    border-radius: var(--_r-xs);
    font: var(--_fs-xs)/16px var(--_mono);
  }
`;

/**
 * The field surface (text field, combobox): the host at
 * `--nsb-control-width`, the bordered `.field` with hover / focus / error /
 * disabled states (`data-state` forces hover or focus) and its bare `input`.
 */
export const fieldStyles = css`
  :host {
    display: inline-flex;
    flex-direction: column;
    gap: 5px;
    width: var(--_control-w);
    min-width: 0;
    vertical-align: middle;
  }
  :host([hidden]) {
    display: none;
  }
  .field {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--_h);
    padding: 0 14px;
    min-width: 0;
    border: 1px solid var(--_border);
    border-radius: var(--_r-md);
    background: var(--_bg-input);
    color: var(--_text);
    cursor: text;
    transition:
      border-color var(--_fast) var(--_ease),
      box-shadow var(--_fast) var(--_ease);
  }
  .field:hover,
  :host([data-state="hover"]) .field {
    border-color: var(--_border-strong);
  }
  .field:focus-within,
  :host([data-state="focus"]) .field {
    border-color: var(--_border-focus);
    box-shadow: none;
  }
  :host([error]:not([error=""])) .field {
    border-color: rgba(var(--_err-rgb), 0.6);
  }
  :host([error]:not([error=""])) .field:focus-within {
    box-shadow: 0 0 0 3px rgba(var(--_err-rgb), 0.16);
  }
  :host([disabled]) .field,
  :host(:disabled) .field {
    opacity: var(--_disabled);
    pointer-events: none;
  }
  input {
    all: unset;
    flex: 1;
    min-width: 0;
    font: var(--_fs-md)/1.2 var(--_sans);
    color: var(--_text);
  }
  input::placeholder {
    color: var(--_text-muted);
  }
  :host([mono]) input {
    font: var(--_fs-sm)/1.2 var(--_mono);
  }
`;
