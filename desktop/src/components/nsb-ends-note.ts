import { LitElement, css, html, nothing } from "lit";
import "@nanosandbox/ui/button";
import { notify } from "../notices";
import { notifyError } from "../errors";
import { barIcon, barIconStyles } from "./icons";

/** The command that copies the files, as the core's text names it. */
export function copyCommand(text: string): string | null {
  return text.split("`").find((part, i) => i % 2 === 1 && part.startsWith("cp ")) ?? null;
}

/**
 * In a confirm: which files end with the run it ends, and how to copy them
 * first (`SandboxRow.ends_with_run`, one text for each sandbox, in the words
 * of the CLI and the TUI). Its commands are code, and the one that copies has
 * a button. Slot it into an `nsb-dialog`'s `body` (`endsNote`).
 */
export class NsbEndsNote extends LitElement {
  static properties = { ends: { attribute: false } };

  ends: readonly string[] = [];

  static styles = [
    barIconStyles,
    css`
      :host {
        display: grid;
        gap: 8px;
      }
      .end {
        display: grid;
        gap: 8px;
        justify-items: start;
        padding: 8px 10px;
        border-radius: var(--radius-sm);
        background: rgba(var(--warn-rgb), 0.1);
        color: var(--text);
        font-size: var(--fs-sm);
        line-height: 1.5;
        overflow-wrap: anywhere;
        user-select: text;
        -webkit-user-select: text;
      }
      code {
        font: var(--fs-xs) var(--mono);
      }
    `
  ];

  private async copy(command: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(command);
      notify({ tone: "success", title: "Command copied", detail: "Run it in a terminal while the sandbox runs.", source: "sandboxes" });
    } catch (err) {
      notifyError("Could not copy the command", err, { source: "sandboxes" });
    }
  }

  render() {
    return this.ends.map((text) => {
      const command = copyCommand(text);
      return html`<div class="end" role="note">
        <span>${text.split("`").map((part, i) => (i % 2 === 1 ? html`<code>${part}</code>` : part))}</span>
        ${command === null ? nothing : html`<nsb-button size="sm" @click=${() => void this.copy(command)}><span slot="icon">${barIcon("copy")}</span>Copy command</nsb-button>`}
      </div>`;
    });
  }
}

customElements.define("nsb-ends-note", NsbEndsNote);

/** The note in a dialog's `body` slot; nothing without any. */
export function endsNote(ends: readonly string[] | undefined) {
  return ends && ends.length > 0 ? html`<nsb-ends-note slot="body" .ends=${ends}></nsb-ends-note>` : nothing;
}

declare global {
  interface HTMLElementTagNameMap {
    "nsb-ends-note": NsbEndsNote;
  }
}
