import { css } from "lit";
import { barIconStyles, iconButtonStyles } from "./icons";

/**
 * The sketch's shared visual language for the drawer tabs and the Volumes
 * view (`desktop/design/sketches/index.html`): `.btn`, `.kv`, `.logs`,
 * `table`, `.rowact`, plus inline notices; icon-only actions are
 * `button.ib` + `barIcon()` (icons.ts).
 */
export const drawerStyles = css`
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    border: 1px solid var(--border);
    background: var(--bg-elevated);
    color: var(--text);
    border-radius: 6px;
    padding: 5px 10px;
    font: 500 12px var(--sans);
    cursor: pointer;
    white-space: nowrap;
  }
  .btn.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: #1a0a0c;
  }
  .btn.ghost {
    background: transparent;
  }
  .btn.danger {
    color: var(--err);
  }
  .btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .mono {
    font: 11.5px var(--mono);
    color: var(--text-subtle);
  }
  .muted {
    color: var(--text-muted);
  }
  h4 {
    margin: 0 0 6px;
    font-size: 11px;
    color: var(--text-muted);
    text-transform: uppercase;
    letter-spacing: 0.06em;
    font-weight: 600;
  }
  .kv {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 3px 10px;
    font-size: 12px;
  }
  .kv span:nth-child(odd) {
    color: var(--text-muted);
  }
  .kv span:nth-child(even) {
    overflow-wrap: anywhere;
  }
  .logs {
    font: 11.5px/1.6 var(--mono);
    background: var(--bg-term);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 8px 10px;
    color: var(--text-subtle);
    white-space: pre;
    overflow: hidden;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 12.5px;
  }
  th {
    text-align: left;
    font-weight: 500;
    color: var(--text-muted);
    font-size: 11.5px;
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
    font: 12.5px var(--sans);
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
    font-size: 12px;
    color: var(--text-muted);
  }
  .bar .r {
    margin-left: auto;
    display: flex;
    gap: 6px;
  }
  .notice {
    padding: 6px 10px;
    border-radius: 6px;
    font-size: 12px;
    background: rgba(241, 76, 76, 0.1);
    color: var(--err);
    overflow-wrap: anywhere;
  }
  .note {
    font-size: 12px;
    color: var(--text-subtle);
    overflow-wrap: anywhere;
  }
  .empty {
    padding: 24px 0;
    text-align: center;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  input.field {
    border: 1px solid var(--border);
    background: var(--bg-input);
    border-radius: 6px;
    padding: 5px 10px;
    color: var(--text);
    font: 12px var(--sans);
    min-width: 0;
    outline: 0;
  }
  input.field:focus {
    border-color: var(--border-focus);
  }
  input.field::placeholder {
    color: var(--text-muted);
  }
  ${barIconStyles}
  ${iconButtonStyles}
`;
