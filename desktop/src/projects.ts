// The projects of this app: a name that gathers sandboxes, with the folders and the Git
// repositories that a new one of them can start with. What is known of them
// (`knowProjects`) gives each its name everywhere.
import type { ReactiveController, ReactiveControllerHost } from "lit";
import type { AddOnPlace } from "./ipc/bindings/AddOnPlace";
import type { AddOnProject } from "./ipc/bindings/AddOnProject";
import type { ProjectEntry } from "./ipc/bindings/ProjectEntry";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import { isMac } from "./keymap";
import type { PlaceRow } from "./places";

export const PROJECTS_SOURCE = "projects";

/** What this computer is called. */
export function thisComputer(): string {
  return isMac() ? "This Mac" : "This computer";
}

/** Where a sandbox of this computer runs, in a sentence. */
export function onThisComputer(): string {
  return thisComputer().replace("This", "on this");
}

/** The place of an add-on that a project's new sandboxes run in. */
export interface Away {
  place: string;
  /** The place's name. */
  name: string;
  /** The project's id there. */
  project: string;
  /** Which state of it is shown; it goes back with a change. Null: it can't be changed here. */
  revision: string | null;
  /** The agent chosen for it there. */
  agent: string | null;
  /** The branch that work is based on, by a repository's address. */
  branches: Readonly<Record<string, string>>;
  /** Why it can't be used now, or null. */
  off: string | null;
  /** The place has no such project any more. */
  gone: boolean;
}

/** A project of this computer, or one that is away in a place. */
export interface Project extends ProjectEntry {
  away?: Away;
}

function awayAt(place: AddOnPlace, its: AddOnProject): Away {
  const branches = Object.fromEntries(its.repositories.flatMap((r) => (r.branch ? [[r.address, r.branch]] : [])));
  return { place: place.id, name: place.name, project: its.id, revision: its.revision, agent: its.agent, branches, off: place.off ?? place.projects_old ?? null, gone: false };
}

function withIts(entry: ProjectEntry, place: AddOnPlace, its: AddOnProject): Project {
  return {
    ...entry,
    name: its.name,
    repositories: its.repositories.map(({ address }) => ({ address, name: repositoryName(address), copy: null })),
    last_used_ms: Math.max(entry.last_used_ms, its.last_used_ms ?? 0),
    away: awayAt(place, its)
  };
}

/** A project of this computer that moved to a place, as that place has it now. */
function moved(entry: ProjectEntry, at: NonNullable<ProjectEntry["moved"]>, places: readonly AddOnPlace[]): Project {
  const place = places.find((p) => p.id === at.place);
  const its = place?.projects?.find((p) => p.id === at.project);
  if (place && its) return withIts(entry, place, its);
  const name = place?.name ?? at.place;
  const off = !place ? `${name} can't be used now.` : (place.off ?? place.projects_old ?? null);
  const unread = place && !place.projects ? `The projects in ${name} aren't read yet.` : null;
  const gone = off === null && unread === null;
  return { ...entry, repositories: [], away: { place: at.place, name, project: at.project, revision: null, agent: null, branches: {}, off: off ?? unread ?? `${name} doesn't have this project any more.`, gone } };
}

/** The projects of this computer and of the places in one list, the last used first. */
export function joinProjects(here: readonly ProjectEntry[], places: readonly AddOnPlace[]): Project[] {
  const own = here.map((p) => (p.moved ? moved(p, p.moved, places) : p));
  const listed = new Set(here.flatMap((p) => (p.moved ? [`${p.moved.place}/${p.moved.project}`] : [])));
  const theirs = places.flatMap((place) =>
    (place.projects ?? [])
      .filter((p) => !listed.has(`${place.id}/${p.id}`))
      .map((p) => withIts({ id: `${place.id}/${p.id}`, name: p.name, folders: [], repositories: [], last_used_ms: 0 }, place, p))
  );
  return [...own, ...theirs].sort((a, b) => b.last_used_ms - a.last_used_ms);
}

/** The id of a project of this computer; one of a place, `<place>/<its id there>`, is null. */
export function idHere(id: string | null): string | null {
  return id !== null && /^[\w-]+\/[\w-]+$/.test(id) ? null : id;
}

