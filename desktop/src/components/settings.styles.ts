import { css } from "lit";
import "@nanosandbox/ui/card";
import "@nanosandbox/ui/section";

/**
 * What the Settings sections add around the kit (`nsb-section` > `nsb-card`
 * > `nsb-row`, Variant A of desktop/design/sketches/settings-variants.html):
 * the sketch's 12 px rhythm between the page head and the cards, a rich card
 * hint (mono spans), the "Find a setting" highlight, inline notices, the
 * tables (Keys, Keyboard shortcuts) and the mono / muted text roles. The
 * row controls keep the kit's one width (`--nsb-control-width`): no width
 * overrides here or in a section.
 */
export const settingsStyles = css`
  :host {
    display: block;
  }
  nsb-section {
    gap: 12px;
  }
  .hint {
    color: var(--text-muted);
    font-size: var(--fs-sm);
    margin: 0 0 12px;
  }
  /* Find a setting: the matched row gets a tint, the matched text a mark
     (a card's heading too, through the kit card's heading slot). */
  nsb-row.hit::part(row) {
    background: rgba(var(--accent-rgb), 0.05);
    border-radius: var(--radius-sm);
  }
  mark {
    background: rgba(var(--accent-rgb), 0.25);
    color: var(--text);
    border-radius: 2px;
    padding: 0 1px;
  }
  .mono {
    font: var(--fs-xs) var(--mono);
    color: var(--text-subtle);
  }
  .muted {
    color: var(--text-muted);
  }
  .notice {
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    font-size: var(--fs-sm);
    background: rgba(var(--err-rgb), 0.1);
    color: var(--err);
    overflow-wrap: anywhere;
  }
  .note {
    font-size: var(--fs-sm);
    color: var(--text-subtle);
    overflow-wrap: anywhere;
  }
  .warnbox {
    border: 1px solid rgba(var(--warn-rgb), 0.3);
    background: rgba(var(--warn-rgb), 0.06);
    border-radius: var(--radius-md);
    padding: 8px 12px;
    font-size: var(--fs-sm);
    color: var(--warn);
  }
  .warnbox.with-action {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .warnbox.with-action > span {
    flex: 1;
    min-width: 0;
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    align-items: center;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-sm);
  }
  th {
    text-align: left;
    font-weight: 500;
    color: var(--text-muted);
    font-size: var(--fs-xs);
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
  }
  td {
    padding: 8px 10px;
    border-bottom: 1px solid var(--border-subtle);
    white-space: nowrap;
  }
  a {
    color: var(--accent);
    text-decoration: none;
    cursor: pointer;
  }
`;
