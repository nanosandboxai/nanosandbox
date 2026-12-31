import { css, html } from "lit";
import "@nanosandbox/ui/tooltip";
import { barIcon } from "./icons";

/**
 * A picker row's problem (sketch 3h): a warning icon after the row's chips,
 * the reason only in its tooltip (hover, or keyboard focus on the icon) —
 * never a cut-off line beside the name. Style with {@link rowWarningStyles}
 * (and `barIconStyles`).
 */
export function rowWarning(reason: string) {
  return html`<nsb-tooltip class="row-warn" text=${reason} wrap
    ><span class="warn-i" tabindex="0" role="img" aria-label=${reason}>${barIcon("warn")}</span></nsb-tooltip
  >`;
}

export const rowWarningStyles = css`
  .row-warn {
    flex: none;
  }
  .warn-i {
    display: inline-flex;
    color: var(--warn);
    border-radius: var(--radius-xs);
    cursor: default;
    outline: none;
  }
  .warn-i:focus-visible {
    box-shadow: 0 0 0 2px var(--border-focus);
  }
`;
