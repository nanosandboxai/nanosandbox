// Typed wrappers for the history of one file (commands/branch.rs): the last
// commits that touched it, and what one of them did. `repo` is a
// repository's path in the project (RepoChanges.repo); with `reference`, the
// history of an earlier branch.
import { call } from "./client";
import type { FileContent } from "./bindings/FileContent";
import type { FileHistory } from "./bindings/FileHistory";

export function paneFileHistory(id: number, repo: string, path: string, reference: string | null = null): Promise<FileHistory> {
  return call<FileHistory>("pane_file_history", { id, repo, path, reference });
}

/** What `commit` (an id of that history) did to the file. */
export function paneFileCommit(id: number, repo: string, path: string, commit: string, reference: string | null = null): Promise<FileContent> {
  return call<FileContent>("pane_file_commit", { id, repo, path, commit, reference });
}
