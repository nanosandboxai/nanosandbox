import { describe, expect, it } from "vitest";
import type { ChangedFile } from "../src/ipc/bindings/ChangedFile";
import type { RepoChanges } from "../src/ipc/bindings/RepoChanges";
import { OUTPUTS_SHOWN, outputName, panelSections } from "../src/changed-files";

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
