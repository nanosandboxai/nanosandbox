// The sandboxes of an add-on's places (docs/desktop-addons.md) beside this
// computer's in the Sandboxes list.
import type { AddOnAct } from "./ipc/bindings/AddOnAct";
import type { AddOnLook } from "./ipc/bindings/AddOnLook";
import type { AddOnPlace } from "./ipc/bindings/AddOnPlace";
import type { AddOnSandbox } from "./ipc/bindings/AddOnSandbox";
import type { AgentSession } from "./ipc/bindings/AgentSession";
import type { BarIconName } from "./components/icons";
import { shortList } from "./bulk";
import { duration } from "./format";
import type { SandboxFilter } from "./sandboxes";

/** A sandbox and the place it runs in. */
export interface PlaceRow {
  /** Its row's key: no sandbox of this computer has a `/` in its name. */
  key: string;
  place: AddOnPlace;
  box: AddOnSandbox;
}

export function placeRows(places: readonly AddOnPlace[]): PlaceRow[] {
  return places.flatMap((place) => place.sandboxes.map((box) => ({ key: `${place.id}/${box.id}`, place, box })));
}

const down = ({ box }: PlaceRow): boolean => box.state === "stopped" || box.state === "error";

/** The filters and the search of {@link filterRows}, for these. */
export function filterPlaceRows(rows: readonly PlaceRow[], filter: SandboxFilter, query: string): PlaceRow[] {
  const q = query.trim().toLowerCase();
  return rows.filter((r) => {
    if (filter === "running" && (down(r) || r.box.state === "starting")) return false;
    if (filter === "stopped" && !down(r)) return false;
    if (filter === "agents" && r.box.agent === null) return false;
    return [r.box.name, r.box.agent, r.box.project, r.box.branch, r.place.name].some((t) => t?.toLowerCase().includes(q));
  });
}

export function placesRunning(rows: readonly PlaceRow[]): number {
  return rows.filter((r) => r.box.state === "running").length;
}

/** When it ends by itself. */
export function placeEnds({ box }: PlaceRow, now: number): string | null {
  if (box.ends_ms === null || box.state === "stopped" || box.state === "error") return null;
  return box.ends_ms > now ? `Ends in ${duration(box.ends_ms - now)}` : "Ending";
}

/** The line under a row's agent: only what the person should know or do. None for a sandbox that is well. */
export function placeLine(row: PlaceRow): string | null {
  const { note } = row.box;
  return note && note.toLowerCase() !== placeState(row).text ? note : null;
}

type PlaceIcon = "lock" | "play" | "stop" | "trash" | "term" | "pause" | "plus" | "lines" | "folder" | "diff" | "open" | "reset" | "chat" | "file";

export const PLACE_ACT: Record<AddOnAct, { label: string; doing: string; icon: PlaceIcon }> = {
  start: { label: "Start", doing: "Starting", icon: "play" },
  stop: { label: "Stop", doing: "Stopping", icon: "stop" },
  remove: { label: "Delete", doing: "Deleting", icon: "trash" },
  pause: { label: "Pause", doing: "Pausing", icon: "pause" },
  resume: { label: "Resume", doing: "Resuming", icon: "play" },
  restart: { label: "Restart", doing: "Restarting", icon: "reset" },
  retry: { label: "Start again:", doing: "Starting again:", icon: "reset" },
  extend: { label: "Add 1 hour to", doing: "Adding time to", icon: "plus" },
  terminal: { label: "Open terminal of", doing: "Opening the terminal of", icon: "term" },
  shell: { label: "Open a shell in", doing: "Opening a shell in", icon: "term" },
  logs: { label: "Show logs of", doing: "Opening the logs of", icon: "lines" },
  files: { label: "Show files of", doing: "Opening the files of", icon: "folder" },
  changes: { label: "Show changes of", doing: "Opening the changes of", icon: "diff" },
  sessions: { label: "Show sessions of", doing: "Reading the sessions of", icon: "chat" },
  outputs: { label: "Show outputs of", doing: "Reading the outputs of", icon: "file" },
  artifacts: { label: "Show artifacts of", doing: "Reading the artifacts of", icon: "file" },
  gets: { label: "Show what is given to", doing: "Reading what is given to", icon: "file" },
  usage: { label: "Show the usage of", doing: "Reading the usage of", icon: "lines" },
  pull_request: { label: "Create a pull request of", doing: "Creating a pull request of", icon: "diff" },
  allow: { label: "Allow access to", doing: "Asking for access to", icon: "lock" },
  page: { label: "Open on the web:", doing: "Opening on the web:", icon: "open" }
};

/** The title of the message when `act` with `name` failed. */
export function actFailed(act: AddOnAct, name: string): string {
  if (act === "extend") return `Could not add time to ${name}`;
  if (act === "remove") return `Could not delete ${name}`;
  return act === "page" || act === "allow" ? `Could not open the page of ${name}` : `Could not ${act} ${name}`;
}

/** What a Workspace pane shows of a sandbox in a place. */
export type PlaceView = "agent" | "shell" | "files" | "logs";

export const PLACE_VIEWS: readonly { value: PlaceView; label: string; icon: BarIconName; act: AddOnAct }[] = [
  { value: "agent", label: "Agent", icon: "chat", act: "terminal" },
  { value: "shell", label: "Shell", icon: "term", act: "shell" },
  { value: "files", label: "Files", icon: "folder", act: "files" },
  { value: "logs", label: "Logs", icon: "lines", act: "logs" }
];

