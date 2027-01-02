import { css } from "lit";

/**
 * The Changes screen of the sandbox panel (sketch 3i), on `wsDrawerStyles`: of this
 * computer's sandboxes (`nsb-branch-changes`) and of a place's (`nsb-place-changes`).
 */
export const changesStyles = css`
  :host {
    border-left: 0;
    flex: 1;
  }
  .head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 8px 10px 8px 6px;
    border-bottom: 1px solid var(--border-subtle);
  }
  .head h3 {
    margin: 0;
    font-size: var(--fs-md);
    font-weight: 600;
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sum {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px 4px;
    font-size: var(--fs-sm);
    color: var(--text-muted);
  }
  .sum .l {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .sum .add,
  .row .add {
    color: var(--ok);
  }
  .sum .del,
  .row .del {
    color: var(--err);
  }
  .sum .tot {
    font: var(--fs-xs) var(--mono);
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 6px 12px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  /* A file's row (sketch 3i); moved here from ws-drawer.styles.ts with the panel's file list. */
  button.file {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    margin: 0;
    padding: 6px;
    border: 0;
    border-top: 1px solid var(--border-subtle);
    border-radius: 0;
    background: transparent;
    color: var(--text-subtle);
    font: var(--fs-sm) var(--sans);
    text-align: left;
    cursor: pointer;
    min-width: 0;
  }
  button.file:first-child {
    border-top: 0;
  }
  button.file:hover {
    background: rgba(var(--accent-rgb), 0.05);
  }
  button.file.on {
    background: rgba(var(--accent-rgb), 0.1);
    border-radius: var(--radius-sm);
    border-top-color: transparent;
    color: var(--text);
  }
  button.file.on + button.file {
    border-top-color: transparent;
  }
  button.file:focus-visible {
    outline: 1px solid var(--border-focus);
    outline-offset: -1px;
    border-radius: var(--radius-sm);
  }
  .row {
    display: flex;
    align-items: center;
    min-width: 0;
    border-top: 1px solid var(--border-subtle);
  }
  .row:first-child {
    border-top: 0;
  }
  .row button.file {
    border-top: 0;
    flex: 1;
  }
  .row .ra {
    display: none;
    flex: none;
    align-items: center;
  }
  .row:hover .ra,
  .row:focus-within .ra,
  .row.on .ra {
    display: inline-flex;
  }
  .when {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-muted);
    white-space: nowrap;
  }
  .viewing {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-sm);
    color: var(--text-muted);
  }
`;
