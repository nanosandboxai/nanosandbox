import { LitElement, css, html, nothing } from "lit";
import { repeat } from "lit/directives/repeat.js";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import type { SessionList } from "../ipc/bindings/SessionList";
import type { AgentSession } from "../ipc/bindings/AgentSession";
import { paneSessionDelete } from "../ipc/client";
import { agentName } from "../mcp";
import {
  CANT_OPEN,
  CANT_READ,
  CONVERSATION_CHANGED_EVENT,
  DELETE_TITLE,
  NO_SESSIONS,
  PANEL_SESSIONS,
  UNSAVED_HELP,
  UNSAVED_TITLE,
  cantDeleteOpenTip,
  deleteBody,
  deleteLabel,
  inUseTip,
  openInTip,
  sessionMeta,
  shownSessions,
  switchLabel,
  type ConversationChangedDetail
} from "../conversations";
import { SessionsReader, restoreRowFocus, rowFocus, type RowFocus } from "../sessions-reader";
import { renderConfirmDialog, type Confirm } from "./confirm-dialog";
import { barIcon, barIconStyles, kitIcon } from "./icons";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/disclosure";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/skeleton";

/** Who reported a notification from here. */
const SOURCE = "sandbox-sessions";

/** Detail of `nsb-panel-conversation`: switch pane `paneId` to `sessionId` (null: a new one). */
export interface PanelConversationDetail {
  paneId: number;
  sessionId: string | null;
}

/**
 * The sandbox panel's Sessions section (sketch 3f, 3h, 3k): the pane's
 * saved conversations (`pane_sessions`), newest first, above Skills, in a
 * kit `nsb-disclosure` remembered as `panel.sessions` with New and Refresh on its
 * line. Each row: the title (one line, the full title as its tooltip), a
 * Current chip on the conversation the pane runs, the time and message
 * count, then two icon buttons:
 *
 * - **Attach** (`Switch <pane> to <title>`): fires `nsb-panel-conversation`
 *   (bubbling, composed; detail {@link PanelConversationDetail}); the
 *   Workspace hands it to the pane, which restarts its agent on it (as the
 *   Conversations sheet). Off on the Current row.
 * - **Delete** (`Delete <title>`): the kit danger confirm, then
 *   `pane_session_delete` and a notification. Off on the Current row of a
 *   running pane (its tooltip says why), and on a row the running agent
 *   wrote to since its session opened (`in_use`: an "In use" chip, the
 *   tooltip "<agent> is writing to this conversation"; Attach stays);
 *   hidden when the agent's store
 *   can't delete (`can_delete` false: a database store).
 *
 * A conversation the running agent has open and has not saved yet
 * (`unsaved`) is the first row: "New conversation", the Current chip,
 * "Saved after your first message", no buttons, not in the count.
 *
 * The newest {@link PANEL_SESSIONS} show, then Show all. Empty, with no
 * agent running: "No saved conversations yet."; an agent that can't open
 * one: "This agent can't open a saved conversation."; an unreadable store
 * or a failed read: "Couldn't read the conversations." with Try again (a
 * read nobody asked for keeps the last good list until three failed in a
 * row). Nothing saved while the pane loads: the skeleton. The
 * list follows the agent ({@link SessionsReader}: `app://pane-sessions`,
 * read only while `active`, the rows, Show all, an open confirm and the
 * focus kept); it is also read again on Refresh, on
 * `CONVERSATION_CHANGED_EVENT`, when `status` changes and when the view
 * shows again. Titles are user text: shown, never logged.
 */
export class NsbSandboxSessions extends LitElement {
  static properties = {
    paneId: { type: Number },
    paneName: {},
    agent: {},
    status: {},
    stopped: { type: Boolean },
    active: { type: Boolean },
    list: { state: true },
    failed: { state: true },
    all: { state: true },
    confirm: { state: true }
  };

  paneId = -1;
  /** The pane's name in labels ("Switch claude to …"). */
  paneName = "";
  /** The pane's agent (its `/add` name), for the delete confirm. */
  agent = "";
  /** Any value that changes when the pane starts or stops (its status kind): the list is read again. */
  status = "";
  /** The pane's sandbox is not running: no conversation is current, Attach starts it. */
  stopped = false;
  /** The view holding it shows; shown again, the list is read again. */
  active = true;
  /** The answer of `pane_sessions` (null while the first read runs). */
  list: SessionList | null = null;
  /** The last read failed. */
  failed = false;
  /** Show all instead of the newest {@link PANEL_SESSIONS}. */
  all = false;
  /** The delete waiting for its OK. */
  confirm: Confirm | null = null;
  private readonly reader = new SessionsReader({
    paneId: () => this.paneId,
    showing: () => this.active,
    got: (list) => {
      this.list = list;
      this.failed = false;
    },
    failed: (err) => {
      this.failed = true;
      console.info(`nanosb: conversations of pane ${this.paneId} not read: ${errorText(err)}`);
    }
  });
  /** The row button focused before this render. */
  private focusBefore: RowFocus | null = null;

