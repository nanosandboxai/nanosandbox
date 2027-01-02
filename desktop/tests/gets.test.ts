// "What it gets" of the launch form: what is ticked, and what a tick changes (src/gets.ts, src/own-vars.ts).
import { describe, expect, it } from "vitest";
import type { AddOnGets } from "../src/ipc/bindings/AddOnGets";
import type { AddOnGetsEntry } from "../src/ipc/bindings/AddOnGetsEntry";
import { type GetsEntry, type GetsGroup, changedBy, chosenIds, findEntries, getsCount, groupsOf, replaces, tickDraft, usePicks } from "../src/gets";
import { envLines, filled, rowNameError, rowsError, withPasted } from "../src/own-vars";

const entry = (id: string, on: boolean, over: Partial<GetsEntry> = {}): GetsEntry => ({ id, name: id, on, ...over });
const group = (entries: GetsEntry[]): GetsGroup => ({ kind: "variables", can: { choose: true }, entries });

describe("the checklist", () => {
  it("one_entry_per_variable", () => {
    const g = group([entry("work", true, { slot: "KEY" }), entry("home", false, { slot: "KEY" }), entry("level", true, { slot: "LEVEL" })]);
    expect(replaces(g.entries, {}, g.entries[1])?.id).toBe("work");
    const draft = tickDraft(g.entries, {}, "home", true);
    expect(chosenIds(g, draft)).toEqual(["home", "level"]);
    expect(chosenIds(g, {})).toEqual(["work", "level"]);
  });

  it("counts_and_finds", () => {
    expect(getsCount(group([]))).toBe("none yet");
    expect(getsCount(group([entry("a", true), entry("b", false)]))).toBe("1 of 2");
    expect(getsCount(group([entry("a", true), entry("x", true, { own: true })]))).toBe("1 of 1, 1 only here");
    expect(findEntries(group([entry("alpha", true), entry("beta", false, { about: "for Alpha" })]), "ALPHA").map((e) => e.id)).toEqual(["alpha", "beta"]);
  });

  it("only_what_changed_is_ticked_and_what_goes_off_goes_first", () => {
    const done = usePicks(new Set(["a", "b"]), ["b", "c"], [] as string[], (p, id, on) => [...p, `${on ? "+" : "-"}${id}`]);
    expect(done).toEqual(["-a", "+c"]);
  });
});

describe("variables only for one sandbox", () => {
  it("reads_env_lines_as_the_app_does", () => {
    const at = (text: string) => Object.fromEntries(envLines(text).map((v) => [v.name, v.value]));
    expect(at("A=1\nexport B = two # note\nC='x # y'\nD=\"a\\nb\"\n# E=1\nA=3")).toEqual({ A: "3", B: "two", C: "x # y", D: "a\nb" });
    expect(at('KEY="-----BEGIN\nabc\n-----END"\nN=1')).toEqual({ KEY: "-----BEGIN\nabc\n-----END", N: "1" });
    expect(at('A="open')).toEqual({});
    expect(envLines("MY_NAME")).toEqual([]);
    expect(envLines("1A=x\nPATH=/bin")).toEqual([]);
  });

  it("pasted_lines_replace_the_row_and_the_same_names", () => {
    const rows = [{ name: "A", value: "1" }, { name: "", value: "" }];
    expect(withPasted(rows, 1, [{ name: "A", value: "2" }, { name: "B", value: "3" }])).toEqual([{ name: "A", value: "2" }, { name: "B", value: "3" }]);
  });

  it("says_what_is_wrong", () => {
    expect(rowsError([{ name: "", value: "" }])).toBe("");
    expect(rowsError([{ name: "", value: "x" }])).toBe("Type a name");
    expect(rowsError([{ name: "A", value: "" }])).toBe("Type a value");
    expect(rowNameError([{ name: "A", value: "1" }, { name: " A ", value: "2" }], 1)).toBe("It is there twice");
    expect(filled([{ name: " A ", value: "1" }, { name: "", value: "" }])).toEqual([{ name: "A", value: "1" }]);
  });
});

describe("what a project gets", () => {
  const entry = (id: string, on: boolean, held: string | null = null): AddOnGetsEntry => ({ id, name: id, about: null, secret: false, given: null, on, slot: null, held });
  const groups: AddOnGets[] = [{ kind: "skills", off: null, entries: [entry("all", true, "All get it."), entry("one", true), entry("two", false)] }];

  it("says why an entry can't be changed", () => {
    expect(groupsOf(groups)[0]?.entries.map((e) => e.held)).toEqual(["All get it.", undefined, undefined]);
    expect(groupsOf([{ kind: "mcp", off: null, entries: [] }])[0]?.can.choose).toBe(false);
    // A new one is made where the place's library takes it; a file goes to the library.
    const empty = (kind: "mcp" | "artifacts") => [{ kind, off: null, entries: [] }];
    expect(groupsOf(empty("mcp"), ["skills"])[0]?.can).toEqual({ choose: false });
    expect(groupsOf(empty("mcp"), ["mcp"])[0]?.can).toEqual({ choose: false, new: true });
    expect(groupsOf(empty("artifacts"), ["artifacts"])[0]?.can).toEqual({ choose: false, upload: "library" });
  });

  it("tells only what is another choice than before", () => {
    expect(changedBy(groups, { do: "use", kind: "skills", ids: ["all", "two"] })).toEqual({ one: false, two: true });
    expect(changedBy(groups, { do: "use", kind: "skills", ids: ["all", "one"] })).toEqual({});
    expect(changedBy(groups, { do: "leave", kind: "skills", id: "one" })).toEqual({ one: false });
    expect(changedBy(groups, { do: "new", kind: "skills" })).toEqual({});
  });
});
