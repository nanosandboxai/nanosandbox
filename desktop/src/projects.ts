// The local projects: folders on this computer, as the Projects page and the
// menu list them. Pure, except the change event.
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

/** Last path segment of a project path (`/code/app/` and `C:\code\app` → `app`). */
export function projectName(path: string): string {
  return path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;
}

/** Where the sandboxes without a project are listed. */
export const UNCATEGORIZED = "Uncategorized";

/**
 * The project of a sandbox, or null. One without a project works in a folder of its own,
 * `…/uncategorized/<its name>` (`uncategorized.rs`), which is no project.
 */
export function projectOf(row: Pick<SandboxRow, "name" | "project">): string | null {
  const [name, parent] = (row.project ?? "").split(/[\\/]/).reverse();
  return row.project && !(parent === "uncategorized" && name === row.name) ? row.project : null;
}

/** A repository's address as the page shows it: without `https://` and `.git`. */
export function shortAddress(address: string): string {
  return address.replace(/^https:\/\//, "").replace(/\.git\/?$/, "");
}

/** What a project is made of, for the page: its folder, its repository's address, or the folders of several. */
export function madeFrom(p: { path: string; sources: ProjectEntry["sources"] }): { text: string; title: string } {
  if (p.sources.length === 0) return { text: p.path, title: p.path };
  const addresses = p.sources.map((s) => s.address).join(", ");
  const text = p.sources.length === 1 ? shortAddress(addresses) : p.sources.map((s) => s.folder).join(", ");
  return { text, title: `${addresses}, copied to ${p.path}` };
}

/** The known projects in their order, then the folders that only sandboxes name. */
export function projectRows(projects: readonly ProjectEntry[], sandboxes: readonly SandboxRow[]): ProjectRow[] {
  const names = new Map<string, string[]>();
  for (const s of sandboxes) {
    const project = projectOf(s);
    if (project) names.set(project, [...(names.get(project) ?? []), s.name]);
  }
  const known = projects.map((p) => ({ ...p, sandboxes: names.get(p.path) ?? [], known: true }));
  const listed = new Set(projects.map((p) => p.path));
  const others = [...names]
    .filter(([path]) => !listed.has(path))
    .map(([path, own]) => ({ path, name: projectName(path), branch: null, exists: true, sources: [], last_used_ms: 0, sandboxes: own, known: false }));
  return [...known, ...others];
}

/** Why a project can't be taken off the list, or null when it can. */
export function keptBy(row: ProjectRow): string | null {
  const n = row.sandboxes.length;
  if (n === 0) return null;
  return `${row.name} has ${n === 1 ? "a sandbox" : `${n} sandboxes`}. Remove ${n === 1 ? "it" : "them"} first.`;
}
