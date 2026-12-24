// Typed wrappers for the editor drawer (commands/branch.rs): open a file of a
// pane to edit, save it only when it still holds what was opened, and commit
// chosen files of a repository the app cloned.
// `repo` is a repository's path in the project (RepoChanges.repo).
import { call } from "./client";
import type { OpenedFile } from "./bindings/OpenedFile";
import type { SavedFile } from "./bindings/SavedFile";
import type { Committed } from "./bindings/Committed";

/** A file of `repo` for the editor; with `reference`, of an earlier branch (read-only). */
export function paneFileOpen(id: number, repo: string, path: string, reference: string | null = null): Promise<OpenedFile> {
  return call<OpenedFile>("pane_file_open", { id, repo, path, reference });
}

/** Save `text` when the file still has `sha256` (`force`: whatever it holds); a `Conflict` when it changed. */
export function paneFileSave(id: number, repo: string, path: string, text: string, sha256: string, force = false): Promise<SavedFile> {
  return call<SavedFile>("pane_file_save", { id, repo, path, text, sha256, force });
}

/** Commit `paths` of `repo` (a repository the app cloned) as they are now, with `message`. */
export function paneCommit(id: number, repo: string, paths: string[], message: string): Promise<Committed> {
  return call<Committed>("pane_commit", { id, repo, paths, message });
}
