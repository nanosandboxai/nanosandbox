import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import type { AgentSession } from "../ipc/bindings/AgentSession";
import type { SessionList } from "../ipc/bindings/SessionList";
import { CANT_OPEN, SWITCH_NOTE, START_NOTE, UNSAVED_HELP, UNSAVED_TITLE, sessionMeta } from "../conversations";
import { errorText } from "../errors";
import { SessionsReader, restoreRowFocus, rowFocus, type RowFocus } from "../sessions-reader";
import { barIcon, barIconStyles } from "./icons";
import "@nanosandbox/ui/sheet";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/skeleton";

/** Detail of `nsb-conversation`: the conversation chosen, `null` for a new one. */
export interface ConversationChoice {
  sessionId: string | null;
}

/**
 * A pane's saved conversations (sketch 1f, `pane_sessions`): a kit sheet
 * with *New conversation* at the top right, the note, then one row per
 * conversation, newest first (title, Current chip, time and message
 * count, *Resume* at the row's right end; off on the current one), a
 * skeleton while it loads and a line when there are none. A conversation
 * the running agent has not saved yet (`unsaved`) is the first row ("New
 * conversation", Current, no button). While open the list follows the
 * agent ({@link SessionsReader}). Choosing fires
 * `nsb-conversation` (detail: {@link ConversationChoice}) and closes;
 * closing fires `close`. `stopped`: the pane's sandbox is not running
 * (Resume starts it), so no conversation is current. `loading`: the pane
 * starts, so with nothing saved the skeleton stays. Titles are user
 * text: shown, never logged.
 */
export class NsbConversations extends LitElement {
  static properties = {
    paneId: { type: Number },
    open: { type: Boolean },
    stopped: { type: Boolean },
    loading: { type: Boolean },
    list: { state: true },
    error: { state: true }
  };

  paneId = -1;
  open = false;
  stopped = false;
  /** The pane starts or attaches: nothing saved is no answer yet (the skeleton). */
  loading = false;
  /** The answer of `pane_sessions` (null while it loads). */
  list: SessionList | null = null;
  /** Why the list could not be read. */
  error: string | null = null;
  private readonly reader = new SessionsReader({
    paneId: () => this.paneId,
    showing: () => this.open,
    got: (list) => {
      this.list = list;
      this.error = null;
    },
    failed: (err) => {
      this.error = errorText(err);
    }
  });
  /** The row button focused before this render. */
  private focusBefore: RowFocus | null = null;

  static styles = [
    barIconStyles,
    css`
      :host {
        display: contents;
      }
      nsb-sheet {
        --sheet-width: min(560px, 92vw);
      }
      /* The header's free space goes before the button: it sits at the top right, by Close. */
      .meta {
        flex: 1;
        display: flex;
        justify-content: flex-end;
      }
      .title {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        min-width: 0;
        max-width: 100%;
        color: var(--text);
      }
      .title span {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }
      .note {
        margin: 12px 0;
        color: var(--text-muted);
        font-size: var(--fs-sm);
      }
      .sk {
        display: flex;
        flex-direction: column;
        gap: 6px;
        padding: 12px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .sk:first-child {
        border-top: 0;
      }
    `
  ];

  connectedCallback(): void {
    super.connectedCallback();
    void this.reader.connect();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.reader.disconnect();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    this.focusBefore = changed.has("list") ? rowFocus(this.shadowRoot) : null;
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    restoreRowFocus(this.shadowRoot, this.focusBefore, ".meta nsb-button");
    this.focusBefore = null;
    if ((changed.has("open") || changed.has("paneId")) && this.open) void this.load();
  }

  /** Read the pane's conversations from scratch (the sheet opened): the skeleton shows until they come. */
  load(): Promise<void> {
    this.reader.drop();
    this.list = null;
    this.error = null;
    return this.reader.refresh();
  }

  private choose(sessionId: string | null): void {
    this.dispatchEvent(new CustomEvent<ConversationChoice>("nsb-conversation", { detail: { sessionId }, bubbles: true, composed: true }));
    this.close();
  }

  private close(): void {
    this.reader.drop();
    this.dispatchEvent(new CustomEvent("close"));
  }

  private renderBody() {
    if (this.error !== null) return html`<p class="note" role="alert">Could not read the conversations: ${this.error}</p>`;
    const list = this.list;
    const opening = this.loading && list !== null && list.supported && list.readable && list.sessions.length === 0 && !list.unsaved;
    if (list === null || opening)
      return html`<div aria-busy="true" aria-label="Loading conversations">
        ${[60, 45, 52].map((w) => html`<div class="sk"><nsb-skeleton style="width:${w}%"></nsb-skeleton><nsb-skeleton style="width:25%"></nsb-skeleton></div>`)}
      </div>`;
    if (!list.supported) return html`<p class="note">${CANT_OPEN}</p>`;
    if (!list.readable) return html`<p class="note" role="alert">${list.why ?? "Couldn't read the agent's saved conversations. Try again."}</p>`;
    const unsaved = list.unsaved && !this.stopped;
    if (list.sessions.length === 0 && !unsaved) return html`<p class="note">No saved conversations in this sandbox yet.</p>`;
    const now = Date.now();
    const current = this.stopped ? null : list.current;
    const saved = (s: AgentSession) => {
      const isCurrent = s.id === current;
      return html`<nsb-row data-session=${s.id}>
        <span slot="label" class="title"><span title=${s.title}>${s.title}</span>${isCurrent ? html`<nsb-chip tone="info">Current</nsb-chip>` : nothing}</span>
        <span slot="help">${sessionMeta(s, now)}</span>
        <nsb-button size="sm" label="Resume ${s.title}" ?disabled=${isCurrent} @click=${() => this.choose(s.id)}>Resume</nsb-button>
      </nsb-row>`;
    };
    return html`${unsaved
      ? html`<nsb-row class="unsaved">
          <span slot="label" class="title"><span>${UNSAVED_TITLE}</span><nsb-chip tone="info">Current</nsb-chip></span>
          <span slot="help">${UNSAVED_HELP}</span>
        </nsb-row>`
      : nothing}${repeat(list.sessions, (s) => s.id, saved)}`;
  }

  render() {
    return html`<nsb-sheet heading="Conversations" sub=${this.stopped ? START_NOTE : SWITCH_NOTE} .open=${this.open} @close=${() => this.close()}>
      <span slot="meta" class="meta"
        ><nsb-button size="sm" @click=${() => this.choose(null)}><span slot="icon">${barIcon("plus")}</span>New conversation</nsb-button></span
      >
      ${this.open ? this.renderBody() : nothing}
    </nsb-sheet>`;
  }
}

customElements.define("nsb-conversations", NsbConversations);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-conversations": NsbConversations;
  }
}
