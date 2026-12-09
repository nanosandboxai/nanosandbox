import { css } from "lit";
import { drawerStyles } from "./drawer.styles";

/**
 * The Settings sections' visual language: Variant A of
 * desktop/design/sketches/settings-variants.html (page title + muted
 * subtitle, `.card` groups with a title and a hint, `.row`s with the label
 * and help on the left and the controls at the right end, `.field`, `.seg`, `.tog`, `.chip`, `.btn.sm`), over the
 * drawer's shared `.btn` / `table` / `.notice` styles.
 */
export const settingsStyles = css`
  ${drawerStyles}
  :host {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .h2 {
    font-size: 16px;
    font-weight: 600;
    margin: 0;
  }
  .sub {
    color: var(--text-muted);
    font-size: 12px;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-surface);
    padding: 14px 16px;
    min-width: 0;
  }
  .card h4 {
    margin: 0 0 2px;
    font-size: 13px;
    font-weight: 600;
    color: var(--text);
    text-transform: none;
    letter-spacing: 0;
  }
  .card .hint {
    color: var(--text-muted);
    font-size: 12px;
    margin: 0 0 12px;
  }
  /* Row rule (see settingRow): label + help on the left, controls on the right. */
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 8px 0;
    border-top: 1px solid var(--border-subtle);
  }
  .row:first-of-type {
    border-top: 0;
  }
  .row > .lab {
    flex: 1 1 180px;
    min-width: 140px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .row > .lab > label,
  .row > .lab > .label {
    color: var(--text-subtle);
    font-size: 12.5px;
  }
  .row .help {
    color: var(--text-muted);
    font-size: 11.5px;
  }
  .row > .val {
    flex: 0 1 auto;
    max-width: 65%;
    min-width: 0;
    margin-left: auto;
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    align-items: center;
    gap: 8px;
    text-align: right;
    overflow-wrap: anywhere;
  }
  .row.hit {
    background: rgba(var(--accent-rgb), 0.05);
    border-radius: 6px;
  }
  mark {
    background: rgba(var(--accent-rgb), 0.25);
    color: var(--text);
    border-radius: 2px;
    padding: 0 1px;
  }
  .field {
    border: 1px solid var(--border);
    background: var(--bg-input);
    border-radius: 6px;
    padding: 5px 10px;
    color: var(--text-subtle);
    font: 12px var(--sans);
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    outline: 0;
  }
  .field:focus,
  .field:focus-within {
    border-color: var(--border-focus);
  }
  input.field,
  select.field {
    color: var(--text);
  }
  select.field {
    appearance: none;
    -webkit-appearance: none;
    cursor: pointer;
    padding-right: 22px;
    background-image: linear-gradient(45deg, transparent 50%, var(--text-muted) 50%), linear-gradient(135deg, var(--text-muted) 50%, transparent 50%);
    background-position:
      calc(100% - 12px) 50%,
      calc(100% - 8px) 50%;
    background-size: 4px 4px;
    background-repeat: no-repeat;
  }
  input.field[type="number"] {
    width: 110px;
  }
  .field.mono {
    font-family: var(--mono);
    font-size: 11.5px;
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  .seg button {
    border: 0;
    background: transparent;
    padding: 4px 10px;
    font: 12px var(--sans);
    color: var(--text-muted);
    cursor: pointer;
  }
  .seg button.on {
    background: var(--bg-elevated);
    color: var(--text);
  }
  .tog {
    width: 30px;
    height: 17px;
    border-radius: 9px;
    background: var(--border);
    position: relative;
    display: inline-block;
    vertical-align: middle;
    border: 0;
    padding: 0;
    cursor: pointer;
    flex: none;
  }
  .tog::after {
    content: "";
    position: absolute;
    top: 2px;
    left: 2px;
    width: 13px;
    height: 13px;
    border-radius: 50%;
    background: var(--text-muted);
  }
  .tog.on {
    background: rgba(var(--accent-rgb), 0.55);
  }
  .tog.on::after {
    left: 15px;
    background: #fff;
  }
  .chip {
    font: 10.5px var(--mono);
    padding: 1px 6px;
    border-radius: 4px;
    border: 1px solid var(--border);
    color: var(--text-subtle);
    white-space: nowrap;
  }
  .chip.ok {
    color: var(--ok);
    border-color: rgba(110, 231, 183, 0.3);
  }
  .chip.w {
    color: var(--warn);
    border-color: rgba(252, 211, 77, 0.3);
  }
  .chip.e {
    color: var(--err);
    border-color: rgba(241, 76, 76, 0.3);
  }
  .chip.v {
    color: var(--accent-2);
    border-color: rgba(139, 123, 255, 0.35);
  }
  .btn.sm {
    padding: 3px 8px;
    font-size: 11.5px;
  }
  th {
    padding: 6px 10px;
  }
  td {
    padding: 8px 10px;
  }
  .warnbox {
    border: 1px solid rgba(252, 211, 77, 0.3);
    background: rgba(252, 211, 77, 0.06);
    border-radius: 8px;
    padding: 8px 12px;
    font-size: 12px;
    color: var(--warn);
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  a {
    color: var(--accent);
    text-decoration: none;
    cursor: pointer;
  }
`;
