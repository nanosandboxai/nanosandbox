// The projects of this app: a name that gathers sandboxes, with the folders and the Git
// repositories that a new one of them can start with. What is known of them
// (`knowProjects`) gives each its name everywhere.
import type { ReactiveController, ReactiveControllerHost } from "lit";
import type { ProjectEntry } from "./ipc/bindings/ProjectEntry";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";

export const PROJECTS_SOURCE = "projects";

/** A project as the Projects page shows it. */
export interface ProjectRow extends ProjectEntry {
  /** Its sandboxes' names. */
  sandboxes: string[];
  /** The app or the CLI knows it; else only its sandboxes name it. */
  known: boolean;
}

/** The known projects, the last ones read. */
let known: readonly ProjectEntry[] = [];
const listeners = new Set<() => void>();

/** Keep what was read, and draw the names again where one changed. */
export function knowProjects(projects: readonly ProjectEntry[]): void {
  const names = (list: readonly ProjectEntry[]) => JSON.stringify(list.map((p) => [p.id, p.name]));
  const changed = names(projects) !== names(known);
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
export function knownProjects(): readonly ProjectEntry[] {
  return known;
}

const bare = (path: string) => path.replace(/[\\/]+$/, "") || path;

/** The project `id` in `projects`. */
export function projectAt(id: string | null | undefined, projects: readonly ProjectEntry[] = known): ProjectEntry | undefined {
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
 * folder; `…/uncategorized/<its name>` (`uncategorized.rs`) is no project.
 */
export function projectOf(row: Pick<SandboxRow, "name" | "project" | "project_id">): string | null {
  if (row.project_id !== null) return row.project_id || null;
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
export function projectRows(projects: readonly ProjectEntry[], sandboxes: readonly SandboxRow[]): ProjectRow[] {
  const names = new Map<string, string[]>();
  for (const s of sandboxes) {
    const of = projectOf(s);
    const project = projectAt(of, projects)?.id ?? of;
    if (project) names.set(project, [...(names.get(project) ?? []), s.name]);
  }
  const rows = projects.map((p) => ({ ...p, sandboxes: names.get(p.id) ?? [], known: true }));
  const listed = new Set<string>(projects.map((p) => p.id));
  const others = [...names]
    .filter(([id]) => !listed.has(id))
    .map(([id, own]) => ({ id, name: projectName(id), folders: [], repositories: [], last_used_ms: 0, sandboxes: own, known: false }));
  return [...rows, ...others];
}

/** The sandboxes without a project. */
export function uncategorized(sandboxes: readonly SandboxRow[]): string[] {
  return sandboxes.filter((s) => projectOf(s) === null).map((s) => s.name);
}

/** Why a project can't be deleted, or null when it can. */
export function keptBy(row: ProjectRow): string | null {
  const n = row.sandboxes.length;
  if (n === 0) return null;
  return `${row.name} has ${n === 1 ? "a sandbox" : `${n} sandboxes`}. Remove ${n === 1 ? "it" : "them"} first.`;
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
