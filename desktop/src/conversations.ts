/**
 * The pane's conversation picker (*Conversations*, sessions.rs): how a saved
 * conversation's time and size read in its row.
 */
import type { AgentSession } from "./ipc/bindings/AgentSession";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/**
 * `ms` (epoch) relative to `now`: "just now", "3 min ago", "2 h ago",
 * "yesterday", "4 days ago", then the date ("Dec 3", with the year when it
 * is not this year's). A time in the future (a clock skew) is "just now".
 */
export function relativeTime(ms: number, now: number): string {
  const ago = now - ms;
  if (ago < MINUTE) return "just now";
  if (ago < HOUR) return `${Math.floor(ago / MINUTE)} min ago`;
  if (ago < DAY) return `${Math.floor(ago / HOUR)} h ago`;
  const days = Math.floor(ago / DAY);
  if (days === 1) return "yesterday";
  if (days < 7) return `${days} days ago`;
  const d = new Date(ms);
  const date = `${MONTHS[d.getMonth()]} ${d.getDate()}`;
  return d.getFullYear() === new Date(now).getFullYear() ? date : `${date}, ${d.getFullYear()}`;
}

/** A conversation's row help: its time, then its message count when the store has one ("3 min ago · 12 messages"). */
export function sessionMeta(s: Pick<AgentSession, "updated_ms" | "messages">, now: number): string {
  const when = s.updated_ms > 0 ? relativeTime(s.updated_ms, now) : "";
  const count = s.messages === null ? "" : `${s.messages} ${s.messages === 1 ? "message" : "messages"}`;
  return [when, count].filter((x) => x !== "").join(" · ");
}

/** The note under the sheet's heading. */
export const SWITCH_NOTE = "Switching restarts the agent in this pane. Your current conversation stays saved.";
/** What a stopped pane's sheet says instead: Resume starts the sandbox. */
export const START_NOTE = "Resume starts the sandbox on that conversation.";

// ---- the sandbox panel's Sessions section (sketch 3f, 3k) ----------------

/** How many conversations the panel lists before *Show all*. */
export const PANEL_SESSIONS = 10;

/** Fired on `window` (detail: {@link ConversationChangedDetail}) when a pane switched, started or reopened its conversation. */
export const CONVERSATION_CHANGED_EVENT = "nsb-pane-conversation-changed";

export interface ConversationChangedDetail {
  paneId: number;
}

/** Say that pane `paneId`'s conversation changed (the panel's Sessions reads its list again). */
export function conversationChanged(paneId: number): void {
  window.dispatchEvent(new CustomEvent<ConversationChangedDetail>(CONVERSATION_CHANGED_EVENT, { detail: { paneId } }));
}

/** The empty and problem lines of the list (the sheet and the panel). */
export const NO_SESSIONS = "No saved conversations yet.";
/** The row of an open conversation the agent has not saved yet (`SessionList.unsaved`): its title and its help line. */
export const UNSAVED_TITLE = "New conversation";
export const UNSAVED_HELP = "Saved after your first message";
export const CANT_OPEN = "This agent can't open a saved conversation.";
export const CANT_READ = "Couldn't read the conversations.";

/** Attach's accessible name and tooltip: "Switch claude to Parser refactor". */
export function switchLabel(pane: string, title: string): string {
  return `Switch ${pane} to ${title}`;
}

/** Delete's accessible name and tooltip. */
export function deleteLabel(title: string): string {
  return `Delete ${title}`;
}

/** Attach's tooltip on the conversation the pane runs. */
export function openInTip(pane: string): string {
  return `This conversation is open in ${pane}`;
}

/** Delete's tooltip on the conversation the running pane has open (it can't go). */
export function cantDeleteOpenTip(pane: string): string {
  return `Open in ${pane}: switch to another conversation to delete it`;
}

/** Agents whose conversation has sub-agent transcripts and to-dos beside its file (Claude Code's store). */
const CLAUDE_STORE = ["claude", "oh-my-claude"];

/**
 * The delete confirm's body (sketch 3k): the title, then what happens; for
 * Claude Code, that its sub-agent transcripts and to-dos for it stay.
 */
export function deleteBody(title: string, agentName: string, agent = ""): string {
  const extras = CLAUDE_STORE.includes(agent) ? " Its sub-agent transcripts and to-dos are not removed." : "";
  return `“${title}”. It is removed from ${agentName}'s saved conversations and can't be restored.${extras}`;
}

/** Delete's tooltip on a conversation the running agent wrote to since its session opened (`SessionList.in_use`). */
export function inUseTip(agentName: string): string {
  return `${agentName} is writing to this conversation`;
}

/** The delete confirm's title. */
export const DELETE_TITLE = "Delete this conversation?";

/** The newest `limit` of `sessions` (newest first already), or all of them. */
export function shownSessions<T>(sessions: T[], all: boolean, limit = PANEL_SESSIONS): T[] {
  return all ? sessions : sessions.slice(0, limit);
}
