// Typed wrappers for a pane's changes per Git repository: the panel's groups,
// the branch row, the Changes screen, opening a file, Create PR and Push
// (commands/branch.rs). `repo` is a repository's path in the project
// (RepoChanges.repo), "" for a project that is one repository.
import { call } from "./client";
import type { BranchChanges } from "./bindings/BranchChanges";
import type { BranchSummary } from "./bindings/BranchSummary";
import type { ChangedFile } from "./bindings/ChangedFile";
import type { FileDiff } from "./bindings/FileDiff";
import type { PrInfo } from "./bindings/PrInfo";
import type { PrRequest } from "./bindings/PrRequest";
import type { PrResult } from "./bindings/PrResult";
import type { RepoChanges } from "./bindings/RepoChanges";

/** One group for each repository with changes, other files last (none: no project). `now`: also a clone that is left alone for a while. */
export function paneRepos(id: number, now = false): Promise<RepoChanges[]> {
  return call<RepoChanges[]>("pane_repos", { id, now });
}

/** The branch row (null: a Folder pane, several repositories, or no clone). */
export function paneBranch(id: number): Promise<BranchSummary | null> {
  return call<BranchSummary | null>("pane_branch", { id });
}

export function paneBranchChanges(id: number, repo = ""): Promise<BranchChanges> {
  return call<BranchChanges>("pane_branch_changes", { id, repo });
}

/** The files of an earlier branch of the project (`refs/nanosb/<id>`). */
export function paneEarlierFiles(id: number, reference: string, repo = ""): Promise<ChangedFile[]> {
  return call<ChangedFile[]>("pane_earlier_files", { id, repo, reference });
}

/** One file's diff against the branch's start, or (with `reference`) on an earlier branch. */
export function paneBranchFileDiff(id: number, path: string, reference: string | null, repo = ""): Promise<FileDiff> {
  return call<FileDiff>("pane_branch_file_diff", { id, repo, path, reference });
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
