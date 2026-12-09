import { describe, expect, it } from "vitest";
import { uiRuleViolations } from "../../ui/tests/ui-rules-scan";

// Every app source except the generated IPC bindings, as text (the scanner is
// documented in ui/tests/ui-rules-scan.ts; the kit runs the same scan in ui/tests).
const SOURCES = import.meta.glob<string>(["../src/**/*.ts", "!../src/ipc/bindings/**"], { query: "?raw", import: "default", eager: true });

// docs/desktop-ui.md: icons are SVG from icons.ts, never text glyphs; button
// and menu-item labels never end in "…" (placeholders and in-progress text may).
describe("desktop UI rules", () => {
  it("reads every app source but the generated bindings", () => {
    const files = Object.keys(SOURCES);
    expect(files.filter((f) => f.startsWith("../src/components/")).length).toBeGreaterThan(30);
    expect(files).toContain("../src/new-agent.ts");
    expect(files.filter((f) => f.includes("/ipc/bindings/"))).toEqual([]);
  });

  it("has no glyph icons in the components", () => {
    expect(uiRuleViolations(SOURCES).filter((v) => !v.endsWith("…"))).toEqual([]);
  });

  it("has no action label ending in an ellipsis", () => {
    expect(uiRuleViolations(SOURCES).filter((v) => v.endsWith("…"))).toEqual([]);
  });

  // docs/desktop-ui.md: every form control comes from the kit (nsb-text-field,
  // nsb-combobox, nsb-select, nsb-checkbox, …), never a native one.
  it("draws no native form control in the components", () => {
    expect(nativeControls(SOURCES)).toEqual([]);
  });

  it("the native-control scan catches tags and allows a written exception", () => {
    const src = ["// a <input> in a comment", "html`<label><input type=checkbox /></label>`;", "html`<nsb-text-field></nsb-text-field>`;", "html`<SELECT>`;"].join("\n");
    expect(nativeControls({ "../src/components/x.ts": src })).toEqual(["../src/components/x.ts:2 <input", "../src/components/x.ts:4 <SELECT"]);
    expect(nativeControls({ "../src/components/x.ts": src }, { "../src/components/x.ts:2": "test" })).toEqual(["../src/components/x.ts:4 <SELECT"]);
  });
});

/**
 * Native controls the kit replaces; an entry here needs a written reason
 * (`"<file>:<line>": "why the kit field cannot do it"`). None today: the
 * palette's command line and the menus' filters are kit fields too.
 */
const NATIVE_ALLOWED: Record<string, string> = {};

/** `<file>:<line> <tag` for each raw input / select / textarea / datalist in a component (comments skipped). */
function nativeControls(sources: Record<string, string>, allowed: Record<string, string> = NATIVE_ALLOWED): string[] {
  const found: string[] = [];
  for (const [file, src] of Object.entries(sources)) {
    if (!file.startsWith("../src/components/")) continue;
    src.split("\n").forEach((line, i) => {
      if (/^\s*(\/\/|\*|\/\*)/.test(line)) return;
      for (const m of line.matchAll(/<(input|select|textarea|datalist)\b/gi)) {
        const at = `${file}:${i + 1}`;
        if (!(at in allowed)) found.push(`${at} ${m[0]}`);
      }
    });
  }
  return found;
}
