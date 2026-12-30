import { css } from "lit";
import { boxSizing } from "../styles/shared";
import { barIconStyles } from "./icons";
import { shareStyles } from "./share-control";

/**
 * The sandbox panel (`nsb-ws-drawer`): a card beside the panes. Its head
 * (robot, name, model, uptime, menu) and the lines under it (`.summary`), the
 * folding sections (Sessions, Skills, MCP servers, Outputs, Changes), the
 * `.changes` bar and the fixed actions `.bar`.
 */
export const wsDrawerStyles = css`
  ${boxSizing}
  ${barIconStyles}
  ${shareStyles}
  :host {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-surface);
  }
  .note {
    margin: 0;
    font-size: var(--fs-sm);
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
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-bottom: 4px;
    min-width: 0;
  }
  .summary > :not(.top) {
    padding: 0 14px;
  }
  .summary > .top {
    min-height: 47px;
    padding: 0 8px 0 14px;
    border-bottom: 1px solid var(--border);
  }
  .top nsb-agent-icon {
    --agent-icon: 20px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .name {
    font-size: var(--fs-md);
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
  .acts {
    display: flex;
    flex: none;
    gap: 2px;
    margin-left: auto;
  }
  .up {
    margin-left: auto;
    font-size: var(--fs-xs);
    color: var(--text-muted);
    white-space: nowrap;
  }
  .where {
    font-size: var(--fs-sm);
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
    font-size: var(--fs-xs);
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
  .meters nsb-progress {
    color: var(--ok);
  }
  /* ── sections: Skills, MCP servers, Changed files (each folds) ── */
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 8px;
    scrollbar-width: thin;
    display: flex;
    flex-direction: column;
    gap: 2px;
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
  .outr {
    display: flex;
    align-items: center;
    gap: 2px;
    min-width: 0;
  }
  .outr nsb-icon-button {
    flex: none;
  }
  /* An output's row (sketch 3r): icon, name, the folder muted only where names collide. */
  button.outf {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    margin: 0;
    min-height: 36px;
    padding: 5px 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font: var(--fs-sm) var(--sans);
    text-align: left;
    cursor: pointer;
    min-width: 0;
  }
  button.outf:hover {
    color: var(--text);
  }
  button.outf:hover .nm {
    text-decoration: underline;
    text-underline-offset: 3px;
  }
  button.outf.on {
    background: var(--wash);
    border-radius: var(--radius-sm);
    padding-left: 8px;
  }
  button.outf svg {
    flex: none;
    color: var(--text-muted);
  }
  button.outf .nm {
    font: var(--fs-sm) var(--mono);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  button.outf .in {
    font: var(--fs-xs) var(--mono);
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
    border-radius: var(--radius-sm);
  }
  button.more {
    margin: 4px 0 0;
    padding: 4px 0;
    border: 0;
    background: transparent;
    color: var(--accent-ink);
    font: var(--fs-sm) var(--sans);
    text-align: left;
    cursor: pointer;
  }
  button.more:hover {
    color: var(--accent);
  }
  .file.plain {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px;
    border-top: 1px solid var(--border-subtle);
    color: var(--text-subtle);
    font: var(--fs-sm) var(--sans);
    min-width: 0;
  }
  .st {
    font: 600 var(--fs-xs) var(--mono);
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
    font-size: var(--fs-sm);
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
    font: var(--fs-xs) var(--mono);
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
    border-radius: var(--radius-md);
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
    font: var(--fs-sm) var(--sans);
    text-align: left;
    cursor: pointer;
  }
  .brow .bmain:focus-visible {
    outline: 1px solid var(--border-focus);
    outline-offset: 2px;
    border-radius: var(--radius-xs);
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
    font: var(--fs-xs) var(--mono);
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
  /* Sketch 3r: the repository's name in mono, like the outputs above it. */
  .brow .nm {
    color: var(--text);
    font: var(--fs-sm) var(--mono);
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
  /* The split button: shareStyles (share-control.ts). */
  .note.why {
    margin: 2px 0 6px 28px;
    font-size: var(--fs-xs);
  }
  .note.only {
    margin: 0 0 6px 28px;
    font-size: var(--fs-xs);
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
    font: var(--fs-xs) var(--mono);
    color: var(--text-subtle);
    background: var(--bg-input);
    border: 1px solid var(--border-subtle);
    border-radius: var(--radius-xs);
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

  /* ── changes bar: what Skills and MCP servers hold, above the actions ── */
  .changes {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 8px 8px;
    padding: 6px 6px 6px 14px;
    border: 1px solid rgba(var(--accent-rgb), 0.45);
    border-radius: var(--radius-md);
    font-size: var(--fs-sm);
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
    font-size: var(--fs-xs);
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
    padding: 10px;
    border-top: 1px solid var(--border);
    display: flex;
    gap: 6px;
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
