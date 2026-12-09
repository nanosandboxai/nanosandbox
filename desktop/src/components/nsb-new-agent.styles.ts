import { css } from "lit";
import { boxSizing } from "../styles/shared";
import { barIconStyles } from "./icons";

/** The New sandbox sheet's styles (sketch screen 3 `#new`). */
export const newAgentStyles = css`
  ${boxSizing}
  ${barIconStyles}
  :host {
    display: block;
    width: 640px;
    max-width: calc(100vw - 32px);
    background: var(--bg-surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    box-shadow: 0 24px 60px rgba(0, 0, 0, 0.6);
    overflow: hidden;
    color: var(--text);
    font: 13px/1.45 var(--sans);
  }
  header {
    padding: 16px 18px 6px;
    display: flex;
    align-items: center;
  }
  h3 {
    margin: 0;
    font-size: 15px;
    font-weight: 600;
  }
  .kbd {
    font: 11px var(--mono);
    padding: 0 5px;
    border: 1px solid var(--border);
    border-radius: 4px;
    color: var(--text-muted);
  }
  header .kbd {
    margin-left: auto;
  }
  .stepper {
    display: flex;
    gap: 6px;
    padding: 4px 18px 12px;
    font-size: 11.5px;
    color: var(--text-muted);
  }
  .stepper span {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
  }
  .stepper .on {
    color: var(--text);
    border-color: var(--border-focus);
  }
  .stepper .done {
    color: var(--ok);
  }
  .stepper button {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-left: auto;
    border: 0;
    background: transparent;
    color: var(--text-muted);
    font: inherit;
    cursor: pointer;
    padding: 2px 0;
  }
  .agents {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 8px;
    padding: 0 18px;
  }
  .ag {
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 10px;
    background: var(--bg-elevated);
    text-align: left;
    color: var(--text);
    font: inherit;
    cursor: pointer;
    min-width: 0;
  }
  .ag.on {
    border-color: var(--border-focus);
    background: rgba(var(--accent-rgb), 0.07);
  }
  .ag b {
    display: block;
    font-size: 13px;
    font-weight: 600;
  }
  .ag span {
    display: block;
    line-height: 18.85px;
    font-size: 11px;
    color: var(--text-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .form {
    display: grid;
    grid-template-columns: 120px 1fr;
    gap: 10px 14px;
    padding: 16px 18px;
    align-items: center;
    font-size: 12.5px;
  }
  .form > label {
    color: var(--text-muted);
  }
  .field {
    display: flex;
    align-items: center;
    gap: 4px;
    border: 1px solid var(--border);
    background: var(--bg-input);
    border-radius: 6px;
    padding: 5px 10px;
    color: var(--text-muted);
    font-size: 12px;
    min-width: 0;
  }
  .field:focus-within {
    border-color: var(--border-focus);
  }
  .field input,
  .field select,
  .field textarea {
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    field-sizing: content;
  }
  .field select {
    appearance: none;
    -webkit-appearance: none;
    cursor: pointer;
  }
  .field input::placeholder,
  .field textarea::placeholder {
    color: var(--text-muted);
    opacity: 1;
  }
  .field input[type="number"]::-webkit-inner-spin-button,
  .field input::-webkit-calendar-picker-indicator {
    display: none !important;
  }
  .field .grow {
    flex: 1;
  }
  .field textarea {
    flex: 1;
    resize: vertical;
    min-height: 3em;
  }
  .muted {
    color: var(--text-muted);
  }
  .info {
    margin-left: 6px;
    white-space: nowrap;
  }
  /* Fills the field column like every other control of the form (one width,
     one left and right edge); the options share it equally. */
  .seg {
    display: flex;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  .seg button {
    flex: 1 1 0;
    padding: 4px 10px;
    font: 12px/1.45 var(--sans);
    color: var(--text-muted);
    background: transparent;
    border: 0;
    cursor: pointer;
  }
  .seg button.on {
    background: var(--bg-elevated);
    color: var(--text);
  }
  .res {
    display: flex;
    gap: 8px;
  }
  .res .field {
    flex: 1;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font: 10.5px var(--mono);
    padding: 0 6px;
    border-radius: 4px;
    border: 1px solid var(--border);
    color: var(--text-subtle);
    background: transparent;
    line-height: 1.45;
  }
  button.chip {
    cursor: pointer;
  }
  .chip.add {
    color: var(--text-muted);
  }
  .chip input {
    width: 16ch;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
  }
  .cmdline {
    margin: 0 18px;
    padding: 8px 10px;
    border: 1px dashed var(--border);
    border-radius: 6px;
    font: 11.5px/1.45 var(--mono);
    color: var(--text-muted);
    overflow-wrap: break-word;
  }
  .cmdline code {
    font: inherit;
  }
  /* Wrap between tokens only, never inside one such as --use-env. */
  .cmdline .tok {
    white-space: nowrap;
  }
  /* Floats on the command's last line, like the sketch. */
  .cmdline.note {
    font-family: var(--sans);
  }
  .cmdline button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .cmdline button {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    float: right;
    margin-left: 10px;
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    cursor: pointer;
    padding: 0;
    white-space: nowrap;
  }
  .error {
    margin: 10px 18px 0;
    color: var(--err);
    font-size: 12px;
    white-space: pre-wrap;
  }
  footer {
    display: flex;
    gap: 8px;
    justify-content: flex-end;
    padding: 14px 18px;
    border-top: 1px solid var(--border-subtle);
    margin-top: 14px;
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
    white-space: nowrap;
    cursor: pointer;
  }
  .btn.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: #1a0a0c;
  }
  .btn.ghost {
    background: transparent;
  }
  .btn:disabled {
    opacity: 0.6;
    cursor: default;
  }
`;
