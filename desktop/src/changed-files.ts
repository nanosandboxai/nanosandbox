// Pure helpers of the panel's Changed files (sketches 3l–3q): the name of a
// status letter, a group's line and its actions.
import type { ChangedFile } from "./ipc/bindings/ChangedFile";
import type { RepoChanges } from "./ipc/bindings/RepoChanges";

/** What a status letter means, for its tooltip and accessible name. */
export function statusName(status: string): string {
  switch (status) {
    case "A":
    case "?":
      return "Added";
    case "D":
      return "Deleted";
    case "R":
      return "Renamed";
    default:
      return "Changed";
  }
}

/** `+N` and `−M` of a file; a changed one shows both when they are known. */
export function counts(f: Pick<ChangedFile, "status" | "added" | "removed">): { add: string | null; del: string | null } {
  const both = f.status === "M" && f.added !== null && f.removed !== null;
  return {
    add: f.added !== null && (f.added > 0 || both) ? `+${f.added}` : null,
    del: f.removed !== null && (f.removed > 0 || both) ? `−${f.removed}` : null
  };
}

/** `+N −M` of a group (nothing for no lines). */
export function totals(added: number, removed: number): { add: string | null; del: string | null } {
  return { add: added > 0 ? `+${added}` : null, del: removed > 0 ? `−${removed}` : null };
}

/** A group's row tooltip: its branch, where it goes, and what is in it. */
export function groupTitle(r: RepoChanges): string {
  if (r.kind === "Files") return r.name;
  const n = (k: number, one: string, many: string) => `${k} ${k === 1 ? one : many}`;
  const what = [n(r.commits, "commit", "commits")];
  if (r.uncommitted > 0) what.push(`${r.uncommitted} uncommitted`);
  const pr = r.pr ? ` · pull request #${r.pr.number} is open` : "";
  return `${r.name}: ${r.branch} → ${r.base_name} · ${what.join(", ")}${pr}`;
}

/** Why Create PR is off for a group, or null. */
export function prOff(r: RepoChanges): string | null {
  if (r.error) return r.error;
  if (r.pr_off) return r.pr_off;
  if (r.commits === 0 && r.files.length === 0) return "There are no commits or changes to push yet.";
  return null;
}

/** The items of a group's split-button menu. */
export function prMenu(r: RepoChanges): { value: string; label: string; disabled?: boolean; title?: string }[] {
  const off = prOff(r);
  const github = r.github !== null && r.pr_off === null;
  const items: { value: string; label: string; disabled?: boolean; title?: string }[] = [];
  if (r.pr) items.push({ value: "push", label: "Push new changes", ...(off ? { disabled: true, title: off } : {}) });
  else if (github) {
    items.push({ value: "draft", label: "Create draft PR", ...(off ? { disabled: true, title: off } : {}) });
    items.push({ value: "push", label: "Push branch only", ...(off ? { disabled: true, title: off } : {}) });
  }
  if (github) items.push({ value: "github", label: "Open branch on GitHub" });
  items.push({ value: "copy", label: "Copy branch name" });
  return items;
}

/** The branch's page on GitHub. */
export function branchUrl(r: RepoChanges, branch: string): string | null {
  return r.github ? `https://github.com/${r.github}/tree/${encodeURI(branch)}` : null;
}

/** The key under which a group's folding is remembered. */
export function foldKey(project: string | null, repo: string): string {
  return `panel.repo.${project ?? ""}:${repo}`;
}
