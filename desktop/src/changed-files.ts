// Pure helpers of the panel's Changed files (sketches 3l–3q): the name of a
// status letter, a group's line and its actions.
import type { ChangedFile } from "./ipc/bindings/ChangedFile";
import type { RepoChanges } from "./ipc/bindings/RepoChanges";
import type { UnsavedFiles } from "./ipc/bindings/UnsavedFiles";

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

/** Nothing on the branch yet. */
export const NOTHING_YET = "There are no commits or changes to push yet.";

/** Why nothing can be pushed from a group, or null. */
export function pushOff(r: RepoChanges): string | null {
  if (r.error) return r.error;
  if (r.push_off) return r.push_off;
  if (r.commits === 0 && r.files.length === 0) return NOTHING_YET;
  return null;
}

/** Why Create PR is off for a group, or null. */
export function prOff(r: RepoChanges): string | null {
  return pushOff(r) ?? r.pr_off;
}

/** A menu item's short reason when it is off: said in its text, not only a tooltip. */
function offItem(label: string, why: string | null, short: string) {
  return why ? { label: `${label} (${short})`, disabled: true, title: why } : { label };
}

/** What a group's row says under it: why Create PR or a push is off, or that an open pull request lacks commits. */
export function rowNote(r: RepoChanges): string | null {
  if (r.error) return null;
  if (r.pr && r.unpushed) return "New commits are not in the pull request yet: Push new changes sends them.";
  if (r.push_off) return r.push_off;
  return r.pr_off;
}

/** The items of a group's split-button menu: a push works for any remote; a pull request needs GitHub. */
export function prMenu(r: RepoChanges): { value: string; label: string; disabled?: boolean; title?: string }[] {
  const push = pushOff(r);
  const pr = prOff(r);
  const short = (why: string | null) => (why === NOTHING_YET ? "nothing yet" : why === r.push_off ? "no origin remote" : "not on GitHub");
  const items: { value: string; label: string; disabled?: boolean; title?: string }[] = [];
  if (r.pr) items.push({ value: "push", ...offItem("Push new changes", push, short(push)) });
  else {
    if (r.github !== null) items.push({ value: "draft", ...offItem("Create draft PR", pr, short(pr)) });
    items.push({ value: "push", ...offItem("Push branch only", push, short(push)) });
  }
  if (r.github !== null) items.push({ value: "github", label: "Open on GitHub" });
  items.push({ value: "copy", label: "Copy branch name" });
  return items;
}

/** The branch's page on GitHub. */
export function branchUrl(r: RepoChanges, branch: string): string | null {
  return r.github ? `https://github.com/${r.github}/tree/${encodeURI(branch)}` : null;
}

/** How many outputs the panel lists before Show more. */
export const OUTPUTS_SHOWN = 5;

/** A file the agent produced outside Git, as the panel's Outputs lists it. */
export interface OutputFile {
  repo: string;
  path: string;
  status: string;
  changed_ms: number | null;
}

/**
 * The panel's two sections from its groups: the files of folders without Git
 * and of a sandbox with no project (Files, Guest; newest first, a deleted one
 * left out, no time known keeps the backend order after the known ones), and
 * the Git repositories (Repository, Worktree) one row each.
 */
export function panelSections(groups: RepoChanges[]): { outputs: OutputFile[]; changes: RepoChanges[] } {
  const changes = groups.filter((g) => g.kind === "Repository" || g.kind === "Worktree");
  const outputs: OutputFile[] = groups
    .filter((g) => g.kind === "Files" || g.kind === "Guest")
    .flatMap((g) => g.files.filter((f) => f.status !== "D").map((f) => ({ repo: g.repo, path: f.path, status: f.status, changed_ms: f.changed_ms })));
  const known = outputs.filter((o) => o.changed_ms !== null).sort((a, b) => (b.changed_ms ?? 0) - (a.changed_ms ?? 0));
  return { outputs: [...known, ...outputs.filter((o) => o.changed_ms === null)], changes };
}

/**
 * Whether a sandbox works with a Git repository, so that its panel has the
 * Changes section. Before its groups are read (or when they can't be), the
 * branch of its clone tells.
 */
export const worksWithGit = (groups: readonly RepoChanges[] | null, branch: string | null): boolean =>
  groups ? groups.some((g) => g.kind === "Repository" || g.kind === "Worktree") : branch !== null;

