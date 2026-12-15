import { LitElement, css, html, nothing } from "lit";
import type { SessionList } from "../ipc/bindings/SessionList";
import { paneSessions } from "../ipc/client";
import { SWITCH_NOTE, START_NOTE, sessionMeta } from "../conversations";
import { errorText } from "../errors";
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
 * skeleton while it loads and a line when there are none. Choosing fires
 * `nsb-conversation` (detail: {@link ConversationChoice}) and closes;
 * closing fires `close`. `stopped`: the pane's sandbox is not running
 * (Resume starts it), so no conversation is current. Titles are user
 * text: shown, never logged.
 */
export class NsbConversations extends LitElement {
  static properties = {
    paneId: { type: Number },
    open: { type: Boolean },
    stopped: { type: Boolean },
    list: { state: true },
    error: { state: true }
  };

  paneId = -1;
  open = false;
  stopped = false;
  /** The answer of `pane_sessions` (null while it loads). */
  list: SessionList | null = null;
  /** Why the list could not be read. */
  error: string | null = null;
  /** The latest load; an older one that answers later is dropped. */
  private seq = 0;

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
        font-size: 12.5px;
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

  protected updated(changed: Map<PropertyKey, unknown>): void {
    if ((changed.has("open") || changed.has("paneId")) && this.open) void this.load();
  }

  /** Read the pane's conversations again. */
  async load(): Promise<void> {
    const seq = ++this.seq;
    const id = this.paneId;
    this.list = null;
    this.error = null;
    try {
      const list = await paneSessions(id);
      if (seq === this.seq) this.list = list;
    } catch (err) {
      if (seq === this.seq) this.error = errorText(err);
    }
  }

  private choose(sessionId: string | null): void {
    this.dispatchEvent(new CustomEvent<ConversationChoice>("nsb-conversation", { detail: { sessionId }, bubbles: true, composed: true }));
    this.close();
  }

  private close(): void {
    this.seq++;
    this.dispatchEvent(new CustomEvent("close"));
  }

  private renderBody() {
    if (this.error !== null) return html`<p class="note" role="alert">Could not read the conversations: ${this.error}</p>`;
    const list = this.list;
    if (list === null)
      return html`<div aria-busy="true" aria-label="Loading conversations">
        ${[60, 45, 52].map((w) => html`<div class="sk"><nsb-skeleton style="width:${w}%"></nsb-skeleton><nsb-skeleton style="width:25%"></nsb-skeleton></div>`)}
      </div>`;
    if (!list.supported) return html`<p class="note">This agent can't open a saved conversation.</p>`;
    if (!list.readable) return html`<p class="note" role="alert">Couldn't read the agent's saved conversations. Try again.</p>`;
    if (list.sessions.length === 0) return html`<p class="note">No saved conversations in this sandbox yet.</p>`;
    const now = Date.now();
    const current = this.stopped ? null : list.current;
    return html`${list.sessions.map((s) => {
      const isCurrent = s.id === current;
      return html`<nsb-row data-session=${s.id}>
        <span slot="label" class="title"><span title=${s.title}>${s.title}</span>${isCurrent ? html`<nsb-chip tone="info">Current</nsb-chip>` : nothing}</span>
        <span slot="help">${sessionMeta(s, now)}</span>
        <nsb-button size="sm" label="Resume ${s.title}" ?disabled=${isCurrent} @click=${() => this.choose(s.id)}>Resume</nsb-button>
      </nsb-row>`;
    })}`;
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
