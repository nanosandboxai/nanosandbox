// "What it gets" of the launch form without a DOM: one group for each kind of entry, and
// what the drawer's checklist does. Where the entries come from is the caller's.

import type { AddOnGets } from "./ipc/bindings/AddOnGets";
import type { AddOnGetsEntry } from "./ipc/bindings/AddOnGetsEntry";
import type { PlaceKind } from "./ipc/bindings/PlaceKind";

export type GetsKind = "skills" | "mcp" | "variables" | "artifacts";

/** One entry a sandbox can get. */
export interface GetsEntry {
  id: string;
  name: string;
  /** The line below its name in the checklist: a description, a variable, a size. */
  about?: string;
  /** Its value is secret. */
  secret?: boolean;
  /** Who gets it anyway, such as "given to all sandboxes". */
  given?: string;
  /** Why it can't be changed here. */
  held?: string;
  on: boolean;
  /** Of the ones with the same slot only one can be on: the entries that set one variable. */
  slot?: string;
  /** Why it can't be used. One that is on keeps this until it is left out. */
  problem?: string;
  /** Only for this sandbox: it is never in the checklist, only with the chosen ones. */
  own?: boolean;
  /** What it still needs from the user, such as "Connect"; `busy`: that is under way. */
  needs?: { label: string; busy?: boolean; off?: string };
}

/** What can be done in a group. What is left out has no button. */
export interface GetsCan {
  choose?: boolean;
  new?: boolean;
  import?: boolean;
  /** Files for this sandbox; in the checklist, or with `library` everywhere: files for the library. */
  upload?: boolean | "library";
  edit?: boolean;
}

export interface GetsGroup {
  kind: GetsKind;
  entries: readonly GetsEntry[];
  can: GetsCan;
  /** A line under the entries, when there are any that are on. */
  note?: string;
  /** Why the sandbox can't get this kind: only this line is shown then. */
  off?: string;
}

/** Detail of `nsb-gets`: what the user did in the group of `kind`. */
export type GetsEvent =
  /** The checklist's choice: these are on, the others off. */
  | { do: "use"; kind: GetsKind; ids: string[] }
  | { do: "leave" | "edit" | "act"; kind: GetsKind; id: string }
  | { do: "new" | "import"; kind: GetsKind }
  /** `library`: from the checklist, so for the library and not only for this sandbox. */
  | { do: "upload"; kind: GetsKind; library: boolean };

/** `groups` as the core or a place answers them. `makes`: the kinds that a new entry can be made of here. */
export function groupsOf(groups: readonly AddOnGets[], makes: readonly PlaceKind[] = []): GetsGroup[] {
  const made = (kind: GetsKind): GetsCan => (!makes.includes(kind) ? {} : kind === "artifacts" ? { upload: "library" } : { new: true });
  const said = (e: AddOnGetsEntry) => ({ about: e.about ?? undefined, given: e.given ?? undefined, slot: e.slot ?? undefined, held: e.held ?? undefined });
  return groups.map(({ kind, off, entries }) => ({ kind, off: off ?? undefined, can: { choose: entries.length > 0, ...made(kind) }, entries: entries.map((e) => ({ ...e, ...said(e) })) }));
}

/** What `done` ticks or unticks, only where it is another choice than `groups` have. */
export function changedBy(groups: readonly AddOnGets[], done: GetsEvent): Record<string, boolean> {
  if (done.do === "leave") return { [done.id]: false };
  if (done.do !== "use") return {};
  const entries = groups.find((g) => g.kind === done.kind)?.entries ?? [];
  return Object.fromEntries(entries.filter((e) => e.on !== done.ids.includes(e.id)).map((e) => [e.id, !e.on]));
}

/** The words of a kind. */
export const GETS_WORDS: Readonly<Record<GetsKind, { name: string; one: string; make: string; bring: string }>> = {
  skills: { name: "Skills", one: "skill", make: "New skill", bring: "Catalog or file" },
  mcp: { name: "MCP servers", one: "server", make: "New server", bring: "Catalog or file" },
  variables: { name: "Secrets & variables", one: "entry", make: "New entry", bring: "Import .env" },
  artifacts: { name: "Artifacts", one: "file", make: "", bring: "" }
};

/** The checklist has a search field from this many entries on. */
export const SEARCH_FROM = 9;

const listed = (group: GetsGroup) => group.entries.filter((e) => !e.own);

/** "2 of 5", "none yet", "2 of 5, 1 only here". */
export function getsCount(group: GetsGroup): string {
  const all = listed(group);
  const own = group.entries.length - all.length;
  const mine = all.length > 0 ? `${all.filter((e) => e.on).length} of ${all.length}` : own > 0 ? "" : "none yet";
  return [mine, own > 0 ? `${own} only here` : ""].filter((t) => t !== "").join(", ");
}

/** What was ticked in the checklist but not used yet: on or off by id. */
export type Draft = Readonly<Record<string, boolean>>;

export const isOn = (e: GetsEntry, draft: Draft): boolean => draft[e.id] ?? e.on;

/** `draft` with `id` ticked or not. Ticking one takes the place of the other one in its slot. */
export function tickDraft(entries: readonly GetsEntry[], draft: Draft, id: string, on: boolean): Draft {
  const slot = entries.find((e) => e.id === id)?.slot;
  const others = on && slot !== undefined ? entries.filter((e) => e.id !== id && e.slot === slot && isOn(e, draft)) : [];
  return { ...draft, ...Object.fromEntries(others.map((e) => [e.id, false])), [id]: on };
}

/** The entry whose place `e` would take, or undefined. */
export function replaces(entries: readonly GetsEntry[], draft: Draft, e: GetsEntry): GetsEntry | undefined {
  return e.slot === undefined || isOn(e, draft) ? undefined : entries.find((o) => o.id !== e.id && o.slot === e.slot && isOn(o, draft));
}

/** The ids that are on with `draft`, without what is only for this sandbox. */
export function chosenIds(group: GetsGroup, draft: Draft = {}): string[] {
  return listed(group)
    .filter((e) => isOn(e, draft))
    .map((e) => e.id);
}

/** The entries of the checklist that `query` finds. */
export function findEntries(group: GetsGroup, query: string): GetsEntry[] {
  const q = query.trim().toLowerCase();
  return listed(group).filter((e) => q === "" || `${e.name} ${e.about ?? ""}`.toLowerCase().includes(q));
}

/** `ids` as picks: each entry whose tick is another one than before is ticked with `tick`, the ones that go off first. */
export function usePicks<P>(before: ReadonlySet<string>, ids: readonly string[], picks: P, tick: (picks: P, id: string, on: boolean) => P): P {
  const off = [...before].filter((id) => !ids.includes(id));
  const on = ids.filter((id) => !before.has(id));
  return on.reduce((p, id) => tick(p, id, true), off.reduce((p, id) => tick(p, id, false), picks));
}
