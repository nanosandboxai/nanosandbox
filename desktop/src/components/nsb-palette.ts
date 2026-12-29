import { LitElement, css, html, nothing } from "lit";
import { errorText } from "../errors";
import { live } from "lit/directives/live.js";
import "@nanosandbox/ui/text-field";
import type { NsbTextField, ValueDetail } from "@nanosandbox/ui/text-field";
import { boxSizing } from "../styles/shared";
import type { Pane } from "../ipc/bindings/Pane";
import type { PaletteItem } from "../ipc/bindings/PaletteItem";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import { paletteComplete, toApiError, workspaceSnapshot } from "../ipc/client";
import { paletteGroups, type ActionItem, type GoToView, type PaletteAction, type PaletteGroupRows, type PaletteRow } from "../palette";

/**
 * The ⌘K command palette (sketch screen 4 `#pal`): every TUI slash command
 * and its arguments (from the shared parser crate, via `palette_complete`),
 * plus Go to (views and sandboxes) and app Actions (tabs, layout). ↑/↓ move, ↵ chooses, esc closes. Fires
 * `nsb-palette-action` (detail: {@link PaletteAction}) and `nsb-close`.
 */
export class NsbPalette extends LitElement {
  static properties = {
    query: {},
    sandboxes: { attribute: false },
    views: { attribute: false },
    actions: { attribute: false },
    items: { state: true },
    panes: { state: true },
    selected: { state: true },
    error: { state: true }
  };

  query = "";
  sandboxes: SandboxRow[] = [];
  views: GoToView[] = [];
  /** App actions (Next tab, Layout: Grid, …) offered when the query is not a /command. */
  actions: ActionItem[] = [];
  items: PaletteItem[] = [];
  panes: Pane[] = [];
  selected = 0;
  error: string | null = null;

  private seq = 0;

