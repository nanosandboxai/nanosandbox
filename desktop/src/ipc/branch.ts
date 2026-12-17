// Typed wrappers for a Git repo pane's branch: the panel's branch row, the
// Changes screen, opening a file of the clone, and Create PR
// (commands/branch.rs).
import { call } from "./client";
import type { BranchChanges } from "./bindings/BranchChanges";
import type { BranchSummary } from "./bindings/BranchSummary";
import type { ChangedFile } from "./bindings/ChangedFile";
import type { FileDiff } from "./bindings/FileDiff";
import type { PrInfo } from "./bindings/PrInfo";
import type { PrRequest } from "./bindings/PrRequest";
import type { PrResult } from "./bindings/PrResult";

/** The branch row (null: a Folder pane, or no clone). */
export function paneBranch(id: number): Promise<BranchSummary | null> {
  return call<BranchSummary | null>("pane_branch", { id });
}

export function paneBranchChanges(id: number): Promise<BranchChanges> {
  return call<BranchChanges>("pane_branch_changes", { id });
}

/** The files of an earlier branch of the project (`refs/nanosb/<id>`). */
export function paneEarlierFiles(id: number, reference: string): Promise<ChangedFile[]> {
  return call<ChangedFile[]>("pane_earlier_files", { id, reference });
}

/** One file's diff against the branch's start, or (with `reference`) on an earlier branch. */
export function paneBranchFileDiff(id: number, path: string, reference: string | null): Promise<FileDiff> {
  return call<FileDiff>("pane_branch_file_diff", { id, path, reference });
}

/** Open a file of the clone with the system's default app, or show it in Finder (`reveal`). */
export function paneBranchOpen(id: number, path: string, reveal: boolean): Promise<void> {
  return call<void>("pane_branch_open", { id, path, reveal });
}

export function panePrInfo(id: number): Promise<PrInfo> {
  return call<PrInfo>("pane_pr_info", { id });
}

/** Create the pull request (or push and open the compare page: `created` false). */
export function panePrCreate(id: number, req: PrRequest): Promise<PrResult> {
  return call<PrResult>("pane_pr_create", { id, req });
}
