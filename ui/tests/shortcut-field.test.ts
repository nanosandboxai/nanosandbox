import { describe, expect, it } from "vitest";
import "../src/shortcut-field";
import { shortcutParts, shortcutText } from "../src/shortcut-field";
import type { ValueDetail } from "../src/text-field";
import { key, mount, part, record, settle } from "./helpers";

const field = (el: Element) => part(el, '[role="button"]');

describe("nsb-shortcut-field", () => {
  it("draws the binding as key caps, glyphs on macOS", async () => {
    const el = await mount("nsb-shortcut-field", (f) => {
      f.value = "Meta+Shift+KeyK";
      f.mac = true;
      f.label = "Kill";
    });
    expect([...(el.shadowRoot?.querySelectorAll("kbd") ?? [])].map((k) => k.textContent)).toEqual(["⇧", "⌘", "K"]);
    expect(field(el).getAttribute("aria-label")).toBe("Kill, ⇧⌘K");
    el.mac = false;
    await settle(el);
    expect(field(el).getAttribute("aria-label")).toBe("Kill, Meta+Shift+K");
    expect(shortcutParts("Ctrl+Shift+Digit", false)).toEqual(["Ctrl", "Shift", "1–9"]);
    expect([shortcutText("Meta+Enter", true), shortcutText("Ctrl+Shift+Enter", false), shortcutText("Meta+Ctrl+KeyF", true)]).toEqual(["⌘⏎", "Ctrl+Shift+Enter", "⌃⌘F"]);
    expect(shortcutParts("", true)).toEqual([]);
  });

  it("records the next combination by code and fires change", async () => {
    const el = await mount("nsb-shortcut-field", (f) => (f.value = "Meta+KeyN"));
    const changes = record<ValueDetail>(el, "change");
    const f = field(el);
    f.click();
    await settle(el);
    expect(f.getAttribute("aria-pressed")).toBe("true");
    expect(f.textContent).toContain("Press keys");
    // A modifier alone waits; Shift+1 is taken by its code, not its "!".
    expect(key(f, "Shift", { shiftKey: true, code: "ShiftLeft" })).toBe(true);
    let outside = 0;
    document.body.addEventListener("keydown", () => outside++);
    expect(key(f, "!", { metaKey: true, shiftKey: true, code: "Digit1" })).toBe(true);
    await settle(el);
    expect(outside).toBe(0);
    expect(el.value).toBe("Meta+Shift+Digit1");
    expect(changes).toEqual([{ value: "Meta+Shift+Digit1" }]);
    expect(f.getAttribute("aria-pressed")).toBe("false");
    // Enter starts recording from the keyboard too.
    key(f, "Enter");
    await settle(el);
    expect(el.recording).toBe(true);
  });

  it("records a letter by the character it types, other keys by code", async () => {
    const el = await mount("nsb-shortcut-field");
    const f = field(el);
    // AZERTY: ⌘ + the key typing "w" (on the KeyZ position) is Meta+KeyW.
    f.click();
    key(f, "w", { metaKey: true, code: "KeyZ" });
    await settle(el);
    expect(el.value).toBe("Meta+KeyW");
    // Shift's capital is the same letter.
    f.click();
    key(f, "N", { ctrlKey: true, shiftKey: true, code: "KeyL" });
    await settle(el);
    expect(el.value).toBe("Ctrl+Shift+KeyN");
    // No ASCII letter typed (⌥ on macOS, another script): the code.
    f.click();
    key(f, "˚", { metaKey: true, altKey: true, code: "KeyK" });
    await settle(el);
    expect(el.value).toBe("Meta+Alt+KeyK");
    // AZERTY ⌘1 types "&": the digit's code.
    f.click();
    key(f, "&", { metaKey: true, code: "Digit1" });
    await settle(el);
    expect(el.value).toBe("Meta+Digit1");
  });

  it("Esc cancels, Backspace clears, Tab leaves", async () => {
    const el = await mount("nsb-shortcut-field", (f) => (f.value = "Meta+KeyN"));
    const changes = record<ValueDetail>(el, "change");
    const f = field(el);
    f.click();
    key(f, "Escape", { code: "Escape" });
    await settle(el);
    expect([el.recording, el.value, changes.length]).toEqual([false, "Meta+KeyN", 0]);
    f.click();
    expect(key(f, "Tab", { code: "Tab" })).toBe(false);
    expect(el.recording).toBe(false);
    f.click();
    key(f, "Backspace", { code: "Backspace" });
    await settle(el);
    expect(el.value).toBe("");
    expect(changes).toEqual([{ value: "" }]);
    expect(f.textContent).toContain("Not set");
  });

  it("shows why a combination is refused and keeps recording", async () => {
    const el = await mount("nsb-shortcut-field", (f) => (f.check = (c) => (c === "Ctrl+KeyC" ? "Ctrl+C is the terminal's" : "")));
    const changes = record<ValueDetail>(el, "change");
    const f = field(el);
    f.click();
    key(f, "c", { ctrlKey: true, code: "KeyC" });
    await settle(el);
    expect(part(el, ".e").textContent).toBe("Ctrl+C is the terminal's");
    expect([el.recording, changes.length]).toEqual([true, 0]);
    key(f, "k", { ctrlKey: true, altKey: true, code: "KeyK" });
    expect(changes).toEqual([{ value: "Ctrl+Alt+KeyK" }]);
  });

  it("digits: picks the modifiers for 1–9", async () => {
    const el = await mount("nsb-shortcut-field", (f) => {
      f.digits = true;
      f.mac = true;
    });
    const f = field(el);
    f.click();
    key(f, "k", { metaKey: true, code: "KeyK" });
    await settle(el);
    expect(part(el, ".e").textContent).toBe("Press modifiers with a digit 1–9");
    key(f, "3", { ctrlKey: true, metaKey: true, code: "Digit3" });
    await settle(el);
    expect(el.value).toBe("Meta+Ctrl+Digit");
    expect([...(el.shadowRoot?.querySelectorAll("kbd") ?? [])].map((k) => k.textContent)).toEqual(["⌃", "⌘", "1–9"]);
  });

  it("is a form control: value, reset, disabled", async () => {
    const form = document.createElement("form");
    document.body.append(form);
    const el = await mount("nsb-shortcut-field", (f) => (f.value = "Ctrl+Shift+KeyN"), form);
    const f = field(el);
    f.click();
    key(f, "o", { ctrlKey: true, shiftKey: true, code: "KeyO" });
    expect(el.value).toBe("Ctrl+Shift+KeyO");
    el.formResetCallback();
    expect(el.value).toBe("Ctrl+Shift+KeyN");
    el.disabled = true;
    await settle(el);
    f.click();
    expect(el.recording).toBe(false);
    expect(f.getAttribute("tabindex")).toBe("-1");
    expect(f.getAttribute("aria-disabled")).toBe("true");
  });
});