  static styles = css`
    ${boxSizing}
    :host {
      display: block;
      width: 600px;
      max-width: calc(100vw - 32px);
      background: var(--bg-surface);
      border: 1px solid var(--border);
      border-radius: var(--radius-xl);
      box-shadow: var(--shadow-3);
      overflow: hidden;
      color: var(--text);
      font: var(--fs-md)/1.45 var(--sans);
    }
    .q {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 16px 20px;
      border-bottom: 1px solid var(--border);
      font: var(--fs-md) var(--mono);
    }
    .caret {
      color: var(--accent);
    }
    /* The kit field as the palette's bare command line (sketch #pal). */
    .q nsb-text-field {
      flex: 1;
      width: auto;
      min-width: 0;
    }
    .q nsb-text-field::part(field) {
      height: auto;
      padding: 0;
      border: 0;
      background: transparent;
      box-shadow: none;
    }
    .q nsb-text-field::part(input) {
      font: var(--fs-md) var(--mono);
      color: var(--text);
      caret-color: var(--text);
    }
    .list {
      max-height: 420px;
      overflow: auto;
    }
    .grp {
      padding: 8px;
    }
    .grp.goto {
      border-top: 1px solid var(--border);
    }
    .gl {
      padding: 6px 12px;
      font-size: var(--fs-sm);
      font-weight: 500;
      color: var(--text-muted);
    }
    .it {
      display: flex;
      align-items: center;
      gap: 12px;
      padding: 9px 12px;
      border-radius: var(--radius-sm);
      font-size: var(--fs-md);
      cursor: pointer;
    }
    .it.on {
      background: var(--wash);
    }
    .it[aria-disabled="true"] {
      opacity: 0.5;
      cursor: default;
    }
    .it code {
      font: var(--fs-sm) var(--mono);
      color: var(--text);
      min-width: 180px;
    }
    .it .d {
      color: var(--text-muted);
    }
    .kbd {
      margin-left: auto;
      font: var(--fs-xs) var(--mono);
      padding: 0 5px;
      border: 1px solid var(--border);
      border-radius: var(--radius-xs);
      color: var(--text-muted);
    }
    .empty,
    .error {
      padding: 16px 20px;
      color: var(--text-muted);
      font-size: var(--fs-sm);
    }
    .error {
      color: var(--err);
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.loadPanes();
    void this.complete();
  }

  protected async firstUpdated(): Promise<void> {
    const field = this.field();
    await field?.updateComplete;
    field?.focus();
  }

  private field(): NsbTextField | null {
    return this.renderRoot.querySelector<NsbTextField>(".q nsb-text-field");
  }

  private async loadPanes(): Promise<void> {
    try {
      this.panes = (await workspaceSnapshot()).panes;
    } catch (err) {
      console.warn(`nanosb: palette could not read the workspace: ${toApiError(err).message}`);
    }
  }

  private async complete(): Promise<void> {
    const seq = ++this.seq;
    const query = this.query;
    try {
      const items = query.trim().startsWith("/") ? await paletteComplete(query) : [];
      if (seq !== this.seq) return;
      this.items = items;
      this.error = null;
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
    if (seq === this.seq) this.selected = 0;
  }

  groups(): PaletteGroupRows[] {
    return paletteGroups(this.query, this.items, this.panes, this.sandboxes, this.views, Date.now(), this.actions);
  }

  private setQuery(q: string): void {
    this.query = q;
    void this.complete();
  }

  /** Choose a row, unless its sandbox's state doesn't allow it now. */
  private pick(row: PaletteRow): void {
    if (!row.disabled) this.choose(row.action);
  }

  private choose(action: PaletteAction): void {
    if (action.kind === "fill") {
      this.setQuery(action.line);
      this.field()?.focus();
      return;
    }
    this.dispatchEvent(new CustomEvent<PaletteAction>("nsb-palette-action", { detail: action, bubbles: true, composed: true }));
  }

  private onKey(e: KeyboardEvent): void {
    const rows = this.groups().flatMap((g) => g.rows);
    if (e.key === "ArrowDown") {
      e.preventDefault();
      this.selected = rows.length === 0 ? 0 : (this.selected + 1) % rows.length;
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      this.selected = rows.length === 0 ? 0 : (this.selected - 1 + rows.length) % rows.length;
    } else if (e.key === "Enter") {
      e.preventDefault();
      const row = rows[this.selected];
      if (row) this.pick(row);
      else if (this.query.trim()) this.choose({ kind: "run", line: this.query.trim() });
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      this.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
    }
  }

  render() {
    const groups = this.groups();
    let index = 0;
    return html`<div role="dialog" aria-modal="true" aria-label="Command palette">
      <div class="q">
        <span class="caret">›</span>
        <!-- free text: a search or a /command line; a command's values are checked when it runs (Rust) -->
        <nsb-text-field
          label="Search sandboxes, run /commands"
          .value=${live(this.query)}
          @input=${(e: CustomEvent<ValueDetail>) => this.setQuery(e.detail.value)}
          @keydown=${(e: KeyboardEvent) => this.onKey(e)}
        ></nsb-text-field>
      </div>
      <div class="list" role="listbox">
        ${this.error ? html`<div class="error" role="alert">${this.error}</div>` : nothing}
        ${groups.length === 0 && !this.error ? html`<div class="empty">No matches. ↵ runs the line as typed.</div>` : nothing}
        ${groups.map(
          (g) => html`<div class="grp ${g.title === "Go to" || g.title === "Actions" ? "goto" : ""}">
            <div class="gl">${g.title}</div>
            ${g.rows.map((r) => {
              const i = index++;
              const on = i === this.selected;
              return html`<div
                class="it ${on ? "on" : ""}"
                role="option"
                aria-selected=${on}
                aria-disabled=${r.disabled ? "true" : nothing}
                title=${r.disabled ?? nothing}
                @mouseenter=${() => (this.selected = i)}
                @click=${() => this.pick(r)}
              >
                <code>${r.label}</code><span class="d">${r.detail}</span>${on && !r.disabled ? html`<span class="kbd">↵</span>` : nothing}
              </div>`;
            })}
          </div>`
        )}
      </div>
    </div>`;
  }
}

customElements.define("nsb-palette", NsbPalette);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-palette": NsbPalette;
  }
}
