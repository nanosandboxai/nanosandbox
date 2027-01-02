import { describe, expect, it } from "vitest";
import { PANEL_SECTIONS, SECTION_ORDER, inOrder, type SectionKey } from "../src/panel-sections";

describe("the sections of a sandbox's panel", () => {
  // Other programs draw this panel from a copy of panel-sections.json. Change the copies too when this fails.
  it("are_these_in_this_order_with_these_icons", () => {
    expect(SECTION_ORDER.map((key) => `${PANEL_SECTIONS[key].name} (${PANEL_SECTIONS[key].icon})`)).toEqual([
      "Details (sliders)",
      "Sessions (chat)",
      "Skills (book)",
      "MCP servers (plug)",
      "Secrets (key)",
      "Variables (lines)",
      "Artifacts (file)",
      "Outputs (download)",
      "Changes (pr)"
    ]);
  });

  it("each_says_when_it_is_empty", () => {
    for (const key of SECTION_ORDER) expect(PANEL_SECTIONS[key].empty, key).toMatch(key === "details" ? /^$/ : /^No .+\.$/);
  });

  it("stand_in_their_order_whatever_order_a_panel_names_them_in", () => {
    const parts = Object.fromEntries([...SECTION_ORDER].reverse().map((key) => [key, () => key])) as Record<SectionKey, () => unknown>;
    expect(inOrder(parts)).toEqual(SECTION_ORDER);
  });
});
