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
    --_accent-ink: var(--accent-ink, #ff8f8f);
    --_on-accent: var(--on-accent, #1a0a0c);
    --_text: var(--text, #f0eded);
    --_text-subtle: var(--text-subtle, #c9c4d4);
    --_text-muted: var(--text-muted, #8f8999);
    --_text-rgb: var(--text-rgb, 240, 237, 237);
    --_err: var(--err, #f14c4c);
    --_err-rgb: var(--err-rgb, 241, 76, 76);
    --_ok: var(--ok, #6ee7b7);
    --_ok-rgb: var(--ok-rgb, 110, 231, 183);
    --_warn: var(--warn, #fcd34d);
    --_warn-rgb: var(--warn-rgb, 252, 211, 77);
    --_info: var(--accent-2, #8b7bff);
    --_info-rgb: var(--accent-2-rgb, 139, 123, 255);
    --_idle: var(--idle, #7a7388);
    --_bg-surface: var(--bg-surface, #121018);
    --_bg-elevated: var(--bg-elevated, #1a1722);
    --_bg-input: var(--bg-input, #1e1c26);
    --_border: var(--border, rgba(255, 255, 255, 0.08));
    --_border-strong: var(--border-strong, rgba(255, 255, 255, 0.16));
    --_border-subtle: var(--border-subtle, rgba(255, 255, 255, 0.05));
    --_border-focus: var(--border-focus, rgba(255, 107, 107, 0.55));
    --_focus-ring: var(--focus-ring, rgba(255, 107, 107, 0.75));
    --_scrim: var(--scrim, rgba(8, 7, 13, 0.72));
    --_sans: var(--sans, Inter, system-ui, sans-serif);
    --_mono: var(--mono, "JetBrains Mono", ui-monospace, monospace);
    --_control-w: var(--nsb-control-width, 280px);
    --_r-xs: var(--radius-xs, 4px);
    --_r-sm: var(--radius-sm, 6px);
    --_r-md: var(--radius-md, 8px);
    --_r-lg: var(--radius-lg, 10px);
    --_r-xl: var(--radius-xl, 12px);
    --_shadow-1: var(--shadow-1, 0 1px 2px rgba(0, 0, 0, 0.35));
    --_shadow-2: var(--shadow-2, 0 12px 30px rgba(0, 0, 0, 0.5));
    --_shadow-3: var(--shadow-3, 0 24px 60px rgba(0, 0, 0, 0.6));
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
    font: 400 11.5px/1.4 var(--_sans);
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
 * labels, 28 px options with an accent-tinted highlight (`.active`), mono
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
    padding: 4px;
    background: var(--_bg-surface);
    border: 1px solid var(--_border);
    border-radius: var(--_r-md);
    box-shadow: var(--_shadow-2);
    color: var(--_text);
    font: 12.5px/1.2 var(--_sans);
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
    font: 600 10.5px/1.4 var(--_sans);
    text-transform: uppercase;
    letter-spacing: 0.07em;
    color: var(--_text-muted);
  }
  .option {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 28px;
    padding: 0 8px;
    border-radius: 5px;
    color: var(--_text-subtle);
    cursor: pointer;
    white-space: nowrap;
  }
  .option.active {
    background: rgba(var(--_accent-rgb), 0.1);
    color: var(--_text);
  }
  .option[aria-disabled="true"] {
    opacity: var(--_disabled);
    cursor: default;
  }
  .meta {
    margin-left: auto;
    padding-left: 16px;
    font: 11px var(--_mono);
    color: var(--_text-muted);
  }
  .kbd {
    padding: 0 5px;
    border: 1px solid var(--_border);
    border-radius: var(--_r-xs);
    font: 11px/16px var(--_mono);
  }
`;

/**
 * The 28 px field surface (text field, combobox): the host at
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
    height: 28px;
    padding: 0 10px;
    min-width: 0;
    border: 1px solid var(--_border);
    border-radius: var(--_r-sm);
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
    box-shadow: 0 0 0 3px rgba(var(--_accent-rgb), 0.14);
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
    font: 12px/1 var(--_sans);
    color: var(--_text);
  }
  input::placeholder {
    color: var(--_text-muted);
  }
  :host([mono]) input {
    font: 11.5px/1 var(--_mono);
  }
`;
