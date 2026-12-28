import { describe, expect, it } from "vitest";
import { shellWord, shellWordOr } from "../src/shell";
import { cases } from "./shell-word-cases.json";

describe("a word of a command to copy", () => {
  it("is_quoted_as_the_rust_core_does", () => {
    for (const c of cases) {
      expect(shellWord(c.text, false), c.text).toBe(c.unix);
      expect(shellWord(c.text, true), c.text).toBe(c.windows);
    }
    expect(shellWordOr("-f", "name")).toBe("<name>");
  });
});