  static styles = [
    boxSizing,
    barIconStyles,
    css`
      :host {
        display: flex;
        flex-direction: column;
        min-width: 0;
      }
      :host([hidden]) {
        display: none;
      }
      .rows {
        display: flex;
        flex-direction: column;
      }
      .it {
        display: flex;
        align-items: center;
        gap: 4px;
        min-width: 0;
        padding: 5px 0;
        border-top: 1px solid var(--border-subtle);
      }
      .it:first-child {
        border-top: 0;
      }
      .lab {
        flex: 1;
        min-width: 0;
        display: flex;
        flex-direction: column;
        gap: 1px;
      }
      .tl {
        display: flex;
        align-items: center;
        gap: 6px;
        min-width: 0;
      }
      .t {
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-size: var(--fs-sm);
        color: var(--text);
      }
      .why {
        display: inline-flex;
        flex: none;
      }
      .tl nsb-chip {
        flex: none;
      }
      .m {
        font-size: var(--fs-xs);
        color: var(--text-muted);
        white-space: nowrap;
      }
      .note {
        margin: 0;
        padding: 5px 0;
        font-size: var(--fs-sm);
        color: var(--text-muted);
      }
      .problem {
        display: flex;
        align-items: center;
        gap: 8px;
      }
      .all {
        align-self: flex-start;
        margin-top: 2px;
      }
      .sk {
        display: flex;
        flex-direction: column;
        gap: 4px;
        padding: 6px 0;
      }
    `
  ];

  private readonly onChanged = (e: Event): void => {
    if ((e as CustomEvent<ConversationChangedDetail>).detail.paneId === this.paneId) void this.load();
  };

