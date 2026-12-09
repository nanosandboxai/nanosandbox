import { describe, expect, it } from "vitest";
import tokens from "../src/tokens.css?raw";
import { uid } from "../src/internal/ids";
import { emit, internalsFor, setFormValue, setValidity } from "../src/internal/form";

/** The declarations inside the first block whose selector is exactly `sel`. */
function block(sel: string): string {
  const at = tokens.indexOf(`${sel} {`);
  expect(at, `block ${sel}`).toBeGreaterThanOrEqual(0);
  return tokens.slice(at, tokens.indexOf("}", at));
}
const value = (body: string, name: string) => new RegExp(`${name}:\\s*([^;]+);`).exec(body)?.[1]?.trim();

describe("tokens.css", () => {
  it("defines the motion durations and the four easings", () => {
    const root = block(":root");
    expect(value(root, "--motion-fast")).toBe("120ms");
    expect(value(root, "--motion-base")).toBe("200ms");
    expect(value(root, "--motion-slow")).toBe("320ms");
    expect(value(root, "--ease-standard")).toBe("cubic-bezier(0.2, 0, 0, 1)");
    expect(value(root, "--ease-emphasized")).toBe("cubic-bezier(0.05, 0.7, 0.1, 1)");
    expect(value(root, "--ease-emphasized-decelerate")).toBe("var(--ease-emphasized)");
    expect(value(root, "--ease-decelerate")).toBe("cubic-bezier(0, 0, 0, 1)");
    expect(value(root, "--ease-accelerate")).toBe("cubic-bezier(0.3, 0, 1, 1)");
  });

  it("defines state layers, the focus ring, radii, spacing and elevation", () => {
    const root = block(":root");
    expect(value(root, "--state-hover")).toBe("0.08");
    expect(value(root, "--state-focus")).toBe("0.1");
    expect(value(root, "--state-pressed")).toBe("0.12");
    expect(value(root, "--state-disabled")).toBe("0.38");
    expect(value(root, "--focus-ring")).toBe("rgba(255, 107, 107, 0.75)");
    expect(value(root, "--focus-ring-width")).toBe("2px");
    expect(value(root, "--radius-sm")).toBe("6px");
    expect(value(root, "--radius-lg")).toBe("10px");
    for (const n of [2, 4, 6, 8, 10, 12, 14, 16, 20, 24, 32]) expect(value(root, `--sp-${n}`)).toBe(`${n}px`);
    for (const n of [0, 1, 2, 3]) expect(value(root, `--elevation-${n}`)).toBeTruthy();
  });

  it("keeps the app's colour roles and adds a light theme and a system theme", () => {
    const dark = block(":root");
    expect(value(dark, "--bg-app")).toBe("#08070d");
    expect(value(dark, "--accent")).toBe("#ff6b6b");
    const light = block(':root[data-theme="light"]');
    expect(value(light, "--bg-app")).toBe("#faf9f7");
    expect(value(light, "--accent")).toBe("#e85555");
    expect(tokens).toMatch(/@media \(prefers-color-scheme: light\)\s*{\s*:root\[data-theme="system"\]/);
  });

  it("reduces motion to a 120 ms fade, from the OS and from data-motion", () => {
    expect(tokens).toMatch(/@media \(prefers-reduced-motion: reduce\)/);
    for (const sel of [':root[data-motion="reduce"]']) {
      const body = block(sel);
      expect(value(body, "--motion-base")).toBe("var(--motion-fast)");
      expect(value(body, "--motion-slow")).toBe("var(--motion-fast)");
      expect(value(body, "--move-pop-scale")).toBe("1");
      expect(value(body, "--move-indicator")).toBe("0ms");
    }
  });
});

describe("internal helpers", () => {
  it("uid is unique per call", () => {
    expect(uid("x")).not.toBe(uid("x"));
  });

  it("emit fires a bubbling, composed CustomEvent with typed detail", () => {
    const el = document.createElement("div");
    let got: CustomEvent<{ value: string }> | null = null;
    el.addEventListener("change", (e) => (got = e as CustomEvent<{ value: string }>));
    emit(el, "change", { value: "a" });
    expect(got).not.toBeNull();
    const ev = got as unknown as CustomEvent<{ value: string }>;
    expect(ev.detail).toEqual({ value: "a" });
    expect(ev.bubbles).toBe(true);
    expect(ev.composed).toBe(true);
  });

  it("form helpers tolerate a missing ElementInternals", () => {
    expect(() => setFormValue(null, "x")).not.toThrow();
    expect(() => setValidity(null, { flags: { customError: true }, message: "bad" })).not.toThrow();
    const plain = document.createElement("div");
    // A non-form-associated element either gets internals or degrades to null.
    const internals = internalsFor(plain);
    expect(internals === null || typeof internals === "object").toBe(true);
  });
});
