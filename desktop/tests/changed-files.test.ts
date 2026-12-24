import { describe, expect, it } from "vitest";
import type { ChangedFile } from "../src/ipc/bindings/ChangedFile";
import type { RepoChanges } from "../src/ipc/bindings/RepoChanges";
import { OUTPUTS_SHOWN, outputName, outputsNote, panelSections, prMenu, prOff, groupTitle, branchUrl, rowNote, onlyNote, savedNotice, shortHome, revealLabel, lossText } from "../src/changed-files";

const f = (path: string, status: string, changed_ms: number | null): ChangedFile => ({ path, status, added: null, removed: null, changed_ms });
const group = (kind: RepoChanges["kind"], name: string, files: ChangedFile[]): RepoChanges =>
  ({ kind, repo: name, name, branch: "", on_default: false, head: "", base_name: "", commits: 0, uncommitted: 0, added: 0, removed: 0, large: false, files, truncated: false, error: null, pr: null, pr_off: null, github: null, push_off: null, saved_to: null, unsaved: false }) as unknown as RepoChanges;
const repo = (name: string) => group("Repository", name, []);
const files = (name: string, list: ChangedFile[]) => group("Files", name, list);

describe("panelSections", () => {
  it("puts files of Files/Guest groups in outputs and repositories in changes", () => {
    const s = panelSections([repo("nanosandbox"), files(".", [f("a.md", "A", 2), f("b.md", "M", 9), f("gone", "D", 5)])]);
    expect(s.changes.map((g) => g.name)).toEqual(["nanosandbox"]);
    expect(s.outputs.map((o) => o.path)).toEqual(["b.md", "a.md"]);
  });

  it("keeps the backend order when no time is known", () => {
    const s = panelSections([files("", [f("x", "A", null), f("y", "A", null)])]);
    expect(s.outputs.map((o) => o.path)).toEqual(["x", "y"]);
  });

  it("lists known times first, then the rest in order, from every Guest group", () => {
    const s = panelSections([group("Guest", "out", [f("out/a", "A", null), f("out/b", "A", 1)]), group("Guest", "docs", [f("docs/c", "A", 5)])]);
    expect(s.outputs.map((o) => [o.repo, o.path])).toEqual([["docs", "docs/c"], ["out", "out/b"], ["out", "out/a"]]);
  });

  it("shows five outputs first", () => {
    expect(OUTPUTS_SHOWN).toBe(5);
  });
});

describe("outputsNote", () => {
  it("says the list holds the newest files when a Files or Guest group was cut", () => {
    const cut = (g: RepoChanges) => ({ ...g, truncated: true });
    const some = [f("a", "A", 1), f("b", "M", 2)];
    expect(outputsNote([files(".", some)], 2)).toBeNull();
    expect(outputsNote([cut(files(".", some))], 2)).toBe("Showing the newest 2 files.");
    expect(outputsNote([group("Guest", "out", some), cut(group("Guest", "docs", some))], 500)).toBe("Showing the newest 500 files.");
    expect(outputsNote([cut(files(".", some))], 1)).toBe("Showing the newest file.");
    // A repository's cut list is its own row's (the Changes screen).
    expect(outputsNote([cut(repo("web"))], 0)).toBeNull();
  });
});

describe("outputName", () => {
  const o = (path: string) => ({ repo: "", path, status: "A", changed_ms: null });
  it("names the folder only where two outputs share a file name", () => {
    const all = [o("report.md"), o("docs/notes.md"), o("drafts/notes.md"), o("out/a.csv")];
    expect(outputName("report.md", all)).toEqual({ name: "report.md", folder: null });
    expect(outputName("out/a.csv", all)).toEqual({ name: "a.csv", folder: null });
    expect(outputName("docs/notes.md", all)).toEqual({ name: "notes.md", folder: "docs/" });
    expect(outputName("drafts/notes.md", all)).toEqual({ name: "notes.md", folder: "drafts/" });
  });
});

