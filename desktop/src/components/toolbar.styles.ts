import { css } from "lit";

/**
 * The menus' shared pieces: `.kbd`, and the popover `.menu` with its `.q`
 * filter row, `.it` rows (`.on` selected, `.act` keyboard-active), `.d`
 * right-hand detail and `.gl` group label. `.backdrop` catches outside
 * clicks.
 */
export const toolbarStyles = css`
  .kbd {
    font: var(--fs-micro) var(--mono);
    padding: 0 5px;
    border: 1px solid var(--border);
    border-radius: var(--radius-xs);
    color: var(--text-muted);
  }
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 1;
  }
  .menu {
    position: absolute;
    top: calc(100% + 6px);
    z-index: 2;
    width: 300px;
    padding: 6px;
    background: var(--bg-app);
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-2);
    color: var(--text);
    font: var(--fs-md)/1.45 var(--sans);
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
    font: var(--fs-md)/1.45 var(--sans);
  }
  .menu .it {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-height: 38px;
    padding: 6px 10px;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text);
    font: var(--fs-sm)/1.45 var(--sans);
    text-align: left;
    cursor: pointer;
    white-space: nowrap;
  }
  .menu .it:hover,
  .menu .it.act,
  .menu .it:focus-visible {
    background: rgba(var(--text-rgb), 0.07);
    outline: 0;
  }
  .menu .it.on {
    background: var(--wash);
  }
  .menu .it .n {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .menu .it .d {
    margin-left: auto;
    color: var(--text-muted);
    font-size: var(--fs-xs);
  }
  .menu .it.sepd {
    border-top: 1px solid var(--border-subtle);
    margin-top: 4px;
  }
  .menu .gl {
    font-size: var(--fs-xs);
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
