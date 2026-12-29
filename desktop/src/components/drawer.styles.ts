import { css } from "lit";
import { buttonStyles } from "../styles/shared";
import { barIconStyles, iconButtonStyles } from "./icons";

/**
 * What the drawer's tabs and the pages share: `.btn`, `.kv`, `.logs`,
 * `table`, `.rowact`, plus inline notices; icon-only actions are
 * `button.ib` + `barIcon()` (icons.ts).
 */
export const drawerStyles = css`
${buttonStyles}
  .mono {
    font: var(--fs-xs) var(--mono);
    color: var(--text-subtle);
  }
  .muted {
    color: var(--text-muted);
  }
  h4 {
    margin: 0 0 6px;
    font-size: var(--fs-md);
    color: var(--text);
    font-weight: 600;
  }
  .kv {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 3px 10px;
    font-size: var(--fs-sm);
  }
  .kv span:nth-child(odd) {
    color: var(--text-muted);
  }
  .kv span:nth-child(even) {
    overflow-wrap: anywhere;
  }
  .logs {
    font: var(--fs-xs)/1.6 var(--mono);
    background: var(--bg-term);
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    padding: 8px 10px;
    color: var(--text-subtle);
    white-space: pre;
    overflow: hidden;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-sm);
  }
  th {
    text-align: left;
    font-weight: 500;
    color: var(--text-muted);
    font-size: var(--fs-xs);
    padding: 7px 12px;
    border-bottom: 1px solid var(--border);
  }
  td {
    padding: 9px 12px;
    border-bottom: 1px solid var(--border-subtle);
    white-space: nowrap;
  }
  /* Row actions: 28 px icon buttons; the negative margin keeps the row height. */
  .rowact {
    color: var(--text-muted);
    display: flex;
    align-items: center;
    margin: -5px 0;
    gap: 12px;
    justify-content: flex-end;
  }
  .rowact button {
    border: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: var(--fs-sm) var(--sans);
    cursor: pointer;
  }
  .rowact button:hover:enabled {
    color: var(--text);
  }
  .rowact button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-sm);
    color: var(--text-muted);
  }
  .bar .r {
    margin-left: auto;
    display: flex;
    gap: 6px;
  }
  .notice {
    padding: 10px 14px;
    border: 1px solid rgba(var(--err-rgb), 0.45);
    border-radius: var(--radius-md);
    font-size: var(--fs-sm);
    background: rgba(var(--err-rgb), 0.1);
    color: var(--err);
    overflow-wrap: anywhere;
  }
  .note {
    font-size: var(--fs-sm);
    color: var(--text-subtle);
    overflow-wrap: anywhere;
  }
  .empty {
    padding: 24px 0;
    text-align: center;
    color: var(--text-muted);
    font-size: var(--fs-sm);
  }
  ${barIconStyles}
  ${iconButtonStyles}
`;
