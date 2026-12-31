import { css, html } from "lit";
import { barIcon } from "./icons";

/** What lies over a place while files hang above it. The place is `position: relative`. */
export const dropStyles = css`
  .drop-here {
    position: absolute;
    z-index: 3;
    inset: 10px;
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 6px;
    border: 2px dashed var(--accent);
    border-radius: var(--radius-lg);
    background: var(--bg-surface);
    color: var(--text);
    font-size: var(--fs-md);
    text-align: center;
    pointer-events: none;
  }
  .drop-here svg {
    width: 26px;
    height: 26px;
    color: var(--accent-ink);
  }
  .drop-here small {
    color: var(--text-muted);
    font-size: var(--fs-sm);
  }
`;

export function renderDropHere(title: string, hint: string) {
  return html`<div class="drop-here">${barIcon("upload")}<b>${title}</b><small>${hint}</small></div>`;
}
