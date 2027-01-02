// What a launch form on this computer chooses from the library. Nothing is ticked before the
// person does so: an entry that sandboxes get by default, or that the project has, is only
// offered first. Creation (Rust) adds the defaults by itself, so the form names each one that is
// not ticked as left out. Pure: no DOM, no IPC.
import { startsWith } from "./artifacts";
import type { ArtifactEntry } from "./ipc/bindings/ArtifactEntry";
import type { ArtifactPicks } from "./ipc/bindings/ArtifactPicks";
import type { EntryPicks } from "./ipc/bindings/EntryPicks";

interface Default {
  id: string;
  name: string;
  default: boolean;
}

/** `entries` as the form ticks them: none is on by itself. */
export const unticked = <E extends Default>(entries: readonly E[]): E[] => entries.map((e) => ({ ...e, default: false }));

/** The same for files. */
export const untickedFiles = (entries: readonly ArtifactEntry[]): ArtifactEntry[] => entries.map((e) => ({ ...e, given: { to: "picked" } }));

/** `picks` as they are sent: what is ticked, and every other default left out. */
export function onlyPicked(entries: readonly Default[], picks: EntryPicks): EntryPicks {
  return { picked: picks.picked, excluded: entries.filter((e) => e.default && !picks.picked.includes(e.id)).map((e) => e.id) };
}

/** The same for files. */
export function onlyPickedFiles(entries: readonly ArtifactEntry[], picks: ArtifactPicks, project: string | null): ArtifactPicks {
  return { ...picks, excluded: entries.filter((e) => startsWith(e.given, project) && !picks.picked.includes(e.id)).map((e) => e.id) };
}

/** The entries of `fresh` that would go along by default and that the form, drawn from `shown`, did not have so. */
export function unseen<E extends { id: string }>(shown: readonly E[], fresh: readonly E[], goes: (e: E) => boolean): E[] {
  return fresh.filter((e) => goes(e) && !shown.some((s) => s.id === e.id && goes(s)));
}

/** Why the launch waits. */
export const newInLibrary = (names: readonly string[]): string =>
  `The library has something new for this launch: ${names.join(", ")}. It is not chosen. Look at What it gets and launch again.`;

/** The entries of the project first, then those for all projects, then the others. */
export function nearestFirst<E extends { given?: string }>(entries: readonly E[]): E[] {
  const far = (e: E) => (e.given === undefined ? 2 : e.given === GIVEN_ALL ? 1 : 0);
  return [...entries].sort((a, b) => far(a) - far(b));
}

export const GIVEN_ALL = "given to all projects";
export const GIVEN_PROJECT = "given to this project";
