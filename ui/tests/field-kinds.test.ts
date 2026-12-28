import { describe, expect, it } from "vitest";
import "../src/combobox";
import "../src/text-field";
import { fieldProblem, keepChars, type InputKind } from "../src/text-field";
import type { ValueDetail } from "../src/text-field";
import { mount, part, parts, record, settle } from "./helpers";

/** Fire a `beforeinput` for `data`; true when the field refused it. */
function before(input: HTMLElement, data: string, init: InputEventInit = {}): boolean {
  const ev = new InputEvent("beforeinput", { data, inputType: "insertText", cancelable: true, bubbles: true, composed: true, ...init });
  input.dispatchEvent(ev);
  return ev.defaultPrevented;
}

/** Put `text` in the native input as a paste would, then fire `input`. */
function paste(input: HTMLInputElement, text: string): void {
  input.value = text;
  input.dispatchEvent(new InputEvent("input", { inputType: "insertFromPaste", bubbles: true, composed: true }));
}

describe("input kinds: characters", () => {
  const cases: [InputKind, string, string][] = [
    ["integer", "4", "a"],
    ["decimal", ".", "e"],
    ["name", "my.vol-1_", "/"],
    ["env-name", "A_1", "-"],
    ["git-ref", "feat/x-1", " "],
    ["git-ref", "a", "~"],
    ["path", "/Users/me/p q", "\u0001"],
    ["url", "https://x", " "],
    ["text", "anything at all", ""]
  ];
  for (const [kind, ok, bad] of cases) {
    it(`${kind} accepts ${JSON.stringify(ok)}${bad ? ` and blocks ${JSON.stringify(bad)}` : ""}`, async () => {
      const el = await mount("nsb-text-field", (f) => (f.kind = kind));
      const input = part<HTMLInputElement>(el, "input");
      expect(before(input, ok)).toBe(false);
      if (bad) expect(before(input, bad)).toBe(true);
    });
  }

  it("a number field blocks letters and, with min ≥ 0, the minus sign", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.type = "number";
      f.kind = "integer";
      f.min = 1;
    });
    const input = part<HTMLInputElement>(el, "input");
    expect(before(input, "x")).toBe(true);
    expect(before(input, "-")).toBe(true);
    expect(before(input, "7")).toBe(false);
    expect(input.getAttribute("inputmode")).toBe("numeric");
  });

  it("never blocks IME composition", async () => {
    const el = await mount("nsb-text-field", (f) => (f.kind = "integer"));
    const input = part<HTMLInputElement>(el, "input");
    expect(before(input, "か", { inputType: "insertCompositionText", isComposing: true })).toBe(false);
  });

  it("filters pasted text, keeps the rest and says so", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.kind = "integer";
      f.help = "Whole vCPUs";
    });
    const inputs = record<ValueDetail>(el, "input");
    const input = part<HTMLInputElement>(el, "input");
    paste(input, "1a2b");
    await settle(el);
    expect(el.value).toBe("12");
    expect(input.value).toBe("12");
    expect(inputs).toEqual([{ value: "12" }]);
    expect(part(el, ".help").textContent?.trim()).toBe("Some characters were left out (digits only)");
    paste(input, "123");
    await settle(el);
    expect(part(el, ".help").textContent?.trim()).toBe("Whole vCPUs");
  });

  it("filters a paste at beforeinput; without execCommand the rest goes in directly", async () => {
    const el = await mount("nsb-text-field", (f) => (f.kind = "integer"));
    const input = part<HTMLInputElement>(el, "input");
    expect(typeof document.execCommand).not.toBe("function");
    expect(before(input, "8 GB", { inputType: "insertFromPaste" })).toBe(true);
    await settle(el);
    expect(input.value).toBe("8");
    expect(el.value).toBe("8");
    expect(part(el, ".help").textContent?.trim()).toBe("Some characters were left out (digits only)");
    // Nothing left to insert: refused, with the note.
    expect(before(input, "GB", { inputType: "insertFromPaste" })).toBe(true);
    expect(input.value).toBe("8");
  });

  it("a decimal takes a comma as its separator and keeps one", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.type = "number";
      f.kind = "decimal";
      f.min = 0.5;
      f.step = 0.5;
    });
    const input = part<HTMLInputElement>(el, "input");
    // Pasted "2,5" is 2.5 GB, not 25; nothing was dropped, so no note.
    paste(input, "2,5");
    await settle(el);
    expect([el.value, el.note]).toEqual(["2.5", ""]);
    // A second separator is refused, with the note.
    input.setSelectionRange(3, 3);
    expect(before(input, ",")).toBe(true);
    expect(before(input, ".")).toBe(true);
    await settle(el);
    expect(el.value).toBe("2.5");
    expect(part(el, ".help").textContent?.trim()).toBe("Some characters were left out (digits and one . only)");
    paste(input, "1.5.2");
    await settle(el);
    expect([el.value, el.note]).toEqual(["1.52", "Some characters were left out (digits and one . only)"]);
    // A typed comma goes in as a dot.
    paste(input, "3");
    input.setSelectionRange(1, 1);
    expect(before(input, ",")).toBe(true);
    await settle(el);
    expect(el.value).toBe("3.");
  });

  it("keepChars drops what a kind cannot hold", () => {
    expect(keepChars("env-name", "MY-KEY 1")).toBe("MYKEY1");
    expect(keepChars("integer", "-12", false)).toBe("12");
    expect(keepChars("text", "a b")).toBe("a b");
    expect(keepChars("decimal", "2,5")).toBe("2.5");
    expect(keepChars("decimal", "1.2.3")).toBe("1.23");
    expect(keepChars("decimal", "5", true, true)).toBe("5");
    expect(keepChars("decimal", ".", true, true)).toBe("");
  });
});

