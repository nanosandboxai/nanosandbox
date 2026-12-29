import { css } from "lit";

/**
 * The sketch's global `*{box-sizing:border-box}`. Document styles do not
 * reach into shadow roots, so every component adopts this first. Also the
 * weight of a plain `<b>`: 600, the heaviest weight the design uses (the
 * browser's 700 has no face, so each OS draws a wider fake bold of its own;
 * a component's own `b` rule still wins).
 */
export const boxSizing = css`
  *,
  *::before,
  *::after {
    box-sizing: border-box;
  }
  b,
  strong {
    font-weight: 600;
  }
`;

/**
 * The pill button for a component that draws its own `<button class="btn">`
 * (the same look as the kit's `nsb-button`): `.primary`, `.danger`, `.sm`
 * and the square `.icon`.
 */
export const buttonStyles = css`
  .btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    min-height: var(--control-h);
    padding: 0 18px;
    border: 1px solid var(--border);
    border-radius: var(--radius-full);
    background: var(--bg-surface);
    color: var(--text);
    font: 600 var(--fs-md)/1.2 var(--sans);
    white-space: nowrap;
    cursor: pointer;
  }
  .btn:hover:enabled {
    border-color: var(--border-strong);
  }
  .btn.primary {
    border-color: var(--accent);
    background: var(--accent);
    color: var(--on-accent);
  }
  .btn.danger {
    border-color: rgba(var(--err-rgb), 0.5);
    background: transparent;
    color: var(--err);
  }
  .btn.sm {
    min-height: var(--control-h-sm);
    padding: 0 14px;
    font-size: var(--fs-sm);
  }
  .btn.icon {
    width: var(--control-h);
    padding: 0;
    border-radius: var(--radius-md);
  }
  .btn.icon.on,
  .btn.icon[aria-pressed="true"] {
    border-color: var(--accent);
    background: var(--wash);
  }
  .btn:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .btn:disabled {
    opacity: 0.45;
    cursor: default;
  }
`;

/**
 * A page of the app: `.pagehead` is its title line (h2, `.sub` what it
 * holds, then `.r` with the actions at the right end), `.filters` the line
 * under it, `.panel` the rounded card with its table (`.tablewrap` scrolls,
 * the pager stays below it) and `.blank` what an empty page says.
 */
export const pageStyles = css`
  .pagehead {
    flex: none;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
    min-height: 44px;
    padding: 0 4px;
  }
  .pagehead h2 {
    margin: 0;
    font: 600 var(--fs-title)/1.2 var(--sans);
    letter-spacing: -0.04em;
    color: var(--text);
    white-space: nowrap;
  }
  .pagehead .sub {
    margin-left: 4px;
    color: var(--text-muted);
    font-size: var(--fs-md);
  }
  .pagehead .r {
    margin-left: auto;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
  }
  .filters {
    flex: none;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
  }
  .panel {
    flex: 0 1 auto;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-surface);
    overflow: hidden;
  }
  /* Nothing read yet. */
  .panel:not(:has(table, .blank, .skel)) {
    display: none;
  }
  .panel .tablewrap {
    flex: 0 1 auto;
    min-height: 0;
    min-width: 0;
    overflow: auto;
    scrollbar-width: thin;
  }
  .panel table {
    width: 100%;
    table-layout: fixed;
    border-collapse: collapse;
    font-size: var(--fs-md);
  }
  .panel th {
    padding: 12px 10px;
    border-bottom: 1px solid var(--border);
    color: var(--text-muted);
    font-size: var(--fs-sm);
    font-weight: 500;
    text-align: left;
    white-space: nowrap;
  }
  .panel td {
    height: 53px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  /* The tick boxes' column. */
  .panel colgroup.pick col:first-child {
    width: 50px !important;
  }
  .panel tbody tr:last-child td {
    border-bottom: 0;
  }
  .panel :is(td, th):first-child {
    padding-left: 22px;
  }
  .panel :is(td, th):last-child {
    padding-right: 14px;
  }
  .panel tbody tr:hover td {
    background: rgba(var(--text-rgb), 0.04);
  }
  .panel tbody tr.picked td,
  .panel tbody tr.sel td {
    background: var(--wash);
  }
  .panel .rowact {
    margin: 0;
    gap: 2px;
  }
  .blank {
    display: grid;
    justify-items: center;
    gap: 6px;
    padding: 56px 24px 60px;
    text-align: center;
    color: var(--text-muted);
    font-size: var(--fs-md);
  }
  .blank nsb-agent-icon {
    --agent-icon: 76px;
    margin-bottom: 14px;
  }
  .blank h3 {
    margin: 0;
    color: var(--text);
    font-size: var(--fs-xl);
    font-weight: 600;
    letter-spacing: -0.03em;
  }
  .blank p {
    margin: 0 0 14px;
    max-width: 460px;
    line-height: 1.5;
  }
  .blank .acts {
    display: inline-flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 10px;
  }
`;
