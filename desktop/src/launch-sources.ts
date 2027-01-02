// What a new sandbox starts with: folders or Git repositories, ticked from the ones of
// its project, or added only for it. Pure (no DOM, no IPC); the rules are `sources.rs`'s.
import type { NewAgentReq } from "./ipc/bindings/NewAgentReq";
import type { ProjectFolder } from "./ipc/bindings/ProjectFolder";
import type { ProjectRepository } from "./ipc/bindings/ProjectRepository";
import type { Sources } from "./ipc/bindings/Sources";
import { folderName, idHere, isHere, projectAt, repositoryName, type Project } from "./projects";

export type SourceKind = "folders" | "repositories";

/** One folder (its path) or one repository (its address, or its path when it is only on this computer). */
export interface Source {
  value: string;
  name: string;
  ticked: boolean;
  /** Added only for this sandbox. */
  own: boolean;
  /** Why it can't be used, or null. */
  off: string | null;
  /** Where the app has it on this computer, for a repository. */
  copy: string | null;
}

/** What the form has: the entries of both kinds stay while the other one is shown. */
export interface Choice {
  /** The project's id. */
  project: string | null;
  kind: SourceKind;
  folders: Source[];
  repositories: Source[];
}

export const NO_CHOICE: Choice = { project: null, kind: "folders", folders: [], repositories: [] };

export function folderSource(f: Pick<ProjectFolder, "path" | "exists">, ticked: boolean, own = false): Source {
  return { value: f.path, name: folderName(f.path), ticked: ticked && f.exists, own, off: f.exists ? null : "Folder not found", copy: null };
}

export function repositorySource(r: Pick<ProjectRepository, "address" | "copy">, ticked: boolean, own = false): Source {
  return { value: r.address, name: repositoryName(r.address), ticked, own, off: null, copy: r.copy ?? (isHere(r.address) ? r.address : null) };
}

/**
 * What the form starts with in `project`: what its last sandbox had (`last`), else the one
 * folder or repository it has. One in a place starts with all its repositories. What was added only for this sandbox stays (`before`).
 */
export function choiceOf(project: Project | undefined, last: Sources | null = null, before: Choice = NO_CHOICE): Choice {
  const own = (list: readonly Source[]) => list.filter((s) => s.own);
  if (!project) return { ...before, project: null, folders: own(before.folders), repositories: own(before.repositories) };
  const added = (its: Source[], mine: readonly Source[]) => [...its, ...mine.filter((s) => !its.some((i) => i.value === s.value))];
  if (project.away) {
    // (A folder of this computer is nowhere else.)
    const its = project.repositories.map((r) => repositorySource(r, !last || last.repositories.some((x) => x.address === r.address)));
    return { project: project.id, kind: "repositories", folders: own(before.folders), repositories: added(its, own(before.repositories)) };
  }
  const { folders, repositories } = project;
  const lastFolders = folders.filter((f) => last?.folders.includes(f.path));
  const lastRepositories = repositories.filter((r) => last?.repositories.some((x) => x.address === r.address));
  const started = (all: readonly unknown[], used: readonly unknown[], one: unknown) => (used.length > 0 ? used.includes(one) : all.length === 1);
  const kind: SourceKind = lastRepositories.length > 0 ? "repositories" : lastFolders.length > 0 ? "folders" : folders.length === 0 && repositories.length > 0 ? "repositories" : "folders";
  return {
    project: project.id,
    kind,
    folders: added(folders.map((f) => folderSource(f, started(folders, lastFolders, f))), own(before.folders)),
    repositories: added(repositories.map((r) => repositorySource(r, started(repositories, lastRepositories, r))), own(before.repositories))
  };
}

/** The ticked ones of the kind that is shown. */
export function ticked(choice: Choice): Source[] {
  return choice[choice.kind].filter((s) => s.ticked && s.off === null);
}

/** `choice` with `value` ticked or not. */
export function tick(choice: Choice, value: string, on: boolean): Choice {
  return { ...choice, [choice.kind]: choice[choice.kind].map((s) => (s.value === value ? { ...s, ticked: on } : s)) };
}

/** `choice` with `source` added and ticked; one that is there already is only ticked. */
export function add(choice: Choice, source: Source): Choice {
  if (choice[choice.kind].some((s) => s.value === source.value)) return tick(choice, source.value, true);
  return { ...choice, [choice.kind]: [...choice[choice.kind], { ...source, own: true, ticked: true }] };
}

/** `choice` without `value`, which was added only for this sandbox. */
export function drop(choice: Choice, value: string): Choice {
  return { ...choice, [choice.kind]: choice[choice.kind].filter((s) => s.value !== value) };
}

/**
 * The request's part for `choice`. `project` is the one folder it works in, or the one
 * repository it is cloned from: what the `/add` line and the checks look at. `starts`: the
 * branches that were chosen to start from.
 */
export function requestOf(choice: Choice, starts: Starts = {}): Pick<NewAgentReq, "project" | "project_mode" | "sources"> {
  const chosen = ticked(choice);
  const git = choice.kind === "repositories" && chosen.length > 0;
  const one = chosen.length === 1 ? (git ? chosen[0].copy : chosen[0].value) : null;
  return {
    project: one,
    project_mode: git ? "git" : "folder",
    sources: {
      // (The core knows only those of this computer.)
      project: idHere(choice.project),
      folders: git ? [] : chosen.map((s) => s.value),
      repositories: git ? chosen.map((s) => ({ address: s.value, branch: starts[s.value] ?? null })) : []
    }
  };
}

/** The branch that each repository starts from, by its address; one that is not here: its own. */
export type Starts = Readonly<Record<string, string>>;

export function startsOf(sources: Sources | null | undefined): Starts {
  return Object.fromEntries((sources?.repositories ?? []).flatMap((r) => (r.branch ? [[r.address, r.branch]] : [])));
}

/** What the chosen kind means for the agent. */
export function helpOf(kind: SourceKind): string {
  const what = kind === "folders" ? "The agent changes these files directly." : "The sandbox gets its own copy and branch of each one.";
  return `${what} Choose one or more, or none to start empty.`;
}

/**
 * What a form opened with `initial` starts with: its `sources` as they were, else its
 * `project`: one of `projects`, or a folder in none. A `branch` means a copy of its repository.
 */
export function choiceFrom(initial: Partial<NewAgentReq>, projects: readonly Project[]): Choice {
  const { sources, project } = initial;
  if (sources) {
    const base = choiceOf(projectAt(sources.project, projects), sources);
    const git = sources.repositories.length > 0;
    let out: Choice = { ...base, kind: git ? "repositories" : sources.folders.length > 0 ? "folders" : base.kind };
    out = { ...out, [out.kind]: out[out.kind].map((s) => ({ ...s, ticked: false })) };
    const picked = git ? sources.repositories.map((r) => repositorySource({ address: r.address, copy: null }, true, true)) : sources.folders.map((path) => folderSource({ path, exists: true }, true, true));
    return picked.reduce(add, out);
  }
  const known = projectAt(project, projects);
  const git = initial.project_mode === "git" || !!initial.branch;
  // One of a place that isn't read yet is no folder.
  if (!known && project && idHere(project) === null) return NO_CHOICE;
  if (!project || (known && !git)) return choiceOf(known);
  const base: Choice = { ...choiceOf(known), kind: git ? "repositories" : "folders" };
  // An id that is no path says only the project.
  if (known && !known.folders.some((f) => f.path === project)) return base;
  return add(base, git ? repositorySource({ address: project, copy: null }, true, true) : folderSource({ path: project, exists: true }, true, true));
}