describe("input kinds: values", () => {
  it("fieldProblem checks shape, length, range and step, then the hook", () => {
    expect(fieldProblem("", { kind: "integer" })).toBe("");
    expect(fieldProblem("", { required: true })).toBe("Fill in this field.");
    expect(fieldProblem("1.5", { kind: "integer" })).toBe("Enter a whole number");
    expect(fieldProblem("1.2.3", { kind: "decimal" })).toBe("Enter a number");
    expect(fieldProblem("0", { kind: "integer", min: 1, max: 10 })).toBe("Use a value from 1 to 10");
    expect(fieldProblem("0", { kind: "integer", min: 1 })).toBe("Use at least 1");
    expect(fieldProblem("11", { kind: "integer", max: 10 })).toBe("Use at most 10");
    expect(fieldProblem("1.25", { kind: "decimal", min: 0.5, step: 0.5 })).toBe("Use steps of 0.5");
    expect(fieldProblem("1.5", { kind: "decimal", min: 0.5, step: 0.5 })).toBe("");
    expect(fieldProblem("1500", { kind: "integer", min: 1000, step: 1000 })).toBe("");
    expect(fieldProblem("500", { kind: "integer", min: 1000, max: 100000 })).toBe("Use a value from 1,000 to 100,000");
    expect(fieldProblem("1ABC", { kind: "env-name" })).toBe("Start with a letter or _");
    expect(fieldProblem("a b", { kind: "name" })).toBe("Letters, digits, . _ - only");
    expect(fieldProblem("example.com", { kind: "url" })).toBe("Enter a full URL (https://…)");
    expect(fieldProblem("abcd", { maxlength: 3 })).toBe("Use at most 3 characters");
    expect(fieldProblem("x", { validate: (v) => (v === "x" ? "Not x" : "") })).toBe("Not x");
  });

  it("shows the message once left, sets aria-invalid and validity, and the hook decides last", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.kind = "name";
      f.maxlength = 63;
      f.validate = (v) => (v === "." || v === ".." ? "Not . or .." : "");
    });
    const input = part<HTMLInputElement>(el, "input");
    expect(el.checkValidity()).toBe(true);
    el.value = "..";
    await settle(el);
    expect(el.checkValidity()).toBe(false);
    expect(el.validationMessage).toBe("Not . or ..");
    expect(input.hasAttribute("aria-invalid")).toBe(false);
    input.dispatchEvent(new Event("blur"));
    await settle(el);
    expect(part(el, ".help.err").textContent?.trim()).toBe("Not . or ..");
    expect(input.getAttribute("aria-invalid")).toBe("true");
    el.value = "pgdata";
    await settle(el);
    expect(el.checkValidity()).toBe(true);
    expect(el.shadowRoot?.querySelector(".help.err")).toBeNull();
  });

  it("the message of a field left by a press waits for the end of the click", async () => {
    const el = await mount("nsb-text-field", (f) => (f.required = true));
    const input = part<HTMLInputElement>(el, "input");
    for (const end of ["pointerup", "pointercancel"]) {
      el.touched = false;
      window.dispatchEvent(new Event("pointerdown"));
      input.dispatchEvent(new Event("blur"));
      await settle(el);
      expect(el.touched).toBe(false);
      window.dispatchEvent(new Event(end));
      expect(el.touched).toBe(false);
      await new Promise((done) => setTimeout(done, 1));
      expect(el.touched).toBe(true);
    }
    // The keyboard: at once.
    el.touched = false;
    input.dispatchEvent(new Event("blur"));
    expect(el.touched).toBe(true);
  });

  it("reportValidity shows the message without a blur", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.kind = "integer";
      f.min = 1;
      f.value = "0";
    });
    expect(el.reportValidity()).toBe(false);
    await settle(el);
    expect(part(el, ".help.err").textContent?.trim()).toBe("Use at least 1");
  });

  it("an app error wins over the rule message", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.kind = "integer";
      f.value = "x";
      f.error = "Taken";
    });
    expect(el.validationMessage).toBe("Taken");
  });

  it("the stepper clamps; a typed value is left alone", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.type = "number";
      f.kind = "decimal";
      f.min = 0.5;
      f.max = 2;
      f.step = 0.5;
      f.value = "9";
    });
    const [less] = parts<HTMLButtonElement>(el, ".stepper button");
    less.click();
    expect(el.value).toBe("2");
  });
});

describe("nsb-combobox kinds", () => {
  it("blocks, filters and validates like the text field", async () => {
    const el = await mount("nsb-combobox", (c) => {
      c.kind = "env-name";
      c.options = [{ value: "OPENAI_API_KEY" }];
      c.validate = (v) => (v === "PATH" ? "PATH is reserved" : "");
    });
    const input = part<HTMLInputElement>(el, "input");
    expect(before(input, "-")).toBe(true);
    expect(before(input, "A")).toBe(false);
    paste(input, "MY KEY");
    await settle(el);
    expect(el.value).toBe("MYKEY");
    expect(part(el, ".help").textContent?.trim()).toBe("Some characters were left out (letters, digits and _ only)");
    el.value = "PATH";
    await settle(el);
    expect(el.checkValidity()).toBe(false);
    input.dispatchEvent(new FocusEvent("blur"));
    await settle(el);
    expect(part(el, ".help.err").textContent?.trim()).toBe("PATH is reserved");
    expect(input.getAttribute("aria-invalid")).toBe("true");
  });
});