/** The view that `act` opens in the Workspace; null when it is something to do. */
export function viewOf(act: AddOnAct): PlaceView | null {
  return PLACE_VIEWS.find((v) => v.act === act)?.value ?? null;
}

const ROW_ACTS: readonly AddOnAct[] = ["allow", "pause", "resume", "start", "stop", "remove"];

/** The buttons of its row in the list: one that opens it, and what is done with it. The rest is in the Workspace. */
export function rowActs({ box }: PlaceRow): AddOnAct[] {
  const opens = PLACE_VIEWS.map((v) => v.act).find((act) => box.can.includes(act));
  return [...(opens ? [opens] : []), ...ROW_ACTS.filter((act) => box.can.includes(act))];
}

/** Its state in a word, and the class of its dot. */
export function placeState({ box }: PlaceRow): { text: string; dot: "" | "w" | "i" | "e" } {
  if (box.paused) return { text: "paused", dot: "w" };
  const dot = { starting: "w", running: "", stopping: "w", stopped: "i", error: "e" } as const;
  return { text: box.state, dot: dot[box.state] };
}

/** Whether it can be deleted now, by what the add-on says. */
export const placeDeletable = ({ box }: PlaceRow): boolean => box.can.includes("remove");

/** It has stopped or failed, and can be deleted. */
export const placeEnded = (row: PlaceRow): boolean => down(row) && placeDeletable(row);

/** Its name where others of the same name may stand beside it. */
export const placeLabel = ({ place, box }: PlaceRow): string => `${box.name} in ${place.name}`;

/** What becomes of `rows` when they are deleted, one part for each place. */
export function placeLosses(rows: readonly PlaceRow[]): { title: string; text: string }[] {
  return [...new Set(rows.map((r) => r.place))].map((place) => {
    const here = rows.filter((r) => r.place === place);
    const up = here.filter((r) => !down(r)).map((r) => r.box.name);
    const ends = up.length === 0 ? "" : ` ${shortList(up)} ${up.length === 1 ? "has not stopped: what runs in it is" : "have not stopped: what runs in them is"} ended, and files that are only in ${up.length === 1 ? "it" : "them"} can be lost. Push the work you want to keep first.`;
    return { title: `In ${place.name}`, text: `${shortList(here.map((r) => r.box.name))} ${here.length === 1 ? "is removed with its" : "are removed with their"} state.${ends}` };
  });
}

/** The question before a stop: a place keeps the sandbox, but not always the files in it. */
export function stopQuestion({ place, box }: PlaceRow): { title: string; body: string; label: string } {
  return {
    title: `Stop ${box.name} in ${place.name}?`,
    body: "What runs in it is ended, and files that are only in the sandbox can be lost. Push the work you want to keep first.",
    label: "Stop"
  };
}

export function restartQuestion({ box }: PlaceRow): { title: string; body: string; label: string } {
  return {
    title: `Restart ${box.name}?`,
    body: "The sandbox stops and starts again. What the agent is doing now ends, and files that are only in the sandbox can be lost. Push the work you want to keep first.",
    label: "Restart"
  };
}

export function removeQuestion({ place, box }: PlaceRow): { title: string; body: string; label: string } {
  return {
    title: `Delete ${box.name} from ${place.name}?`,
    body: `${box.state === "stopped" || box.state === "error" ? "" : "It has not stopped: what runs in it is ended. "}It is deleted with its state. This cannot be undone.`,
    label: "Delete"
  };
}

/** There is one agent in a sandbox: it starts again for another conversation. */
export function conversationQuestion({ box }: PlaceRow, session: AgentSession | null): { title: string; body: string; label: string } {
  return {
    title: session ? `Continue “${session.title}”?` : "Start a new session?",
    body: `The agent in ${box.name} starts again with it. What it does now is stopped; its current session stays saved.`,
    label: session ? "Continue" : "Start"
  };
}

/** Asks the shell to show a sandbox of a place in the Workspace. */
export const OPEN_PLACE_EVENT = "nsb-open-place";

export interface OpenPlaceDetail {
  key: string;
  view: PlaceView;
}

/** What a pane or the panel wants done with its sandbox (`nsb-place-act`). */
export interface PlaceActDetail {
  row: PlaceRow;
  act: AddOnAct;
}

/** The panel wants a view of the pane shown (`nsb-place-open`), and in it a file. */
export interface PlaceOpenDetail {
  row: PlaceRow;
  view: PlaceView;
  file: { title: string; look: AddOnLook } | null;
}

/** A changed file of one of its repositories. */
export interface PlaceChange {
  repository: string;
  file: string;
}

/** The diff of a changed file is wanted beside the panel, or null: closed (`nsb-place-diff`). */
export interface PlaceDiffDetail {
  row: PlaceRow;
  change: PlaceChange | null;
  /** The keyboard goes back to the file's row in the panel. */
  refocus: boolean;
}

/** The panel wants the agent to go on with a saved conversation, or null: with a new one (`nsb-place-conversation`). */
export interface PlaceConversationDetail {
  row: PlaceRow;
  session: AgentSession | null;
}
