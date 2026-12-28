import { css } from "lit";
import { boxSizing } from "../styles/shared";

/** Styles of `nsb-workspace` (sketch screens 1 / 1b: tabs or grid; the kill confirm is the kit dialog). */
export const workspaceStyles = css`
  ${boxSizing}
  :host {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    flex: 1;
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
  .ws {
    position: relative;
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
`;
