// The Artifacts library without a DOM: who gets a file, which files a new
// sandbox starts with, and what a path looks like in a prompt.
import type { ArtifactEntry } from "./ipc/bindings/ArtifactEntry";
import type { ArtifactPicks } from "./ipc/bindings/ArtifactPicks";
import type { Given } from "./ipc/bindings/Given";
import type { SandboxArtifact } from "./ipc/bindings/SandboxArtifact";
import { count, listNames, type Noun } from "./bulk";
import { fileSize } from "./drawer";
import { projectName } from "./new-agent";

export const ARTIFACT: Noun = ["file", "files"];

/** Who the notifications come from. */
export const ARTIFACTS_SOURCE = "artifacts";

/** What the choosers say about size (`artifact_store.rs` `MAX_BYTES`). */
export const SIZE_HINT = "Up to 100 MB a file";

/** Nothing picked, nothing left out, no file of its own. */
export function noArtifacts(): ArtifactPicks {
  return { picked: [], excluded: [], files: [] };
}

/** The choices of "Given to" (a file's form). */
export const GIVEN_OPTIONS: { value: Given["to"]; label: string }[] = [
  { value: "all", label: "All sandboxes" },
  { value: "projects", label: "Chosen projects" },
  { value: "picked", label: "Only when picked" }
];

/** Who gets a file, for its table cell. */
export function givenText(g: Given): string {
  if (g.to === "all") return "All sandboxes";
  if (g.to === "picked") return "Only when picked";
  return listNames(g.paths.map(projectName));
}

/** Why "Given to" cannot be saved ("" when it can). */
export function givenError(g: Given): string {
  return g.to === "projects" && g.paths.length === 0 ? "Choose at least one project" : "";
}

/** A project path without the separators at its end (`artifact_store.rs` `project_key`). */
function projectKey(path: string): string {
  return path.replace(/[/\\]+$/, "") || path;
}

/** Whether a new sandbox of `project` starts with a file `given` so (`artifact_store.rs` `starts_with`). */
export function startsWith(given: Given, project: string | null): boolean {
  if (given.to === "all") return true;
  if (given.to === "picked" || project === null) return false;
  return given.paths.some((p) => projectKey(p) === projectKey(project));
}

/** The ids a new sandbox of `project` with `picks` gets (`artifact_store.rs` `effective`). */
export function effectiveArtifacts(entries: readonly ArtifactEntry[], picks: ArtifactPicks, project: string | null): Set<string> {
  return new Set(entries.filter((e) => picks.picked.includes(e.id) || (startsWith(e.given, project) && !picks.excluded.includes(e.id))).map((e) => e.id));
}

/** `picks` with `entry` ticked or not: only what differs from the start of a sandbox is kept. */
export function tickArtifact(picks: ArtifactPicks, entry: ArtifactEntry, project: string | null, on: boolean): ArtifactPicks {
  const start = startsWith(entry.given, project);
  const picked = picks.picked.filter((id) => id !== entry.id);
  const excluded = picks.excluded.filter((id) => id !== entry.id);
  if (on && !start) picked.push(entry.id);
  if (!on && start) excluded.push(entry.id);
  return { ...picks, picked, excluded };
}

/** The last part of a path of this computer or of a guest. */
export function baseName(path: string): string {
  return path.split(/[/\\]/).filter(Boolean).pop() ?? path;
}

/** `files` with `more` added; a newer file of the same name takes the older one's place. */
export function withFiles(files: readonly string[], more: readonly string[]): string[] {
  const names = new Set(more.map(baseName));
  return [...files.filter((f) => !names.has(baseName(f))), ...new Map(more.map((m) => [baseName(m), m])).values()];
}

/** "3 files, 1.2 MB". */
export function librarySummary(entries: readonly ArtifactEntry[]): string {
  return `${count(entries.length, ARTIFACT)}, ${fileSize(entries.reduce((n, e) => n + e.size, 0))}`;
}

/** What the Delete confirm says of the files with these users. */
export function deleteArtifactsBody(n: number, users: readonly string[]): string {
  const from = n === 1 ? "It is deleted from the library." : "They are deleted from the library.";
  const kept = users.length > 0 ? ` ${listNames(users)} ${users.length === 1 ? "keeps its" : "keep their"} copy.` : "";
  return `${from}${kept} This cannot be undone.`;
}

/** `path` as a word of a prompt or a shell: plain where every shell reads it as one word, else quoted. */
export function typedPath(path: string): string {
  return /^[\p{L}\p{N}_@%+=:,./-]+$/u.test(path) ? path : `'${path.replace(/'/g, "'\\''")}'`;
}

/** The text typed for `paths`: each followed by a space, never an Enter. */
export function typedPaths(paths: readonly string[]): string {
  return paths.map((p) => `${typedPath(p)} `).join("");
}

/** What a sandbox's file says under its name: its size and where it came from. */
export function artifactAbout(a: SandboxArtifact): string {
  return `${fileSize(a.size)}, ${a.library === null ? "only here" : "from the library"}`;
}

/** What is different about a sandbox's file ("" when nothing is). */
export function artifactState(a: SandboxArtifact): string {
  if (a.missing) return "no longer in the sandbox";
  if (a.newer) return a.changed ? "newer in the library, changed here" : "newer in the library";
  return a.changed && a.library !== null ? "changed here" : "";
}
