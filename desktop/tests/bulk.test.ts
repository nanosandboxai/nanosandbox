import { describe, expect, it } from "vitest";
import { bulkNotice, count, keepShown, listNames, nothingNotice, removable, runBulk, selectAllState, shortList, skippedLine, toggleId } from "../src/bulk";

const SANDBOX = ["sandbox", "sandboxes"] as const;

describe("bulk delete helpers", () => {
  it("words_counts_and_lists", () => {
    expect([count(1, SANDBOX), count(3, SANDBOX), count(0, SANDBOX)]).toEqual(["1 sandbox", "3 sandboxes", "0 sandboxes"]);
    expect([listNames([]), listNames(["a"]), listNames(["a", "b"]), listNames(["a", "b", "c"])]).toEqual(["", "a", "a and b", "a, b and c"]);
  });

  it("selection_state_toggle_and_pruning", () => {
    expect(selectAllState(["a", "b"], [])).toBe("none");
    expect(selectAllState(["a", "b"], ["b"])).toBe("some");
    expect(selectAllState(["a", "b"], ["b", "a"])).toBe("all");
    // An id selected but not shown does not count.
    expect(selectAllState(["a"], ["z"])).toBe("none");
    expect(toggleId(["a"], "b")).toEqual(["a", "b"]);
    expect(toggleId(["a", "b"], "a")).toEqual(["b"]);
    const sel = ["a", "b"];
    expect(keepShown(sel, ["a", "b", "c"])).toBe(sel);
    expect(keepShown(sel, ["b"])).toEqual(["b"]);
  });

  it("runs_every_target_in_order_and_keeps_going_after_a_failure", async () => {
    const seen: string[] = [];
    const targets = [
      { label: "a", item: "a", skip: null },
      { label: "b", item: "b", skip: "used by web" },
      { label: "c", item: "c", skip: null },
      { label: "d", item: "d", skip: null }
    ];
    expect(removable(targets).map((t) => t.label)).toEqual(["a", "c", "d"]);
    const report = await runBulk(targets, async (x) => {
      seen.push(x);
      if (x === "c") throw { code: "Conflict", message: "invalid_state: sandbox 'c' is busy" };
    });
    expect(seen).toEqual(["a", "c", "d"]);
    expect(report.removed).toEqual(["a", "d"]);
    expect(report.failed.map((f) => f.label)).toEqual(["c"]);
    expect(report.skipped).toEqual([{ label: "b", reason: "used by web" }]);
  });

  it("one_notification_for_the_result", () => {
    const busy = { code: "Conflict", message: "invalid_state: sandbox 'c' is busy" };
    // All removed: success, no detail.
    expect(bulkNotice({ removed: ["a", "b", "d"], failed: [], skipped: [] }, SANDBOX, "sandboxes")).toEqual({
      tone: "success",
      title: "3 sandboxes removed",
      detail: undefined,
      source: "sandboxes"
    });
    // Some failed: a warning naming each failure; the raw error for Copy details.
    const partial = bulkNotice({ removed: ["a", "b", "d"], failed: [{ label: "c", error: busy }], skipped: [{ label: "x", reason: "used by web" }] }, SANDBOX, "sandboxes");
    expect([partial.tone, partial.title]).toEqual(["warning", "3 sandboxes removed, 1 failed"]);
    expect(partial.detail).toMatch(/^c: .+ Skipped: x \(used by web\)\.$/);
    expect(partial.raw).toBe("c: Conflict: invalid_state: sandbox 'c' is busy");
    // None removed: an error.
    const none = bulkNotice({ removed: [], failed: [{ label: "c", error: busy }], skipped: [] }, SANDBOX, "sandboxes");
    expect([none.tone, none.title]).toEqual(["error", "Could not remove 1 sandbox"]);
    // Skipped rows are counted in a success.
    expect(bulkNotice({ removed: ["a"], failed: [], skipped: [{ label: "x", reason: "r" }] }, ["volume", "volumes"], "volumes").title).toBe("1 volume removed, 1 skipped");
    expect(skippedLine([])).toBe("");
    expect(nothingNotice([{ label: "pg-data", reason: "mounted in running pg-test" }], ["volume", "volumes"], "volumes")).toEqual({
      tone: "info",
      title: "No volumes to delete",
      detail: "Skipped: pg-data (mounted in running pg-test).",
      source: "volumes"
    });
  });

  it("a_confirm_names_five_and_the_result_names_all", async () => {
    const names = ["a", "b", "c", "d", "e", "f", "g"];
    expect(shortList(names)).toBe("a, b, c, d, e and 2 more");
    expect(shortList(names.slice(0, 5))).toBe("a, b, c, d and e");
    const skipped = names.map((label) => ({ label, reason: "r" }));
    expect(skippedLine(skipped, true)).toBe("Skipped: a (r), b (r), c (r), d (r), e (r) and 2 more.");
    expect(bulkNotice({ removed: names, failed: [], skipped: [] }, SANDBOX, "sandboxes").detail).toBe("Removed: a, b, c, d, e, f, g.");
    const seen: string[] = [];
    await runBulk(
      [
        { label: "a", item: 1, skip: null },
        { label: "x", item: 2, skip: "in use" },
        { label: "b", item: 3, skip: null }
      ],
      async () => {},
      (t) => seen.push(t)
    );
    expect(seen).toEqual(["Removing a (1 of 2)…", "Removing b (2 of 2)…"]);
  });
});
