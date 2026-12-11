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
    font-size: 12px;
    margin: 0 0 12px;
  }
  /* Find a setting: the matched row gets a tint, the matched text a mark;
     a matched card heading is marked whole (its heading is a kit string). */
  nsb-row.hit::part(row) {
    background: rgba(var(--accent-rgb), 0.05);
    border-radius: 6px;
  }
  mark,
  nsb-card.hit::part(heading) {
    background: rgba(var(--accent-rgb), 0.25);
    color: var(--text);
    border-radius: 2px;
    padding: 0 1px;
  }
  nsb-card.hit::part(heading) {
    display: inline-block;
  }
  .mono {
    font: 11.5px var(--mono);
    color: var(--text-subtle);
  }
  .muted {
    color: var(--text-muted);
  }
  .notice {
    padding: 6px 10px;
    border-radius: 6px;
    font-size: 12px;
    background: rgba(var(--err-rgb), 0.1);
    color: var(--err);
    overflow-wrap: anywhere;
  }
  .note {
    font-size: 12px;
    color: var(--text-subtle);
    overflow-wrap: anywhere;
  }
  .warnbox {
    border: 1px solid rgba(var(--warn-rgb), 0.3);
    background: rgba(var(--warn-rgb), 0.06);
    border-radius: 8px;
    padding: 8px 12px;
    font-size: 12px;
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
    font-size: 12.5px;
  }
  th {
    text-align: left;
    font-weight: 500;
    color: var(--text-muted);
    font-size: 11.5px;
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