describe("changed-files", () => {
  const g: RepoChanges = {
    kind: "Repository",
    repo: "api",
    name: "api",
    branch: "nanosb/a",
    on_default: false,
    head: "h",
    base_name: "main",
    commits: 1,
    uncommitted: 0,
    added: 1,
    removed: 0,
    large: false,
    files: [],
    truncated: false,
    error: null,
    pr: null,
    pr_off: null,
    github: "acme/api",
    push_off: null,
    unpushed: false,
    saved_to: null,
    unsaved: false,
    commit: null
  };
  it("offers_what_fits_the_branch", () => {
    expect(prMenu(g).map((i) => i.value)).toEqual(["draft", "push", "github", "copy"]);
    expect(prMenu({ ...g, pr: { number: 7, url: "u" } }).map((i) => i.value)).toEqual(["push", "github", "copy"]);
    // Any remote takes a push; only the pull request needs GitHub.
    expect(prMenu({ ...g, github: null, pr_off: "not on GitHub" }).map((i) => i.value)).toEqual(["push", "copy"]);
    expect(prMenu({ ...g, github: null, pr_off: "x", push_off: "no origin" })[0]).toMatchObject({ label: "Push branch only (no origin remote)", disabled: true });
    expect(rowNote({ ...g, pr: { number: 7, url: "u" }, unpushed: true })).toContain("Push new changes sends them");
    expect(prOff({ ...g, commits: 0 })).toBe("There are no commits or changes to push yet.");
    expect(prMenu({ ...g, commits: 0 })[0]).toMatchObject({ label: "Create draft PR (nothing yet)", disabled: true, title: "There are no commits or changes to push yet." });
    expect(groupTitle(g)).toBe("api: nanosb/a → main · 1 commit");
    expect(branchUrl(g, "nanosb/a")).toBe("https://github.com/acme/api/tree/nanosb/a");
  });

  it("says_where_a_sandboxs_files_are_and_what_a_save_did", () => {
    const guest = { ...g, kind: "Guest" as const };
    expect(onlyNote(guest, "/Users/me")).toBe("These files are only in this sandbox, not on your computer.");
    expect(onlyNote({ ...guest, saved_to: "/Users/me/Projects/todo-app" }, "/Users/me")).toBe("Copied to ~/Projects/todo-app. Later changes stay in the sandbox until you save again.");
    expect(onlyNote({ ...guest, saved_to: "/x/todo-app", unsaved: true }, null)).toContain("Some changed since");
    expect(savedNotice("todo-app", "/Users/me/Projects/todo-app", 7, 0, ["node_modules"], [], "/Users/me")).toEqual({
      title: "Saved todo-app to ~/Projects",
      detail: "7 files. node_modules was left out."
    });
    expect(savedNotice("a", "/p/a", 1, 2, [], [{ path: "a/x", why: "changed while it was copied: save again" }], null).detail).toBe(
      "1 file copied, 2 the same. Not copied: a/x (changed while it was copied: save again)."
    );
    const old = savedNotice("a", "/p/a", 0, 0, [], [{ path: "a/x", why: "the sandbox did not send it whole: restart the sandbox, then save again" }], null);
    expect(old.title).toBe("a was not saved");
    expect(old.detail).toContain("Restart the sandbox, then save again.");
    expect(shortHome("C:\\Users\\me\\x", "C:\\Users\\me")).toBe("~\\x");
    expect(revealLabel("windows")).toBe("Show in Explorer");
  });

  it("says_what_a_remove_would_lose", () => {
    expect(lossText({ sandbox: "a", unknown: false, groups: [{ group: "app", name: "app", files: 7 }, { group: ".", name: "Other files", files: 1 }] })).toBe("app (7 files), 1 file in its home folder");
    expect(lossText({ sandbox: "a", unknown: true, groups: [] })).toContain("can't be asked");
  });
});
