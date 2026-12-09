import { css } from "lit";
import { boxSizing } from "../styles/shared";

/** Styles of `nsb-workspace` (sketch screens 1 / 1b: tabs or grid, kill dialog). */
export const workspaceStyles = css`
  ${boxSizing}
  :host {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    flex: 1;
  }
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
  .btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .btn.danger {
    background: var(--err);
    border-color: var(--err);
    color: #fff;
  }
  .ws {
    flex: 1;
    min-height: 0;
    display: grid;
    /* panes · the splitter (8 px) · the panel (--drawer-w, set from the splitter) */
    grid-template-columns: minmax(0, 1fr) 8px var(--drawer-w, 340px);
  }
  /* The splitter draws the line between the panes and the panel. */
  .ws > nsb-ws-drawer {
    border-left: 0;
    min-width: 0;
  }
  .ws.nodrawer {
    grid-template-columns: 1fr;
  }
  .col {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
  }
  .grid {
    flex: 1;
    display: grid;
    gap: 6px;
    padding: 6px;
    min-height: 0;
  }
  .grid > nsb-pane[hidden] {
    display: none;
  }
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 20;
    display: grid;
    place-items: center;
    background: var(--scrim);
  }
  .dialog {
    width: min(420px, 90vw);
    padding: 16px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elevated);
    color: var(--text);
  }
  .dialog h3 {
    margin: 0 0 8px;
    font-size: 14px;
  }
  .dialog p {
    margin: 0 0 14px;
    font-size: 12.5px;
    color: var(--text-subtle);
  }
  .dialog .row {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
`;
