import { css } from "lit";
import { boxSizing } from "../styles/shared";

/** Styles of `nsb-workspace` (tabs in one window, or a grid of panes; beside them the sandbox panel). */
export const workspaceStyles = css`
  ${boxSizing}
  :host {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-height: 0;
    min-width: 0;
    flex: 1;
  }
  .ws {
    position: relative;
    flex: 1;
    min-height: 0;
    display: grid;
    /* panes · the splitter (12 px) · the panel (--drawer-w, set from the splitter) */
    grid-template-columns: minmax(0, 1fr) 12px var(--drawer-w, 340px);
  }
  .ws > nsb-ws-drawer,
  .ws > nsb-place-panel {
    min-width: 0;
  }
  .ws > nsb-splitter {
    --border: transparent;
  }
  .ws > nsb-editor-view {
    position: absolute;
    top: 0;
    bottom: 0;
    z-index: 5;
  }
  .ws.nodrawer {
    grid-template-columns: 1fr;
  }
  .col {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-height: 0;
    min-width: 0;
  }
  /* Tabs: one window, the tabs at its top. */
  .col.tabbed {
    gap: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    background: var(--bg-term);
  }
  .grid {
    flex: 1;
    display: grid;
    gap: 12px;
    min-height: 0;
  }
  .grid > nsb-pane[hidden],
  .grid > nsb-place-pane[hidden],
  .ws > nsb-ws-drawer[hidden] {
    display: none;
  }
  .none {
    place-self: center;
    color: var(--text-muted);
    font-size: var(--fs-md);
  }
`;
