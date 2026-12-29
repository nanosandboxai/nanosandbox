// The Artifacts library without a DOM (src/artifacts.ts), the note over a
// pane after a drop, and where a drop counts (src/file-drop.ts).
import { afterEach, describe, expect, it } from "vitest";
import {
  artifactAbout,
  artifactState,
  baseName,
  deleteArtifactsBody,
  effectiveArtifacts,
  givenError,
  givenText,
  librarySummary,
  noArtifacts,
  startsWith,
  tickArtifact,
  typedPath,
  typedPaths,
  withFiles
} from "../src/artifacts";
import { dropNoteText } from "../src/components/drop-note";
import { isWithin } from "../src/file-drop";
import type { ArtifactEntry } from "../src/ipc/bindings/ArtifactEntry";
import type { Given } from "../src/ipc/bindings/Given";
import type { SandboxArtifact } from "../src/ipc/bindings/SandboxArtifact";

function entry(id: string, given: Given, size = 10): ArtifactEntry {
  return { id, name: `${id}.md`, size, content_hash: `h-${id}`, given, changed_ms: 0 };
}

const ALL = entry("all", { to: "all" });
const WEB = entry("web", { to: "projects", paths: ["/Users/me/web/"] });
const PICKED = entry("picked", { to: "picked" });
const LIBRARY = [ALL, WEB, PICKED];

describe("who gets a file", () => {
  it("names_the_projects_and_asks_for_one", () => {
    expect(givenText({ to: "all" })).toBe("All sandboxes");
    expect(givenText({ to: "picked" })).toBe("Only when picked");
    expect(givenText({ to: "projects", paths: ["/a/web", "/a/api"] })).toBe("web and api");
    expect(givenError({ to: "projects", paths: [] })).toBe("Choose at least one project");
    expect(givenError({ to: "picked" })).toBe("");
  });

  it("compares_projects_without_the_separator_at_the_end", () => {
    expect(startsWith(WEB.given, "/Users/me/web")).toBe(true);
    expect(startsWith(WEB.given, "/Users/me/website")).toBe(false);
    expect(startsWith(WEB.given, null)).toBe(false);
  });

  it("keeps_only_what_differs_from_the_start_of_the_sandbox", () => {
    const project = "/Users/me/web";
    let picks = noArtifacts();
    expect([...effectiveArtifacts(LIBRARY, picks, project)]).toEqual(["all", "web"]);
    picks = tickArtifact(picks, ALL, project, false);
    picks = tickArtifact(picks, PICKED, project, true);
    expect(picks).toEqual({ picked: ["picked"], excluded: ["all"], files: [] });
    expect([...effectiveArtifacts(LIBRARY, picks, project)]).toEqual(["web", "picked"]);
    picks = tickArtifact(tickArtifact(picks, ALL, project, true), PICKED, project, false);
    expect(picks).toEqual(noArtifacts());
  });
});

describe("files and their paths", () => {
  it("a_newer_file_of_the_same_name_takes_the_place_of_the_older", () => {
    expect(withFiles(["/a/x.md", "/a/y.md"], ["/b/x.md"])).toEqual(["/a/y.md", "/b/x.md"]);
    expect(withFiles([], ["/a/x.md", "/b/x.md"])).toEqual(["/b/x.md"]);
    expect(baseName("C:\\Users\\me\\x.md")).toBe("x.md");
  });

  it("types_a_path_as_one_word_and_never_an_enter", () => {
    expect(typedPath("/home/developer/uploads/a-b.md")).toBe("/home/developer/uploads/a-b.md");
    expect(typedPath("/u/my notes.txt")).toBe("'/u/my notes.txt'");
    expect(typedPath("/u/$(rm -rf).txt")).toBe("'/u/$(rm -rf).txt'");
    expect(typedPath("/u/it's.txt")).toBe("'/u/it'\\''s.txt'");
    expect(typedPaths(["/u/a", "/u/b c"])).toBe("/u/a '/u/b c' ");
  });

  it("says_the_size_and_state_of_a_sandboxs_file", () => {
    const a: SandboxArtifact = { name: "x", path: "/u/x", size: 830, library: null, newer: false, changed: false, missing: false };
    expect(artifactAbout(a)).toBe("830 B, only here");
    expect(artifactAbout({ ...a, library: "l" })).toBe("830 B, from the library");
    expect(artifactState(a)).toBe("");
    // A file that is only here has nothing to differ from.
    expect(artifactState({ ...a, changed: true })).toBe("");
    expect(artifactState({ ...a, library: "l", changed: true })).toBe("changed here");
    expect(artifactState({ ...a, library: "l", newer: true })).toBe("newer in the library");
    expect(artifactState({ ...a, library: "l", newer: true, changed: true })).toBe("newer in the library, changed here");
    expect(artifactState({ ...a, missing: true, newer: true })).toBe("no longer in the sandbox");
  });

  it("sums_the_library_and_says_who_keeps_a_copy", () => {
    expect(librarySummary([entry("a", { to: "all" }, 500)])).toBe("1 file, 500 B");
    expect(deleteArtifactsBody(1, [])).toBe("It is deleted from the library. This cannot be undone.");
    expect(deleteArtifactsBody(2, ["a", "b"])).toBe("They are deleted from the library. a and b keep their copy. This cannot be undone.");
  });
});

describe("files dropped on a pane", () => {
  it("says_what_became_of_them", () => {
    const d = { busy: 0, paths: ["/u/a.md"], typed: true, error: "" };
    expect(dropNoteText({ ...d, busy: 2, paths: [] }).title).toBe("Putting 2 files into the sandbox");
    expect(dropNoteText(d)).toEqual({ title: "a.md is in the sandbox", detail: "Its path is in the prompt. You press Enter." });
    expect(dropNoteText({ ...d, paths: ["/u/a", "/u/b"], typed: false }).detail).toContain("not typed");
    expect(dropNoteText({ ...d, paths: [], error: "Too large" })).toEqual({ title: "Could not put the files into the sandbox", detail: "Too large" });
  });

  afterEach(() => (document.body.innerHTML = ""));

  it("counts_only_inside_its_place_through_shadow_roots", () => {
    const host = document.createElement("div");
    const inner = document.createElement("span");
    host.attachShadow({ mode: "open" }).append(inner);
    const beside = document.createElement("p");
    document.body.append(host, beside);
    expect(isWithin(inner, host)).toBe(true);
    expect(isWithin(beside, host)).toBe(false);
    expect(isWithin(null, host)).toBe(false);
  });
});
