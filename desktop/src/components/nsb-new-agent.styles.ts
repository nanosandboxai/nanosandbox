import { css } from "lit";
import { boxSizing, buttonStyles } from "../styles/shared";
import { barIconStyles } from "./icons";

/** The New sandbox sheet's styles (sketch screen 3 `#new`). */
export const newAgentStyles = css`
  ${boxSizing}
  ${buttonStyles}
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
    width: 680px;
    max-width: calc(100vw - 32px);
    max-height: max(calc(100% - 24px), 520px);
    background: var(--bg-surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-xl);
    box-shadow: var(--shadow-3);
    overflow: hidden;
    color: var(--text);
    font: var(--fs-md)/1.45 var(--sans);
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
    padding: 18px 16px 12px 24px;
    gap: 10px;
    display: flex;
    align-items: center;
  }
  h3 {
    margin: 0;
    font-size: var(--fs-xl);
    font-weight: 600;
    letter-spacing: -0.03em;
  }
  header nsb-icon-button {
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
    font: 500 var(--fs-sm) var(--sans);
    cursor: pointer;
    padding: 4px 6px;
  }
  header .more:hover {
    color: var(--text);
  }
  header .more + nsb-icon-button {
    margin-left: 0;
  }
  /* The form's titled groups, top to bottom: Agent, Project, Run, Resources, Credentials, Secrets & variables. */
  .grp {
    padding: 18px 24px 8px;
    border-top: 1px solid var(--border);
  }
  .grp:first-child {
    padding-top: 0;
    border-top: 0;
  }
  .grp:last-child {
    padding-bottom: 8px;
  }
  .grp > h4 {
    margin: 0 0 12px;
    font-size: var(--fs-md);
    font-weight: 600;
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
    font-size: var(--fs-sm);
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
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    gap: 4px 9px;
    min-width: 0;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-md);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .ag:hover {
    border-color: var(--border-strong);
  }
  .ag.on {
    border-color: var(--accent);
    background: var(--wash);
  }
  .ag:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .ag nsb-agent-icon {
    --agent-icon: 26px;
  }
  .ag b,
  .ag span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ag b {
    font-size: var(--fs-md);
    font-weight: 600;
  }
  .ag span {
    grid-column: 1 / -1;
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  .form {
    display: grid;
    grid-template-columns: 120px minmax(0, 1fr);
    gap: 10px 14px;
    padding: 0 0 8px;
    align-items: center;
    font-size: var(--fs-sm);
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
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  /* Who uses the project's home, with Open at the right end of the line. */
  .form > .home-used {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin-top: 0;
    color: var(--warn);
  }
  .home-used nsb-button {
    flex: none;
  }
  .grp > .help {
    margin: 0 0 8px;
    font-size: var(--fs-xs);
    color: var(--text-muted);
  }
  .muted {
    color: var(--text-muted);
  }
  .info {
    margin-left: 6px;
    white-space: nowrap;
    color: var(--text-muted);
    font: var(--fs-xs) var(--sans);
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
    font: var(--fs-xs) var(--sans);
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
  .creds.missing {
    padding: 6px 6px 6px 10px;
    border-radius: var(--radius-sm);
    background: rgba(var(--err-rgb), 0.1);
  }
  /* The message takes the room left of Open Provider keys (wrapping there), so the button stays on its line, centred on it, at the right end. */
  .creds.missing .needs {
    flex: 1 1 0;
    min-width: 0;
    color: var(--err);
    font-size: var(--fs-sm);
    overflow-wrap: anywhere;
  }
  .cmdline {
    flex: none;
    margin: 12px 24px 0;
    padding: 10px 14px;
    border: 1px dashed var(--border);
    border-radius: var(--radius-sm);
    font: var(--fs-xs)/1.45 var(--mono);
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
    margin: 10px 24px 0;
    color: var(--err);
    font-size: var(--fs-sm);
    white-space: pre-wrap;
  }
  .error p {
    margin: 0;
  }
  footer {
    flex: none;
    display: flex;
    gap: 10px;
    justify-content: flex-end;
    padding: 16px 24px;
    border-top: 1px solid var(--border);
    margin-top: 14px;
  }
`;
