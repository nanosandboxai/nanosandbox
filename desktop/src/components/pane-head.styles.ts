import { css } from "lit";
import { iconButtonStyles } from "./icons";

/** The frame and header of a Workspace pane (`nsb-pane`, `nsb-place-pane`). */
export const paneHeadStyles = css`
  :host {
    container: pane / inline-size;
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-term);
    overflow: hidden;
    position: relative;
  }
  :host([focused]) {
    border-color: rgba(var(--accent-rgb), 0.65);
  }
  /* Tabs: the pane fills the window under the tabs, and its actions sit at the end of their line. */
  :host([tabbed]) {
    border: 0;
    border-radius: 0 0 var(--radius-lg) var(--radius-lg);
    overflow: visible;
  }
  :host([tabbed]) .ph {
    position: absolute;
    z-index: 4;
    top: -48px;
    right: 0;
    height: 47px;
    padding: 0 8px 0 10px;
    border: 0;
    border-radius: 0 var(--radius-lg) 0 0;
  }
  :host([tabbed]) .ph .act {
    padding-left: 8px;
    border-left: 1px solid var(--border);
  }
  /* The panel says these. */
  :host([tabbed]) .ph .chip:not(.state, .e) {
    display: none;
  }
  .ph {
    height: 44px;
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 8px 0 14px;
    background: var(--bg-surface);
    border-bottom: 1px solid var(--border-subtle);
    font-size: var(--fs-md);
    min-width: 0;
  }
  .dot {
    width: 8px;
    height: 8px;
    flex: none;
    border-radius: 50%;
    background: var(--ok);
  }
  .dot.w {
    background: var(--warn);
  }
  .dot.i {
    background: var(--idle);
  }
  .dot.e {
    background: var(--err);
  }
  .n {
    flex: 0 1 auto;
    min-width: 24px;
    font-weight: 600;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .m {
    color: var(--text-muted);
    font: var(--fs-xs) var(--mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chip {
    font: var(--fs-micro) var(--mono);
    padding: 2px 8px;
    border-radius: var(--radius-full);
    border: 1px solid var(--border);
    color: var(--text-subtle);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 160px;
  }
  .chip.br {
    color: var(--text-muted);
  }
  .chip.e {
    color: var(--err);
  }
  /* The state chip's short words never shrink; the branch and model chips do. */
  .chip.state {
    flex: none;
    max-width: none;
  }
  .views {
    margin-left: auto;
    display: flex;
    flex: none;
    gap: 2px;
  }
  .vw {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    height: 30px;
    min-width: 30px;
    padding: 0 7px;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-muted);
    font: var(--fs-sm) var(--sans);
    cursor: pointer;
  }
  .vw:hover {
    color: var(--text);
    background: rgba(var(--text-rgb), 0.08);
  }
  .vw:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .vw[aria-pressed="true"] {
    color: var(--text);
    background: rgba(var(--accent-rgb), 0.16);
  }
  .views + .act {
    margin-left: 0;
    padding-left: 6px;
    border-left: 1px solid var(--border-subtle);
  }
  /* Icons alone, and no branch or model (the side panel has them), when the panel is narrow. */
  @container pane (max-width: 859px) {
    .vw .w {
      display: none;
    }
  }
  @container pane (max-width: 519px) {
    .ph .chip:not(.state, .e) {
      display: none;
    }
  }
  .act {
    flex: none;
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 2px;
    color: var(--text-muted);
    position: relative;
  }
  .act button {
    border: 0;
    background: transparent;
    color: inherit;
    cursor: pointer;
    font: var(--fs-sm) var(--sans);
    padding: 0;
  }
  .act button:hover {
    color: var(--text);
  }
  ${iconButtonStyles}
  /* The header's icon actions. */
  .act button.ib {
    width: 30px;
    height: 30px;
  }
  @container pane (max-width: 379px) {
    .ph {
      gap: 6px;
      padding-left: 10px;
    }
    .vw,
    .act button.ib {
      min-width: 26px;
      width: 26px;
      padding: 0;
    }
    .views,
    .act {
      gap: 0;
    }
    .ph .m {
      display: none;
    }
  }
`;
