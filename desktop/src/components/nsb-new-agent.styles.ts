import { css } from "lit";
import { boxSizing, buttonStyles } from "../styles/shared";
import { barIconStyles, whereIconStyles } from "./icons";

/** The New sandbox sheet's styles (sketch screen 3 `#new`). */
export const newAgentStyles = css`
  ${boxSizing}
  ${buttonStyles}
  ${barIconStyles}
  ${whereIconStyles}
  /*
   * At most the scrim's height (less a margin): the fields scroll inside, the
   * header, errors and buttons stay in view. Never shorter than
   * 520 px, the header + two capped errors + buttons + the
   * fields' 160 px floor: on a shorter window the scrim scrolls instead, so
   * nothing is clipped.
   */
  :host {
    display: flex;
    flex-direction: column;
    width: 720px;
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
  /* The form's groups, one below the other as in the web app: a label above each field, no lines between them. */
  .grp {
    padding: 11px 24px;
  }
  .grp:first-child {
    padding-top: 0;
  }
  .grp > h4 {
    margin: 0 0 8px;
    font-size: var(--fs-md);
    font-weight: 500;
  }
  .agents {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
  }
  .ag {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    gap: 8px;
    min-width: 0;
    min-height: 44px;
    padding: 7px 12px;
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
  .ag .box {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    color: var(--text-muted);
  }
  .ag nsb-agent-icon {
    --agent-icon: 26px;
  }
  .ag b {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-md);
    font-weight: 400;
  }
  .form {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 8px;
    font-size: var(--fs-sm);
  }
  .form[hidden] {
    display: none;
  }
  .form > label {
    font-size: var(--fs-md);
    font-weight: 500;
  }
  .form > :not(label) + label {
    margin-top: 14px;
  }
  /* A hand-rolled form grid: every kit control fills the field column (one
     width, one left and right edge), in every group. */
  .form > nsb-combobox,
  .form > nsb-text-field,
  .form > nsb-segmented,
  .form > nsb-select {
    width: 100%;
  }
  .form > nsb-launch-volumes {
    margin-top: 14px;
  }
  .form > .at {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .form > .help {
    margin: 0;
    font-size: var(--fs-sm);
    color: var(--text-muted);
  }
  .form > .help.err {
    color: var(--err);
  }
  .form > .help.note {
    color: var(--warn);
  }
  .grp > .help {
    margin: 0 0 8px;
    font-size: var(--fs-sm);
    color: var(--text-muted);
  }
  /* Own time: hours and minutes beside each other. */
  .time {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .ev {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
  }
  .time nsb-text-field {
    width: 144px;
  }
  .help .more {
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    text-decoration: underline;
    cursor: pointer;
  }
  .ev nsb-text-field {
    width: 100%;
    min-width: 0;
  }
  .ev {
    margin-bottom: 8px;
  }
  .grp > .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .grp > .file {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 8px 0 0;
    overflow-wrap: anywhere;
  }
  .file code {
    font-family: var(--mono);
  }
  .links {
    display: flex;
    flex: none;
    flex-wrap: wrap;
    gap: 8px;
    margin: 10px 24px 0;
  }
  /* What is being done, above the buttons. */
  .doing {
    flex: none;
    margin: 12px 24px 0;
    color: var(--text-muted);
    font-size: var(--fs-sm);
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
  footer small {
    align-self: center;
    margin-right: auto;
    color: var(--text-muted);
    font-size: var(--fs-sm);
  }
  footer small.err {
    color: var(--err);
  }
`;
