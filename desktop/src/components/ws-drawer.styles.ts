import { css } from "lit";
import { boxSizing } from "../styles/shared";
import { barIconStyles } from "./icons";

/**
 * The sandbox panel (`nsb-ws-drawer`), variant C of
 * `desktop/design/sketches/panel-variants.html` (sections: index.html
 * 3f–3h): `.summary` card, the folding sections (Skills, MCP servers,
 * Changed files with `.file` rows and `.diffprev`), the `.changes` bar and
 * the fixed actions `.bar`.
 */
export const wsDrawerStyles = css`
  ${boxSizing}
  ${barIconStyles}
  :host {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    overflow: hidden;
    border-left: 1px solid var(--border-subtle);
    background: var(--bg-surface);
  }
  .note {
    margin: 0;
    font-size: 12px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .empty {
    padding: 16px;
  }
  .muted {
    color: var(--text-muted);
  }
  .mono {
    font-family: var(--mono);
  }

  /* ── summary card ── */
  .summary {
    margin: 12px 12px 0;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elevated);
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .name {
    font-size: 14px;
    font-weight: 600;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }
  .line nsb-chip {
    flex: none;
    max-width: 45%;
    overflow: hidden;
  }
  .up {
    margin-left: auto;
    font-size: 11.5px;
    color: var(--text-muted);
    white-space: nowrap;
  }
  .where {
    font-size: 12px;
    color: var(--text-muted);
    flex-wrap: wrap;
    row-gap: 4px;
  }
  .where nsb-chip {
    max-width: 100%;
  }
  .where .proj {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 100%;
  }
  .meters {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
    font-size: 11.5px;
    color: var(--text-muted);
  }
  .meters > div {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* The sketch's meters: the second accent (the accent stays for actions). */
  .meters nsb-progress {
    color: var(--accent-2);
  }
  /* ── sections: Skills, MCP servers, Changed files (each folds) ── */
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .files {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .sessions,
  .skills,
  .mcp {
    flex: none;
  }
  .list {
    display: flex;
    flex-direction: column;
  }
  /* An output's row (sketch 3r): icon, name, the folder muted only where names collide. */
  button.outf {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    margin: 0;
    padding: 5px 0;
    border: 0;
    border-top: 1px solid var(--border-subtle);
    background: transparent;
    color: var(--text);
    font: 12px var(--sans);
    text-align: left;
    cursor: pointer;
    min-width: 0;
  }
  button.outf:first-child {
    border-top: 0;
  }
  button.outf:hover {
    background: rgba(var(--accent-rgb), 0.05);
  }
  button.outf.on {
    background: var(--bg-elevated);
    border-radius: 6px;
    padding-left: 6px;
    border-top-color: transparent;
  }
  button.outf.on + button.outf {
    border-top-color: transparent;
  }
  button.outf svg {
    flex: none;
    color: var(--text-muted);
  }
  button.outf .nm {
    font: 12px var(--mono);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  button.outf .in {
    font: 11.5px var(--mono);
    color: var(--text-muted);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  button.outf:focus-visible,
  button.more:focus-visible {
    outline: 1px solid var(--border-focus);
    outline-offset: -1px;
    border-radius: 6px;
  }
  button.more {
    margin: 4px 0 0;
    padding: 4px 0;
    border: 0;
    background: transparent;
    color: var(--text-muted);
    font: 12px var(--sans);
    text-align: left;
    cursor: pointer;
  }
  button.more:hover {
    color: var(--text);
  }
  .file.plain {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px;
    border-top: 1px solid var(--border-subtle);
    color: var(--text-subtle);
    font: 12.5px var(--sans);
    min-width: 0;
  }
  .st {
    font: 600 11px var(--mono);
    width: 14px;
    flex: none;
    text-align: center;
  }
  .st.M,
  .st.R {
    color: var(--warn);
  }
  .st.A,
  .st.Q {
    color: var(--ok);
  }
  .st.D {
    color: var(--err);
  }
  .path {
    font-family: var(--mono);
    font-size: 12px;
    display: flex;
    white-space: nowrap;
    min-width: 0;
    flex: 1;
  }
  .path .pdir {
    min-width: 0;
    flex: 0 1 auto;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    text-align: left;
  }
  .path .pname {
    flex: none;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .delta {
    flex: none;
    font: 11.5px var(--mono);
    color: var(--text-muted);
    white-space: nowrap;
  }
  /* ── branch row (sketch 3f): above the uncommitted files, opens the Changes screen ── */
  .brow {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 0 6px;
    padding: 4px 4px 4px 6px;
    border: 1px solid var(--border-subtle);
    border-radius: 8px;
    min-width: 0;
  }
  .brow .bmain {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 2px 0;
    border: 0;
    background: transparent;
    color: var(--text-muted);
    font: 12px var(--sans);
    text-align: left;
    cursor: pointer;
  }
  .brow .bmain:focus-visible {
    outline: 1px solid var(--border-focus);
    outline-offset: 2px;
    border-radius: 4px;
  }
  .brow nsb-chip {
    min-width: 0;
    overflow: hidden;
  }
  .brow .to {
    white-space: nowrap;
  }
  .brow .tot {
    flex: none;
    margin-left: auto;
    font: 11.5px var(--mono);
    white-space: nowrap;
  }
  /* ── a repository's group (sketches 3o / 3p) ── */
  .group {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .group + .group {
    margin-top: 8px;
  }
  .brow.repo {
    padding: 2px 4px 2px 2px;
    gap: 4px;
  }
  .brow .nm {
    color: var(--text);
    font-weight: 600;
    min-width: 4ch;
    flex: 0 1 auto;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* A narrow panel: the actions go to a line of their own rather than cut the totals. */
  .brow.narrow {
    flex-wrap: wrap;
  }
  .brow.narrow .bmain {
    flex: 1 0 auto;
  }
  .brow.narrow .share {
    margin-left: auto;
  }
  .brow .bmain {
    overflow: hidden;
  }
  .brow .on {
    color: var(--text-muted);
    white-space: nowrap;
  }
  .brow span.bmain {
    cursor: default;
  }
  /* One split button, as the sketch: the action and its menu joined. */
  .share {
    flex: none;
    display: inline-flex;
    align-items: center;
    margin-left: 8px;
  }
  .share nsb-button.join::part(control) {
    border-top-right-radius: 0;
    border-bottom-right-radius: 0;
  }
  .share nsb-icon-button.join::part(control) {
    border: 1px solid var(--border);
    border-left: 0;
    border-radius: 0 6px 6px 0;
  }
  .note.why {
    margin: 2px 0 6px 28px;
    font-size: 11.5px;
  }
  .note.only {
    margin: 0 0 6px 28px;
    font-size: 11.5px;
    line-height: 1.45;
  }
  .saving {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 6px 28px;
  }
  .saving nsb-progress {
    flex: 1;
  }
  .note.why code {
    font: 11px var(--mono);
    color: var(--text-subtle);
    background: var(--bg-input);
    border: 1px solid var(--border-subtle);
    border-radius: 4px;
    padding: 0 4px;
  }
  .delta .add,
  .add {
    color: var(--ok);
  }
  .delta .del,
  .del {
    color: var(--err);
  }
  .body[hidden] {
    display: none;
  }
  .upload {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 0 12px 10px;
  }

  /* ── changes bar: what Skills and MCP servers hold, above the actions ── */
  .changes {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 8px 8px;
    padding: 6px 6px 6px 10px;
    border-radius: 6px;
    background: rgba(var(--accent-rgb), 0.08);
    font-size: 12px;
    color: var(--text-subtle);
  }
  .changes svg {
    flex: none;
    color: var(--accent);
  }
  .changes .msg {
    flex: 1;
    min-width: 0;
  }
  .changes .k {
    display: block;
    font-size: 11px;
    color: var(--text-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .changes .k:empty {
    display: none;
  }

  /* ── actions bar ── */
  .bar {
    flex: none;
    margin-top: auto;
    padding: 10px 8px;
    border-top: 1px solid var(--border-subtle);
    display: flex;
    gap: 6px;
    background: var(--bg-header);
  }
  .bar > nsb-button {
    flex: 1 1 auto;
    min-width: 0;
  }
  .bar > nsb-button::part(control) {
    padding: 0 8px;
  }
  .bar.narrow {
    justify-content: space-around;
  }
  .bar.narrow > nsb-tooltip {
    flex: none;
  }

  /* ── sheets ── */
  nsb-sheet.env {
    --sheet-width: min(560px, 92vw);
  }
  nsb-sheet.snapshots {
    --sheet-width: min(520px, 92vw);
  }

`;
