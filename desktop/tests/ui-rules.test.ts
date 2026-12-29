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

  // docs/desktop-ui.md "The look": colours and type sizes come from the tokens.
  // The window controls draw the system's own colours.
  it("types no colour and no font size in the components", () => {
    const typed = Object.entries(SOURCES)
      .filter(([f]) => f.startsWith("../src/components/") && !f.endsWith("/nsb-window-controls.ts"))
      .flatMap(([f, src]) =>
        src
          .split("\n")
          .map((line, i) => ({ line, at: `${f}:${i + 1}` }))
          .filter(({ line }) => /^\s*(?!mask-image)[\w-]+:.*(#[0-9a-f]{3,8}\b|rgba?\(\s*\d)/i.test(line) || /^\s*font(-size)?:\s*([\w ]+ )?\d+px/.test(line))
          .map(({ line, at }) => `${at} ${line.trim()}`)
      );
    expect(typed).toEqual([]);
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

  // docs/desktop-ui.md "Field validation": every kit text field / combobox
  // declares what it holds (a rule from src/validation.ts via fieldRules(),
  // a `kind`, or a `validate` hook), or says why it is free text.
  it("gives every text field and combobox a rule or a free-text reason", () => {
    expect(unruledFields(SOURCES)).toEqual([]);
  });

  it("the field-rule scan reads whole tags and takes a free-text reason", () => {
    const src = [
      "html`<nsb-text-field placeholder=\"<auto>\" .value=${x > 1 ? a : b}></nsb-text-field>",
      "<nsb-text-field ${fieldRules(RULES.cpus())}></nsb-text-field>",
      "<nsb-combobox kind=\"env-name\"></nsb-combobox>",
      "<!-- free text: a filter -->",
      "<nsb-text-field type=\"search\"></nsb-text-field>",
      "<!-- free text: -->",
      "<nsb-combobox></nsb-combobox>",
      "<nsb-text-field kind=\"text\"></nsb-text-field>`;"
    ].join("\n");
    expect(unruledFields({ "../src/components/x.ts": src })).toEqual([
      "../src/components/x.ts:1 <nsb-text-field",
      "../src/components/x.ts:7 <nsb-combobox",
      "../src/components/x.ts:8 <nsb-text-field"
    ]);
  });
});

/**
 * `<file>:<line> <tag` for each `nsb-text-field` / `nsb-combobox` in a
 * component whose opening tag has no `fieldRules(`, `kind=` (other than
 * `kind="text"`) or `.validate=`
 * and is not preceded (within two lines) by a `free text: <reason>` comment.
 */
function unruledFields(sources: Record<string, string>): string[] {
  const found: string[] = [];
  for (const [file, src] of Object.entries(sources)) {
    if (!file.startsWith("../src/components/")) continue;
    for (const m of src.matchAll(/<(nsb-text-field|nsb-combobox)\b/g)) {
      const start = m.index ?? 0;
      // The opening tag ends at the first ">" outside a ${…} expression.
      let depth = 0;
      let end = start;
      for (; end < src.length; end++) {
        if (src[end] === '"' && depth === 0) {
          // A quoted attribute value ("nanosb/<auto>") is skipped whole.
          const q = src.indexOf('"', end + 1);
          end = q < 0 ? src.length : q;
        } else if (src.startsWith("${", end)) depth++;
        else if (src[end] === "}" && depth > 0) depth--;
        else if (src[end] === ">" && depth === 0) break;
      }
      const tag = src.slice(start, end);
      // `kind="text"` says nothing: it still needs a free-text reason.
      if (/fieldRules\(|\bkind=(?!"?text\b)|\.validate=/.test(tag)) continue;
      const line = src.slice(0, start).split("\n").length;
      const before = src.split("\n").slice(Math.max(0, line - 3), line).join("\n");
      if (/free text:\s*(?!-->)\S/.test(before)) continue;
      found.push(`${file}:${line} <${m[1]}`);
    }
  }
  return found;
}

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