  connectedCallback(): void {
    super.connectedCallback();
    window.addEventListener(CONVERSATION_CHANGED_EVENT, this.onChanged);
    void this.reader.connect();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    window.removeEventListener(CONVERSATION_CHANGED_EVENT, this.onChanged);
    this.reader.disconnect();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("paneId")) {
      this.list = null;
      this.all = false;
      this.confirm = null;
      this.failed = false;
    }
    this.focusBefore = changed.has("list") ? rowFocus(this.shadowRoot) : null;
  }

  protected updated(changed: Map<PropertyKey, unknown>): void {
    restoreRowFocus(this.shadowRoot, this.focusBefore, "nsb-icon-button.refresh");
    this.focusBefore = null;
    const shownAgain = changed.has("active") && this.active && changed.get("active") === false;
    if (changed.has("paneId") || (changed.has("status") && changed.get("status") !== undefined) || shownAgain) void this.load();
  }

  /** Read the pane's conversations again (once the read in flight is done; when the view shows). */
  load(): Promise<void> {
    return this.reader.changed();
  }

  /** {@link load}, asked for: a failure is shown at once. */
  private refresh(): void {
    void this.reader.refresh();
  }

  /** Switch the pane to a saved conversation, or to a new one (null). */
  private attach(id: string | null): void {
    this.dispatchEvent(
      new CustomEvent<PanelConversationDetail>("nsb-panel-conversation", {
        detail: { paneId: this.paneId, sessionId: id },
        bubbles: true,
        composed: true
      })
    );
  }

  private askDelete(s: AgentSession): void {
    const paneId = this.paneId;
    this.confirm = {
      title: DELETE_TITLE,
      body: deleteBody(s.title, agentName(this.agent), this.agent),
      label: "Delete",
      run: async () => {
        try {
          const list = await paneSessionDelete(paneId, s.id);
          if (paneId === this.paneId) {
            // A read begun before the delete still has the conversation.
            this.reader.drop();
            this.list = list;
            this.failed = false;
            if (list.partial) void this.load();
          }
          notify({ tone: "success", title: "Conversation deleted", detail: s.title, source: SOURCE });
        } catch (err) {
          notifyError("Could not delete the conversation", err, { source: SOURCE });
          if (paneId === this.paneId) void this.load();
        }
      }
    };
  }

  private confirmClosed(ok: boolean): void {
    const c = this.confirm;
    this.confirm = null;
    if (ok && c) void c.run();
  }

  private row(s: AgentSession, current: string | null, inUse: string[], canDelete: boolean, now: number) {
    const isCurrent = s.id === current;
    // Written since the pane's session opened: the agent may be on it (a /clear or /resume inside it).
    const busy = !isCurrent && inUse.includes(s.id);
    const pane = this.paneName;
    const deleteTip = isCurrent ? cantDeleteOpenTip(pane) : busy ? inUseTip(agentName(this.agent)) : null;
    return html`<div class="it" data-session=${s.id}>
      <span class="lab">
        <span class="tl"><span class="t" title=${s.title}>${s.title}</span>${isCurrent ? html`<nsb-chip tone="info">Current</nsb-chip>` : busy ? html`<nsb-chip class="in-use">In use</nsb-chip>` : nothing}</span>
        <span class="m">${sessionMeta(s, now)}</span>
      </span>
      <span class="why" title=${isCurrent ? openInTip(pane) : nothing}
        ><nsb-icon-button class="attach" size="sm" label=${switchLabel(pane, s.title)} tip="Continue" ?disabled=${isCurrent} @click=${() => this.attach(s.id)}
          >${barIcon("attach")}</nsb-icon-button
        ></span
      >
      ${canDelete
        ? html`<span class="why" title=${deleteTip ?? nothing}
            ><nsb-icon-button class="delete" size="sm" label=${deleteLabel(s.title)} tip="Delete" ?disabled=${deleteTip !== null} @click=${() => this.askDelete(s)}
              >${barIcon("trash")}</nsb-icon-button
            ></span
          >`
        : nothing}
    </div>`;
  }

  private renderBody() {
    const list = this.list;
    if (this.failed || (list && list.supported && !list.readable))
      return html`<div class="problem" role="alert">
        <p class="note">${(!this.failed && list?.why) || CANT_READ}</p>
        <nsb-button size="sm" variant="text" @click=${() => this.refresh()}>Try again</nsb-button>
      </div>`;
    // While the sandbox starts or the terminal attaches, nothing saved is no answer yet.
    const opening = this.status === "Loading" && list !== null && list.supported && list.sessions.length === 0 && !list.unsaved;
    if (list === null || opening)
      return html`<div class="sk" aria-busy="true" aria-label="Loading conversations">
        <nsb-skeleton style="width:60%"></nsb-skeleton><nsb-skeleton style="width:30%"></nsb-skeleton>
      </div>`;
    if (!list.supported) return html`<p class="note">${CANT_OPEN}</p>`;
    // A stopped pane runs no conversation (as the Conversations sheet).
    const unsaved = list.unsaved && !this.stopped;
    if (list.sessions.length === 0 && !unsaved) return html`<p class="note">${NO_SESSIONS}</p>`;
    const now = Date.now();
    const current = this.stopped ? null : list.current;
    const inUse = this.stopped ? [] : list.in_use;
    const more = list.sessions.length > PANEL_SESSIONS;
    return html`<div class="rows">
        ${unsaved
          ? html`<div class="it unsaved">
              <span class="lab">
                <span class="tl"><span class="t">${UNSAVED_TITLE}</span><nsb-chip tone="info">Current</nsb-chip></span>
                <span class="m">${UNSAVED_HELP}</span>
              </span>
            </div>`
          : nothing}
        ${repeat(
          shownSessions(list.sessions, this.all),
          (s) => s.id,
          (s) => this.row(s, current, inUse, list.can_delete, now)
        )}
      </div>
      ${more
        ? html`<nsb-button class="all" size="sm" variant="text" @click=${() => (this.all = !this.all)}
            >${this.all ? "Show fewer" : "Show all"}</nsb-button
          >`
        : nothing}`;
  }

  render() {
    const count = this.list?.supported && this.list.readable && !this.failed ? this.list.sessions.length : "";
    return html`<nsb-disclosure quiet heading="Sessions" .count=${count} persist="panel.sessions">${kitIcon("chat", "icon")}
        ${this.list?.supported ? html`<nsb-icon-button class="new" slot="actions" label="New conversation" tip="New" @click=${() => this.attach(null)}>${barIcon("plus")}</nsb-icon-button>` : nothing}
        <nsb-icon-button class="refresh" slot="actions" label="Refresh conversations" @click=${() => this.refresh()}
          >${barIcon("refresh")}</nsb-icon-button
        >
        ${this.renderBody()}
      </nsb-disclosure>
      ${renderConfirmDialog(this, this.confirm, (ok) => this.confirmClosed(ok))}`;
  }
}

customElements.define("nsb-sandbox-sessions", NsbSandboxSessions);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-sandbox-sessions": NsbSandboxSessions;
  }
}
