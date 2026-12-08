import { LitElement, css, html, nothing } from "lit";
import { boxSizing } from "../styles/shared";
import type { ConfirmAction } from "../ipc/bindings/ConfirmAction";
import type { Field } from "../ipc/bindings/Field";
import { drawerStyles } from "./drawer.styles";

/** What the Workspace's result panel shows for a command. */
export type CmdResult =
  | { kind: "text"; text: string; error: boolean }
  | { kind: "table"; title: string; columns: string[]; rows: string[][]; note: string | null }
  | { kind: "details"; title: string; fields: Field[]; body: string | null };

/** A destructive command waiting for the user's yes. */
export interface CmdConfirm {
  action: ConfirmAction;
  title: string;
  body: string;
  items: string[];
  confirm: string;
}

/**
 * The Workspace's command result panel (above the footer input): plain text,
 * a table (`/disk`, `/projects`, `/agent list`, `/mounts`, `/gc --dry-run`,
 * `/destroy`'s and `/gc`'s reports) or key/value details (`/skills show`, `/agent show`,
 * `/sync`), in the drawer's visual language. Fires `nsb-dismiss`.
 */
export class NsbCmdOutput extends LitElement {
  static properties = { result: { attribute: false } };

  result: CmdResult | null = null;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    :host {
      display: block;
      margin: 0 6px 6px;
      max-height: 40%;
      overflow: auto;
      border: 1px solid var(--border);
      border-radius: 8px;
      background: var(--bg-surface);
      position: relative;
    }
    pre {
      margin: 0;
      padding: 8px 30px 8px 10px;
      font: 11.5px/1.45 var(--mono);
      color: var(--text-subtle);
      white-space: pre-wrap;
    }
    .error pre {
      color: var(--err);
    }
    .box {
      padding: 10px 30px 10px 12px;
      display: flex;
      flex-direction: column;
      gap: 8px;
    }
    td {
      white-space: normal;
      overflow-wrap: anywhere;
      font-size: 12px;
    }
    td.mono {
      font: 11.5px var(--mono);
    }
    .note {
      font-size: 12px;
      color: var(--text-muted);
      white-space: pre-wrap;
    }
    .body {
      white-space: pre-wrap;
      max-height: 240px;
      overflow: auto;
    }
    .x {
      position: absolute;
      top: 4px;
      right: 6px;
      border: 0;
      background: transparent;
      color: var(--text-muted);
      cursor: pointer;
    }
  `;

  private dismiss(): void {
    this.dispatchEvent(new CustomEvent("nsb-dismiss", { bubbles: true, composed: true }));
  }

  private renderTable(r: Extract<CmdResult, { kind: "table" }>) {
    return html`<div class="box">
      <h4>${r.title}</h4>
      ${r.rows.length > 0
        ? html`<table>
            <thead>
              <tr>${r.columns.map((c) => html`<th scope="col">${c}</th>`)}</tr>
            </thead>
            <tbody>
              ${r.rows.map((row) => html`<tr>${row.map((cell, i) => html`<td class=${i === 0 ? "" : "mono"}>${cell}</td>`)}</tr>`)}
            </tbody>
          </table>`
        : nothing}
      ${r.note ? html`<div class="note">${r.note}</div>` : nothing}
    </div>`;
  }

  private renderDetails(r: Extract<CmdResult, { kind: "details" }>) {
    return html`<div class="box">
      <h4>${r.title}</h4>
      ${r.fields.length > 0 ? html`<div class="kv">${r.fields.map((f) => html`<span>${f.key}</span><span>${f.value}</span>`)}</div>` : nothing}
      ${r.body ? html`<div class="logs body">${r.body}</div>` : nothing}
    </div>`;
  }

  render() {
    const r = this.result;
    if (!r) return nothing;
    const content =
      r.kind === "text"
        ? html`<div class=${r.error ? "error" : ""}><pre>${r.text}</pre></div>`
        : r.kind === "table"
          ? this.renderTable(r)
          : this.renderDetails(r);
    return html`<div role="status">${content}</div>
      <button class="x" aria-label="Dismiss" @click=${() => this.dismiss()}>✕</button>`;
  }
}

/**
 * A destructive command's confirm dialog: what it does and exactly what it
 * touches. Fires `nsb-confirm` (yes) or `nsb-cancel`.
 */
export class NsbCmdConfirm extends LitElement {
  static properties = { confirm: { attribute: false } };

  confirm: CmdConfirm | null = null;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    .scrim {
      position: fixed;
      inset: 0;
      z-index: 20;
      display: grid;
      place-items: center;
      background: var(--scrim);
    }
    .dialog {
      width: min(480px, 90vw);
      padding: 16px;
      border: 1px solid var(--border);
      border-radius: 10px;
      background: var(--bg-elevated);
      color: var(--text);
    }
    h3 {
      margin: 0 0 8px;
      font-size: 14px;
    }
    p {
      margin: 0 0 10px;
      font-size: 12.5px;
      color: var(--text-subtle);
    }
    ul {
      margin: 0 0 14px;
      padding: 8px 10px 8px 26px;
      max-height: 180px;
      overflow: auto;
      border: 1px solid var(--border);
      border-radius: 8px;
      background: var(--bg-surface);
      font: 11.5px/1.6 var(--mono);
      color: var(--text-subtle);
      overflow-wrap: anywhere;
    }
    .row {
      display: flex;
      justify-content: flex-end;
      gap: 8px;
    }
  `;

  private fire(name: "nsb-confirm" | "nsb-cancel"): void {
    this.dispatchEvent(new CustomEvent(name, { bubbles: true, composed: true }));
  }

  render() {
    const c = this.confirm;
    if (!c) return nothing;
    return html`<div class="scrim" @click=${(e: Event) => e.target === e.currentTarget && this.fire("nsb-cancel")}>
      <div class="dialog" role="alertdialog" aria-labelledby="t">
        <h3 id="t">${c.title}</h3>
        <p>${c.body}</p>
        ${c.items.length > 0 ? html`<ul aria-label="Affected">${c.items.map((i) => html`<li>${i}</li>`)}</ul>` : nothing}
        <div class="row">
          <button class="btn" @click=${() => this.fire("nsb-cancel")}>Cancel</button>
          <button class="btn danger" @click=${() => this.fire("nsb-confirm")}>${c.confirm}</button>
        </div>
      </div>
    </div>`;
  }
}

customElements.define("nsb-cmd-output", NsbCmdOutput);
customElements.define("nsb-cmd-confirm", NsbCmdConfirm);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-cmd-output": NsbCmdOutput;
    "nsb-cmd-confirm": NsbCmdConfirm;
  }
}
