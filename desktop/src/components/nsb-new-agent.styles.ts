import { css } from "lit";
import { boxSizing } from "../styles/shared";
import { barIconStyles } from "./icons";

/** The New sandbox sheet's styles (sketch screen 3 `#new`). */
export const newAgentStyles = css`
  ${boxSizing}
  ${barIconStyles}
  /*
   * At most the scrim's height (less a margin): the fields scroll inside, the
   * header, /add line, errors and buttons stay in view. Never shorter than
   * 520 px, the header + /add line + two capped errors + buttons + the
   * fields' 160 px floor: on a shorter window the scrim scrolls instead, so
   * nothing is clipped.
   */
  :host {
    display: flex;
    flex-direction: column;
    width: 640px;
    max-width: calc(100vw - 32px);
    max-height: max(calc(100% - 24px), 520px);
    background: var(--bg-surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    box-shadow: 0 24px 60px rgba(0, 0, 0, 0.6);
    overflow: hidden;
    color: var(--text);
    font: 13px/1.45 var(--sans);
  }
  [role="dialog"] {
    display: flex;
    flex-direction: column;
    flex: 1 1 auto;
    min-height: 0;
  }
  /* The scrolling fields: a floor so they never collapse; 4 px above and 8 px below (the form) keep a kit focus ring (2 px + 2 px offset) inside the scroller. */
  .body {
    flex: 1 1 auto;
    min-height: 160px;
    padding-top: 4px;
    overflow: auto;
    scroll-padding-block: 8px;
  }
  header {
    flex: none;
    padding: 16px 18px 8px;
    gap: 10px;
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
  /* "All agents (N)" / "Fewer agents": only when the catalog has more than four. */
  header .more {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-left: auto;
    border: 0;
    background: transparent;
    color: var(--text-muted);
    font: 11.5px var(--sans);
    cursor: pointer;
    padding: 2px 0;
  }
  header .more + .kbd {
    margin-left: 0;
  }
  /* The form's titled groups, top to bottom: Agent, Project, Run, Resources, Credentials, Secrets & variables. */
  .grp {
    padding: 12px 18px 4px;
    border-top: 1px solid var(--border-subtle);
  }
  .grp:first-child {
    padding-top: 0;
    border-top: 0;
  }
  .grp:last-child {
    padding-bottom: 8px;
  }
  .grp > h4 {
    margin: 0 0 8px;
    font-size: 12px;
    font-weight: 600;
    color: var(--text-subtle);
  }
  .grp > .creds,
  .grp > nsb-entry-picker {
    margin-bottom: 8px;
  }
  /* Resources while closed: the one-line summary and Edit at its right end. */
  .rsum {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding-bottom: 8px;
    font-size: 12.5px;
    color: var(--text-subtle);
  }
  .rsum nsb-button {
    flex: none;
  }
  .agents {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 8px;
    margin-bottom: 10px;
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
    grid-template-columns: 120px minmax(0, 1fr);
    gap: 10px 14px;
    padding: 0 0 8px;
    align-items: center;
    font-size: 12.5px;
  }
  .form[hidden] {
    display: none;
  }
  .form > label {
    color: var(--text-muted);
  }
  /* A hand-rolled form grid: every kit control fills the field column (one
     width, one left and right edge), in every group. */
  .form > nsb-combobox,
  .form > nsb-text-field,
  .form > nsb-segmented,
  .form > nsb-select,
  .form > nsb-tooltip > nsb-segmented {
    width: 100%;
  }
  /* Project: the field takes the column, Choose folder sits at its right end. */
  .form > .pick {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    min-width: 0;
  }
  .pick nsb-combobox {
    flex: 1 1 auto;
    min-width: 0;
  }
  .pick nsb-button {
    flex: none;
  }
  .form > nsb-tooltip {
    display: flex;
    width: 100%;
  }
  .form > .help {
    grid-column: 2;
    margin: -4px 0 0;
    font-size: 11.5px;
    color: var(--text-muted);
  }
  .grp > .help {
    margin: 0 0 8px;
    font-size: 11.5px;
    color: var(--text-muted);
  }
  .muted {
    color: var(--text-muted);
  }
  .info {
    margin-left: 6px;
    white-space: nowrap;
    color: var(--text-muted);
    font: 11.5px var(--sans);
  }
  /* Timeout: the number and its unit share the field column. */
  .form > .unit {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    min-width: 0;
  }
  .unit nsb-text-field {
    flex: 1 1 auto;
    width: auto;
    min-width: 0;
  }
  .unit nsb-select {
    flex: none;
    width: 120px;
  }
  /* What the /add line leaves out: a line under the command, Copy still works. */
  .cmdline .left-out {
    clear: both;
    margin: 4px 0 0;
    font: 11.5px var(--sans);
    color: var(--text-muted);
  }
  /* The launch Keychain import still runs (status text, not an action). */
  .importing {
    margin: 0 0 6px;
    font-size: 12px;
    color: var(--text-muted);
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  nsb-chip .i {
    width: 10px;
    height: 10px;
  }
  /* Credentials: one line of status for the chosen agent. */
  .creds {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .creds .importing {
    flex-basis: 100%;
  }
  .creds.missing {
    padding: 6px 6px 6px 10px;
    border-radius: 6px;
    background: rgba(var(--err-rgb), 0.1);
  }
  .creds.missing .needs {
    flex: 1 1 auto;
    min-width: 0;
    color: var(--err);
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  /* The picker's third group (slotted into nsb-entry-picker): --use-env names. */
  .group.use-env {
    margin-top: 8px;
  }
  .group.use-env h4 {
    margin: 0;
    min-height: 26px;
    display: flex;
    align-items: center;
    font-size: 12px;
    font-weight: 600;
    color: var(--text-subtle);
  }
  .group.use-env .help {
    margin: 0 0 6px;
    font-size: 11.5px;
    color: var(--text-muted);
  }
  .group.use-env .add {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    min-width: 0;
  }
  .group.use-env .add nsb-combobox {
    flex: 1 1 auto;
    width: auto;
    min-width: 0;
  }
  .group.use-env .chips {
    margin-top: 6px;
  }
  .ue {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .cmdline {
    flex: none;
    margin: 12px 18px 0;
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
  /* A long error scrolls in its own box (at most ~4 lines), so it never pushes the buttons away. */
  .error {
    flex: none;
    max-height: 72px;
    overflow: auto;
    margin: 10px 18px 0;
    color: var(--err);
    font-size: 12px;
    white-space: pre-wrap;
  }
  .error p {
    margin: 0;
  }
  footer {
    flex: none;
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
