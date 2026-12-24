import { describe, expect, it } from "vitest";
import { ellipsisViolations, glyphViolations, uiRuleViolations } from "./ui-rules-scan";

// Every kit source (components and internals) and the gallery, as text.
const SOURCES = import.meta.glob<string>(["../src/**/*.ts", "../gallery.ts"], { query: "?raw", import: "default", eager: true });

/**
 * The one allowed exception: the credential-source chip's filled / hollow
 * mark (`nsb-chip source=…`, "● Stored", "○ Missing" in ui-kit.html) is
 * part of the chip's text, not an icon or an action.
 */
function allowed(violation: string): boolean {
  const m = /^(.+):(\d+) (.+)$/.exec(violation);
  if (!m || m[1] !== "../src/chip.ts" || !["●", "○"].includes(m[3])) return false;
  // The SOURCES preset row itself: `<source>: ["<tone>", "<Label>", "●|○"]`.
  const line = SOURCES[m[1]]?.split(/\r?\n/)[Number(m[2]) - 1] ?? "";
  return /^\s*"?[\w-]+"?: \["\w+", "[^"]+", "[●○]"\],?$/.test(line);
}

// docs/desktop-ui.md: icons are SVG, never text glyphs; actions never end in "…".
describe("kit UI rules", () => {
  it("reads every kit source", () => {
    expect(Object.keys(SOURCES).length).toBeGreaterThan(20);
  });

  it("has no glyph icons and no action label ending in an ellipsis", () => {
    expect(uiRuleViolations(SOURCES).filter((v) => !allowed(v))).toEqual([]);
  });

  it("the scanner catches what it should and skips comments, css and genuine text", () => {
    const src = [
      "// ✕ in a comment",
      "const styles = css`.x::after { content: \"▾\"; }`;",
      "html`<button title=\"Close\">✕</button>`;",
      "html`<span>⎇ main · ⌘K → next</span>`;",
      "html`<button @click=${() => go(a > b)}>Pull…</button>`;",
      "html`<button>${busy ? \"Applying…\" : \"Apply\"}</button>`;",
      "html`<div role=\"menuitem\">${icon}Open folder…<span>⌘O</span></div>`;",
      "const ITEMS = [{ label: \"Import sandbox.yml…\" }];",
      "html`<input placeholder=\"Filter…\" />`;",
      "html`<button>${icon}<span class=\"ph\">Search sandboxes…</span></button>`;",
      "html`<button title=\"Set…\" aria-label=\"Kill…\">${icon}</button>`;",
      "const ACTIONS = [{ title: \"Rename…\", text: \"Loading…\" }];"
    ].join("\n");
    expect(glyphViolations("f.ts", src)).toEqual([{ file: "f.ts", line: 3, text: "✕" }]);
    expect(ellipsisViolations("f.ts", src).map((v) => `${v.line} ${v.text}`)).toEqual([
      "5 Pull…",
      "7 Open folder…",
      "11 Set…",
      "8 Import sandbox.yml…",
      "11 Kill…",
      "12 Rename…"
    ]);
  });
});
