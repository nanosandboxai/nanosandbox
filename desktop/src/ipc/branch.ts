// Typed wrappers for a pane's changes per Git repository: the panel's groups,
// the branch row, the Changes screen, opening a file, Create PR and Push
// (commands/branch.rs). `repo` is a repository's path in the project
// (RepoChanges.repo), "" for a project that is one repository.
import { call } from "./client";
import type { BranchChanges } from "./bindings/BranchChanges";
import type { ChangedFile } from "./bindings/ChangedFile";
import type { FileView } from "./bindings/FileView";
import type { SaveProgress } from "./bindings/SaveProgress";
import type { SaveResult } from "./bindings/SaveResult";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { PrInfo } from "./bindings/PrInfo";
import type { PrRequest } from "./bindings/PrRequest";
import type { PrResult } from "./bindings/PrResult";
import type { RepoChanges } from "./bindings/RepoChanges";

/** One group for each repository with changes, other files last (none: no project). `now`: also a clone that is left alone for a while. */
export function paneRepos(id: number, now = false): Promise<RepoChanges[]> {
  return call<RepoChanges[]>("pane_repos", { id, now });
}

export function paneBranchChanges(id: number, repo = ""): Promise<BranchChanges> {
  return call<BranchChanges>("pane_branch_changes", { id, repo });
}

/** The files of an earlier branch of the project (`refs/nanosb/<id>`). */
export function paneEarlierFiles(id: number, reference: string, repo = ""): Promise<ChangedFile[]> {
  return call<ChangedFile[]>("pane_earlier_files", { id, repo, reference });
}

/** A changed file of `repo` as the file view shows it: `whole` or its changes; with `reference`, of an earlier branch. */
export function paneFileView(id: number, repo: string, path: string, whole: boolean, reference: string | null = null): Promise<FileView> {
  return call<FileView>("pane_file_view", { id, repo, path, whole, reference });
}

/** Open a file of the clone with the system's default app, or show it in Finder (`reveal`). */
export function paneBranchOpen(id: number, path: string, reveal: boolean, repo = ""): Promise<void> {
  return call<void>("pane_branch_open", { id, repo, path, reveal });
}

export function panePrInfo(id: number, repo = ""): Promise<PrInfo> {
  return call<PrInfo>("pane_pr_info", { id, repo });
}

/** Create the pull request (or push and open the compare page: `created` false). */
export function panePrCreate(id: number, req: PrRequest, repo = ""): Promise<PrResult> {
  return call<PrResult>("pane_pr_create", { id, repo, req });
}

/** Push what is committed on the branch `shown` at the commit `head` (RepoChanges), without a pull request; the branch's name on GitHub. `newBranch`: its name when the folder is on its default branch. */
export function panePushBranch(id: number, repo: string, shown: string, head: string, newBranch: string | null = null): Promise<string> {
  return call<string>("pane_push_branch", { id, repo, shown, head, newBranch });
}

/** Save a group of a sandbox with no project into the folder `dest` (null: where it was saved last); `replace`: the files that differ the user agreed to replace. */
export function paneSaveFiles(id: number, group: string, dest: string | null, replace: string[] = []): Promise<SaveResult> {
  return call<SaveResult>("pane_save_files", { id, group, dest, replace });
}

/** Stop a save under way: nothing of it is kept. */
export function paneSaveCancel(id: number, group: string): Promise<void> {
  return call<void>("pane_save_cancel", { id, group });
}

/** Show where a group was saved last. */
export function paneSavedReveal(id: number, group: string): Promise<void> {
  return call<void>("pane_saved_reveal", { id, group });
}

/** A save's progress (`app://save-progress`). */
export function onSaveProgress(cb: (p: SaveProgress) => void): Promise<UnlistenFn> {
  return listen<SaveProgress>("app://save-progress", (e) => cb(e.payload));
}