/** The project of `projects` that a place's sandbox is of. */
export function projectOfPlaceRow({ place, box }: PlaceRow, projects: readonly Project[] = knownProjects()): Project | undefined {
  return box.project_id ? projects.find((p) => p.away?.place === place.id && p.away.project === box.project_id) : undefined;
}

/** A project as the Projects page shows it. */
export interface ProjectRow extends Project {
  /** The names of its sandboxes on this computer. */
  sandboxes: string[];
  /** Its sandboxes in a place. */
  boxes: PlaceRow[];
  /** The app or the CLI knows it; else only its sandboxes name it. */
  known: boolean;
}

/** The known projects, the last ones read; null before the first time. */
let known: readonly Project[] | null = null;
const listeners = new Set<() => void>();

/** Keep what was read, and draw the names again where one changed. */
export function knowProjects(projects: readonly Project[]): void {
  const names = (list: readonly Project[]) => JSON.stringify(list.map((p) => [p.id, p.name]));
  const changed = names(projects) !== names(known ?? []);
  known = projects;
  if (changed) for (const tell of listeners) tell();
}

/** Re-renders `host` when a project's name changes: `new ProjectNames(this)`. */
export class ProjectNames implements ReactiveController {
  private readonly tell: () => void;

  constructor(host: ReactiveControllerHost) {
    this.tell = () => host.requestUpdate();
    host.addController(this);
  }

  hostConnected(): void {
    listeners.add(this.tell);
  }

  hostDisconnected(): void {
    listeners.delete(this.tell);
  }
}

/** The known projects, the last used first. */
export function knownProjects(): readonly Project[] {
  return known ?? [];
}

const bare = (path: string) => path.replace(/[\\/]+$/, "") || path;

/** The project `id` in `projects`. */
export function projectAt(id: string | null | undefined, projects: readonly Project[] = knownProjects()): Project | undefined {
  return id ? projects.find((p) => bare(p.id) === bare(id)) : undefined;
}

/** A project's own name; a folder that is in no list is called like itself (`/code/app/` and `C:\code\app` → `app`). */
export function projectName(id: string): string {
  return projectAt(id)?.name || folderName(id);
}

/** The last part of a path. */
export function folderName(path: string): string {
  return bare(path).split(/[\\/]/).pop() || path;
}

/** Where the sandboxes without a project are listed. */
export const UNCATEGORIZED = "Uncategorized";

/**
 * The id of a sandbox's project, or null. One from before doesn't say it, and is of the project of its
 * folder; `…/uncategorized/<its name>` (`uncategorized.rs`) is no project. One of a project that was
 * deleted has none any more; `projects`: those there are, null while they aren't read.
 */
export function projectOf(row: Pick<SandboxRow, "name" | "project" | "project_id">, projects: readonly Project[] | null = known): string | null {
  const id = row.project_id;
  if (id !== null) return id !== "" && (projects === null || isHere(id) || projectAt(id, projects)) ? id : null;
  const [name, parent] = (row.project ?? "").split(/[\\/]/).reverse();
  return row.project && !(parent === "uncategorized" && name === row.name) ? row.project : null;
}

/** The names of the several repositories a sandbox has clones of; none when it has one, or none. */
export function repositoriesOf(row: Pick<SandboxRow, "labels">): string[] {
  try {
    const all: unknown = JSON.parse(row.labels["nanosb.repositories"] ?? "[]");
    return Array.isArray(all) ? all.filter((r): r is string => typeof r === "string") : [];
  } catch {
    return [];
  }
}

/** Whether a repository is a folder of this computer, not one with an address. */
export function isHere(address: string): boolean {
  return /^(\/|~|[A-Za-z]:[\\/])/.test(address);
}

