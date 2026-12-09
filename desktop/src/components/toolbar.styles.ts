import { css } from "lit";

/**
 * The toolbar's shared pieces (Variant A of design/sketches/toolbar-variants.html):
 * `.btn` / `.btn.primary` / `.btn.icon`, `.kbd`, and the popover `.menu` with
 * its `.q` filter row, `.it` rows (`.on` selected, `.act` keyboard-active),
 * `.d` right-hand detail and `.gl` group label. `.backdrop` catches outside
 * clicks.
 */
export const toolbarStyles = css`
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    border: 1px solid var(--border);
    background: var(--bg-elevated);
    color: var(--text);
    border-radius: 7px;
    padding: 5px 10px;
    font: 500 12px/1.45 var(--sans);
    white-space: nowrap;
    cursor: pointer;
  }
  .btn.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: #1a0a0c;
  }
  .btn.icon {
    padding: 5px 7px;
  }
  .btn:focus-visible {
    outline: 1px solid var(--border-focus);
    outline-offset: 1px;
  }
  .kbd {
    font: 10.5px var(--mono);
    padding: 0 5px;
    border: 1px solid var(--border);
    border-radius: 4px;
    color: var(--text-muted);
  }
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 1;
  }
  .menu {
    position: absolute;
    top: 36px;
    z-index: 2;
    width: 300px;
    padding: 6px;
    background: var(--bg-surface);
    border: 1px solid var(--border);
    border-radius: 10px;
    box-shadow: 0 18px 40px rgba(0, 0, 0, 0.6);
    color: var(--text);
    font: 13px/1.45 var(--sans);
    text-align: left;
  }
  .menu .q {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 6px 8px;
    border-bottom: 1px solid var(--border-subtle);
    color: var(--text-muted);
    margin-bottom: 4px;
  }
  /* The kit search field as the menu's bare filter line (Variant A). */
  .menu .q nsb-text-field {
    flex: 1;
    width: auto;
    min-width: 0;
  }
  .menu .q nsb-text-field::part(field) {
    height: auto;
    padding: 0;
    gap: 8px;
    border: 0;
    background: transparent;
    box-shadow: none;
  }
  .menu .q nsb-text-field::part(input) {
    font: 13px/1.45 var(--sans);
  }
  .menu .it {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 6px 8px;
    border: 0;
    border-radius: 6px;
    background: transparent;
    color: var(--text);
    font: 12.5px/1.45 var(--sans);
    text-align: left;
    cursor: pointer;
    white-space: nowrap;
  }
  .menu .it:hover,
  .menu .it.act,
  .menu .it:focus-visible {
    background: var(--bg-elevated);
    outline: 0;
  }
  .menu .it.on {
    background: rgba(var(--accent-rgb), 0.1);
  }
  .menu .it .n {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .menu .it .d {
    margin-left: auto;
    color: var(--text-muted);
    font-size: 11px;
  }
  .menu .it.sepd {
    border-top: 1px solid var(--border-subtle);
    margin-top: 4px;
  }
  .menu .gl {
    font-size: 10.5px;
    text-transform: uppercase;
    letter-spacing: 0.07em;
    color: var(--text-muted);
    padding: 6px 8px 2px;
  }
`;

/**
 * The row index a menu key moves to among `n` rows (wrapping): ↓ / Tab
 * next, ↑ / ⇧Tab previous, Home / End; null for any other key. Tab stays
 * inside the menu (its focus trap).
 */
export function navIndex(key: string, shift: boolean, index: number, n: number): number | null {
  if (n <= 0) return null;
  if (key === "ArrowDown" || (key === "Tab" && !shift)) return index < 0 ? 0 : (index + 1) % n;
  if (key === "ArrowUp" || (key === "Tab" && shift)) return index <= 0 ? n - 1 : index - 1;
  if (key === "Home") return 0;
  if (key === "End") return n - 1;
  return null;
}
