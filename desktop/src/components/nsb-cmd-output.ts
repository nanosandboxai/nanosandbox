import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { boxSizing } from "../styles/shared";
import type { ConfirmAction } from "../ipc/bindings/ConfirmAction";
import type { Field } from "../ipc/bindings/Field";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import { drawerStyles } from "./drawer.styles";
import { barIcon } from "./icons";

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
 * The Workspace's command result panel (under the panes): plain text,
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
      border-radius: var(--radius-md);
      background: var(--bg-surface);
      position: relative;
    }
    pre {
      margin: 0;
      padding: 8px 34px 8px 10px;
      font: var(--fs-xs)/1.45 var(--mono);
      color: var(--text-subtle);
      white-space: pre-wrap;
    }
    .error pre {
      color: var(--err);
    }
    .box {
      padding: 10px 34px 10px 12px;
      display: flex;
      flex-direction: column;
      gap: 8px;
    }
    td {
      white-space: normal;
      overflow-wrap: anywhere;
      font-size: var(--fs-sm);
    }
    td.mono {
      font: var(--fs-xs) var(--mono);
    }
    .note {
      font-size: var(--fs-sm);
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
      top: 2px;
      right: 2px;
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
      <button class="ib x" aria-label="Dismiss" title="Dismiss" @click=${() => this.dismiss()}>${barIcon("x")}</button>`;
  }
}

/**
 * A destructive command's confirm: the kit's `nsb-dialog` (`tone="danger"`)
 * with what it does and exactly what it touches, open while `confirm` is
 * set. Fires `nsb-confirm` (yes) or `nsb-cancel` (Cancel, Esc, the scrim).
 */
export class NsbCmdConfirm extends LitElement {
  static properties = { confirm: { attribute: false } };

  confirm: CmdConfirm | null = null;
  /** The last confirm shown: drawn while the dialog fades out after `confirm` was cleared. */
  private last: CmdConfirm | null = null;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    nsb-dialog {
      --dialog-width: 480px;
    }
    ul {
      margin: 0;
      padding: 8px 10px 8px 26px;
      max-height: 180px;
      overflow: auto;
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
      background: var(--bg-surface);
      font: var(--fs-xs)/1.6 var(--mono);
      color: var(--text-subtle);
      overflow-wrap: anywhere;
    }
  `;

  private fire(name: "nsb-confirm" | "nsb-cancel"): void {
    this.dispatchEvent(new CustomEvent(name, { bubbles: true, composed: true }));
  }

  render() {
    const c = this.confirm;
    if (c) this.last = c;
    const last = this.last;
    return html`<nsb-dialog
      tone="danger"
      heading=${last?.title ?? ""}
      .open=${live(c !== null)}
      @close=${(e: CustomEvent<{ value: string }>) => e.target === e.currentTarget && this.fire(e.detail.value === "confirm" ? "nsb-confirm" : "nsb-cancel")}
    >
      ${last?.body ?? ""}
      ${last && last.items.length > 0 ? html`<ul slot="body" aria-label="Affected">${last.items.map((i) => html`<li>${i}</li>`)}</ul>` : nothing}
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" variant="danger" solid data-close="confirm">${last?.confirm ?? ""}</nsb-button>
    </nsb-dialog>`;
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
