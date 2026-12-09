import { describe, expect, it } from "vitest";
import { uiRuleViolations } from "../../ui/tests/ui-rules-scan";

// Every app component source, as text (the scanner is documented in
// ui/tests/ui-rules-scan.ts; the kit runs the same scan in ui/tests).
const SOURCES = import.meta.glob<string>("../src/components/*.ts", { query: "?raw", import: "default", eager: true });

// docs/desktop-ui.md: icons are SVG from icons.ts, never text glyphs; button
// and menu-item labels never end in "…" (placeholders and in-progress text may).
describe("desktop UI rules", () => {
  it("reads every component source", () => {
    expect(Object.keys(SOURCES).length).toBeGreaterThan(30);
  });

  it("has no glyph icons in the components", () => {
    expect(uiRuleViolations(SOURCES).filter((v) => !v.endsWith("…"))).toEqual([]);
  });

  it("has no action label ending in an ellipsis", () => {
    expect(uiRuleViolations(SOURCES).filter((v) => v.endsWith("…"))).toEqual([]);
  });
});