/** A repository's address as the pages show it: without `https://` and `.git`. */
export function shortAddress(address: string): string {
  return address.replace(/^https:\/\//, "").replace(/\.git\/?$/, "");
}

/** `owner/repository` of an address, or the folder's name (`project_list.rs` `repository_name`). */
export function repositoryName(address: string): string {
  if (isHere(address)) return folderName(address);
  const parts = address.replace(/^\w+:\/\//, "").replace(/\/+$/, "").split(/[/:]/).filter(Boolean);
  return parts.slice(Math.max(1, parts.length - 2)).join("/").replace(/\.git$/, "") || address;
}

/** The known projects in their order, then the folders that only sandboxes name. */
export function projectRows(projects: readonly Project[], sandboxes: readonly SandboxRow[], boxes: readonly PlaceRow[] = []): ProjectRow[] {
  const names = new Map<string, string[]>();
  for (const s of sandboxes) {
    const of = projectOf(s, projects);
    const project = projectAt(of, projects)?.id ?? of;
    if (project) names.set(project, [...(names.get(project) ?? []), s.name]);
  }
  const rows = projects.map((p) => ({ ...p, sandboxes: names.get(p.id) ?? [], boxes: boxes.filter((b) => projectOfPlaceRow(b, projects)?.id === p.id), known: true }));
  const listed = new Set<string>(projects.map((p) => p.id));
  const others = [...names]
    .filter(([id]) => !listed.has(id))
    .map(([id, own]) => ({ id, name: projectName(id), folders: [], repositories: [], last_used_ms: 0, sandboxes: own, boxes: [], known: false }));
  return [...rows, ...others];
}

/** The sandboxes without a project, also those of a place. */
export function uncategorized(sandboxes: readonly SandboxRow[], boxes: readonly PlaceRow[] = [], projects: readonly Project[] = knownProjects()): string[] {
  return [...sandboxes.filter((s) => projectOf(s, projects) === null).map((s) => s.name), ...boxes.filter((b) => !projectOfPlaceRow(b, projects)).map((b) => b.box.name)];
}

/** Why a project can't be changed here, or null when it can. */
export function fixedBy({ away, known }: ProjectRow): string | null {
  if (!away) return known ? null : "Launch an agent in it first";
  return away.off ?? (away.revision === null ? `Change it in ${away.name}'s web app` : null);
}

/**
 * Why a project can't be deleted, or null when it can. The sandboxes of a deleted one go on
 * without a project; but a folder that is a project by its path would be there again with them.
 */
export function keptBy(row: ProjectRow): string | null {
  if (row.away?.gone) return null;
  const n = row.sandboxes.length;
  if (row.away || !isHere(row.id) || n === 0) return fixedBy(row);
  return `${n === 1 ? "A sandbox works" : `${n} sandboxes work`} in this folder. Remove ${n === 1 ? "that sandbox" : "them"} first.`;
}

/** What the person agrees to when they delete a project. */
export function deleteText(row: ProjectRow): string {
  const n = row.sandboxes.length + row.boxes.length;
  const here = thisComputer().replace("This", "this");
  const go = n === 0 ? "" : ` Its ${n === 1 ? "sandbox goes" : `${n} sandboxes go`} on, under ${UNCATEGORIZED}.`;
  if (!row.away || row.away.gone) return `Its folders and repositories stay on ${here}. Only the project is deleted.${go}`;
  const boxes = row.boxes.length === 0 ? "" : ` Its ${row.boxes.length === 1 ? "sandbox" : `${row.boxes.length} sandboxes`} there go${row.boxes.length === 1 ? "es" : ""} on, without a project.`;
  const stays = row.moved ? ` On ${here} the project stays with its folders, and you can use it here again.` : "";
  return `It is deleted in ${row.away.name}, for all your devices. This can't be undone.${boxes}${stays}`;
}

/** Whether two addresses are of the same repository, over https or ssh (`git_project.rs` `same`). */
export function sameRepository(a: string, b: string): boolean {
  const key = (v: string) =>
    isHere(v)
      ? bare(v)
      : v
          .replace(/^\w+:\/\//, "")
          .replace(/^[^/@]*@/, "")
          .replace(/^([^/:]+)(?::\d+(?=\/))?[:/]+/, "$1/")
          .replace(/(\.git)?\/*$/, "")
          .toLowerCase();
  return key(a) === key(b);
}