/** A repository with something to see: commits, files, a pull request, or why it can't be read. */
export const saysSomething = (r: RepoChanges): boolean => r.commits > 0 || r.files.length > 0 || r.error !== null || r.pr !== null;

/**
 * The Outputs section's note when a folder's or a sandbox's list was cut at
 * the core's limit (`truncated`; the core keeps the newest): "Showing the
 * newest N files." for the `shown` outputs, else `null`.
 */
export function outputsNote(groups: readonly RepoChanges[], shown: number): string | null {
  const cut = groups.some((g) => (g.kind === "Files" || g.kind === "Guest") && g.truncated);
  if (!cut) return null;
  return shown === 1 ? "Showing the newest file." : `Showing the newest ${shown} files.`;
}

/** A file's name and, only when another output has the same name, its folder (with the slash). */
export function outputName(path: string, all: readonly OutputFile[]): { name: string; folder: string | null } {
  const i = path.lastIndexOf("/");
  const name = path.slice(i + 1);
  const clash = all.some((o) => o.path !== path && o.path.slice(o.path.lastIndexOf("/") + 1) === name);
  return { name, folder: clash && i >= 0 ? path.slice(0, i + 1) : null };
}

/** What removing a sandbox loses, in one sentence (3n / 3n′). */
export function lossText(u: UnsavedFiles): string {
  if (u.unknown) return "files the agent created outside a project are deleted with it (it can't be asked for them now)";
  return u.groups.map((g) => (g.name === "Other files" ? `${g.files} ${g.files === 1 ? "file" : "files"} in its home folder` : `${g.name} (${g.files} ${g.files === 1 ? "file" : "files"})`)).join(", ");
}

/** The general sentence for a sandbox that can't be asked. */
export const LOST_WITH_IT = "Files the agent created outside a project are deleted with it.";

/** What the reveal action is called here. */
export function revealLabel(platform: "mac" | "windows" | "linux"): string {
  return platform === "mac" ? "Show in Finder" : platform === "windows" ? "Show in Explorer" : "Open folder";
}

/** A host path with the home folder as `~`. */
export function shortHome(path: string, home: string | null): string {
  if (!home) return path;
  const h = home.replace(/[\\/]+$/, "");
  return path === h ? "~" : path.startsWith(`${h}/`) || path.startsWith(`${h}\\`) ? `~${path.slice(h.length)}` : path;
}

/** The line under a sandbox's group: only here, or where it was copied. */
export function onlyNote(r: RepoChanges, home: string | null): string {
  if (!r.saved_to) return "These files are only in this sandbox, not on your computer.";
  const later = r.unsaved ? " Some changed since: save again to copy them." : " Later changes stay in the sandbox until you save again.";
  return `Copied to ${shortHome(r.saved_to, home)}.${later}`;
}

/** The notification after a save. */
export function savedNotice(name: string, dest: string, saved: number, same: number, leftOut: string[], skipped: { path: string; why: string }[], home: string | null): { title: string; detail: string } {
  const parent = shortHome(dest.replace(/[\\/][^\\/]*$/, ""), home);
  const n = (k: number, one: string, many: string) => `${k} ${k === 1 ? one : many}`;
  const parts = [same > 0 ? `${n(saved, "file", "files")} copied, ${same} the same.` : `${n(saved, "file", "files")}.`];
  if (leftOut.length > 0) parts.push(`${leftOut.join(", ")} ${leftOut.length === 1 ? "was" : "were"} left out.`);
  if (skipped.length > 0) parts.push(`Not copied: ${skipped.slice(0, 3).map((s) => `${s.path} (${s.why})`).join(", ")}${skipped.length > 3 ? ` and ${skipped.length - 3} more` : ""}.`);
  // Never a success while files are missing.
  if (skipped.length > 0) {
    const restart = skipped.some((s) => s.why.includes("restart the sandbox"));
    return {
      title: saved === 0 && same === 0 ? `${name} was not saved` : `Not all of ${name} was saved to ${parent}`,
      detail: [...parts, ...(restart ? ["Restart the sandbox, then save again."] : [])].join(" ")
    };
  }
  return { title: `Saved ${name} to ${parent}`, detail: parts.join(" ") };
}
