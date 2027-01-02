// The sandboxes of an add-on's places in the Sandboxes list.
import { describe, expect, it } from "vitest";
import type { AddOnPlace } from "../src/ipc/bindings/AddOnPlace";
import type { AddOnSandbox } from "../src/ipc/bindings/AddOnSandbox";
import { filterPlaceRows, placeLine, placeRows, placeState, placesRunning, rowActs, viewOf } from "../src/places";

const box = (id: string, state: AddOnSandbox["state"], part: Partial<AddOnSandbox> = {}): AddOnSandbox => ({
  id, name: `box-${id}`, agent: null, state, project: null, branch: null, started_ms: null, ends_ms: null, note: null, paused: false, steps: [], problem: null, facts: [], can: [], ...part
});
const place = (...sandboxes: AddOnSandbox[]): AddOnPlace => ({ id: "lab", name: "Acme Lab", icon: null, off: null, sandboxes });

describe("places", () => {
  const rows = placeRows([place(box("a", "running", { agent: "claude" }), box("b", "starting"), box("c", "stopping"), box("d", "stopped", { project: "webshop" }), box("e", "error"))]);
  const names = (filter: Parameters<typeof filterPlaceRows>[1], query = "") => filterPlaceRows(rows, filter, query).map((r) => r.key);

  it("filters_like_this_computers_sandboxes", () => {
    expect(names("all")).toHaveLength(5);
    expect(names("running")).toEqual(["lab/a", "lab/c"]);
    expect(names("stopped")).toEqual(["lab/d", "lab/e"]);
    expect(names("agents")).toEqual(["lab/a"]);
    expect(names("all", " WebShop ")).toEqual(["lab/d"]);
    expect(names("all", "acme")).toHaveLength(5);
    expect(placesRunning(rows)).toBe(1);
  });

  it("says_when_one_ends", () => {
    const line = (state: AddOnSandbox["state"], part: Partial<AddOnSandbox>) => placeLine(placeRows([place(box("a", state, part))])[0], 1_000);
    expect(line("running", { ends_ms: 61_000, note: "Shared" })).toBe("Ends in 1m · Shared");
    expect(line("running", { ends_ms: 500 })).toBe("Ending");
    expect(line("stopped", { ends_ms: 61_000 })).toBe("");
  });

  it("has_one_button_that_opens_it", () => {
    const acts = (...can: AddOnSandbox["can"]) => rowActs(placeRows([place(box("a", "running", { can }))])[0]);
    expect(acts("remove", "logs", "files", "terminal", "shell", "extend", "pause", "stop")).toEqual(["terminal", "pause", "stop", "remove"]);
    expect(acts("logs", "start", "remove")).toEqual(["logs", "start", "remove"]);
    expect(acts("resume")).toEqual(["resume"]);
    // Its changes are in the panel, not in a view.
    expect(acts("changes", "stop")).toEqual(["stop"]);
    expect([viewOf("terminal"), viewOf("changes"), viewOf("extend")]).toEqual(["agent", null, null]);
  });

  it("says_paused_before_running", () => {
    const state = (part: Partial<AddOnSandbox>) => placeState(placeRows([place(box("a", "running", part))])[0]);
    expect(state({ paused: true })).toEqual({ text: "paused", dot: "w" });
    expect(state({})).toEqual({ text: "running", dot: "" });
  });
});
