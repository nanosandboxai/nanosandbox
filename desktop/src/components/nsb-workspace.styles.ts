import { css } from "lit";
import { boxSizing } from "../styles/shared";

/** Styles of `nsb-workspace` (sketch screen 1: grid, footer input, kill dialog). */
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
    grid-template-columns: 1fr 240px;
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
  .out {
    margin: 0 6px 6px;
    max-height: 40%;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-surface);
    position: relative;
  }
  .out pre {
    margin: 0;
    padding: 8px 30px 8px 10px;
    font: 11.5px/1.45 var(--mono);
    color: var(--text-subtle);
    white-space: pre-wrap;
  }
  .out.error pre {
    color: var(--err);
  }
  .out button {
    position: absolute;
    top: 4px;
    right: 6px;
    border: 0;
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
  }
  .input {
    margin: 0 6px 6px;
    display: flex;
    align-items: center;
    gap: 8px;
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 7px 10px;
    background: var(--bg-input);
    color: var(--text-muted);
    font: 12px var(--mono);
  }
  .input .kbd {
    font: 11px var(--mono);
    padding: 0 5px;
    border: 1px solid var(--border);
    border-radius: 4px;
    color: var(--text-muted);
  }
  .input .t {
    color: var(--accent);
  }
  .input input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    caret-color: var(--text);
  }
  .input input::placeholder {
    color: var(--text-muted);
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
