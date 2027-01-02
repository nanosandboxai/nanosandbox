import { describe, expect, it } from "vitest";
import { GIVEN_ALL, GIVEN_PROJECT, nearestFirst, onlyPicked, onlyPickedFiles, unseen } from "../src/launch-picks";
import type { ArtifactEntry } from "../src/ipc/bindings/ArtifactEntry";

describe("what a launch form sends", () => {
  it("names_each_default_that_is_not_ticked", () => {
    const all = [
      { id: "a", name: "a", default: true },
      { id: "b", name: "b", default: true },
      { id: "c", name: "c", default: false }
    ];
    expect(onlyPicked(all, { picked: [], excluded: [] })).toEqual({ picked: [], excluded: ["a", "b"] });
    expect(onlyPicked(all, { picked: ["b", "c"], excluded: ["gone"] })).toEqual({ picked: ["b", "c"], excluded: ["a"] });
  });

  it("names_each_file_that_the_project_has_and_that_is_not_ticked", () => {
    const file = (id: string, given: ArtifactEntry["given"]) => ({ id, name: id, given }) as ArtifactEntry;
    const all = [file("all", { to: "all" }), file("shop", { to: "projects", paths: ["/shop"] }), file("loose", { to: "picked" })];
    const none = { picked: [], excluded: [], files: ["/x"] };
    expect(onlyPickedFiles(all, none, "/shop")).toEqual({ picked: [], excluded: ["all", "shop"], files: ["/x"] });
    expect(onlyPickedFiles(all, { ...none, picked: ["shop"] }, null)).toEqual({ picked: ["shop"], excluded: ["all"], files: ["/x"] });
  });

  it("finds_what_became_a_default_meanwhile", () => {
    const e = (id: string, on: boolean) => ({ id, default: on });
    const goes = (x: { default: boolean }) => x.default;
    expect(unseen([e("a", true), e("b", false)], [e("a", true), e("b", true), e("c", false), e("d", true)], goes).map((x) => x.id)).toEqual(["b", "d"]);
  });

  it("offers_those_of_the_project_first", () => {
    const all = [{ id: 1 }, { id: 2, given: GIVEN_ALL }, { id: 3, given: GIVEN_PROJECT }, { id: 4 }];
    expect(nearestFirst(all).map((e) => e.id)).toEqual([3, 2, 1, 4]);
  });
});
