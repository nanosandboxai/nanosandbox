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
