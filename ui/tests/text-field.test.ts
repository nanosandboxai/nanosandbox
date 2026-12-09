import { describe, expect, it, vi } from "vitest";
import "../src/text-field";
import type { ValueDetail } from "../src/text-field";
import { key, mount, part, parts, record, settle } from "./helpers";

describe("nsb-text-field", () => {
  it("renders the value, placeholder and accessible name", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.value = "api-refactor";
      f.placeholder = "sandbox name";
      f.label = "Name";
    });
    const input = part<HTMLInputElement>(el, "input");
    expect(input.value).toBe("api-refactor");
    expect(input.getAttribute("placeholder")).toBe("sandbox name");
    expect(input.getAttribute("aria-label")).toBe("Name");
    expect(input.type).toBe("text");
  });

  it("fires typed input and change events and keeps the native input event inside", async () => {
    const el = await mount("nsb-text-field");
    const inputs = record<ValueDetail>(el, "input");
    const changes = record<ValueDetail>(el, "change");
    let native = 0;
    el.addEventListener("input", (e) => {
      if (!(e instanceof CustomEvent)) native++;
    });
    const input = part<HTMLInputElement>(el, "input");
    input.value = "abc";
    input.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(el.value).toBe("abc");
    expect(inputs).toEqual([{ value: "abc" }]);
    expect(changes).toEqual([{ value: "abc" }]);
    expect(native).toBe(0);
  });

  it("help is described; error sets aria-invalid and replaces it", async () => {
    const el = await mount("nsb-text-field", (f) => (f.help = "Lowercase, dashes."));
    const input = part<HTMLInputElement>(el, "input");
    const help = part(el, ".help");
    expect(help.textContent?.trim()).toBe("Lowercase, dashes.");
    expect(input.getAttribute("aria-describedby")).toBe(help.id);
    expect(input.hasAttribute("aria-invalid")).toBe(false);

    el.error = "Use a-z, 0-9 and dashes.";
    await settle(el);
    const err = part(el, ".help.err");
    expect(err.textContent?.trim()).toBe("Use a-z, 0-9 and dashes.");
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(input.getAttribute("aria-describedby")).toBe(err.id);
    expect(el.getAttribute("error")).toBe("Use a-z, 0-9 and dashes.");
  });

  it("password has a reveal toggle", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.type = "password";
      f.value = "sk-demo";
    });
    const input = part<HTMLInputElement>(el, "input");
    const reveal = part<HTMLButtonElement>(el, ".reveal");
    expect(input.type).toBe("password");
    expect(reveal.getAttribute("aria-label")).toBe("Show");
    expect(reveal.getAttribute("aria-pressed")).toBe("false");
    reveal.click();
    await settle(el);
    expect(input.type).toBe("text");
    expect(reveal.getAttribute("aria-label")).toBe("Hide");
    expect(reveal.getAttribute("aria-pressed")).toBe("true");
  });

  it("number steps with the stepper and arrow keys, clamped to min/max", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.type = "number";
      f.value = "4";
      f.min = 1;
      f.max = 5;
    });
    const changes = record<ValueDetail>(el, "change");
    const input = part<HTMLInputElement>(el, "input");
    expect(input.getAttribute("role")).toBe("spinbutton");
    expect(input.getAttribute("aria-valuemin")).toBe("1");
    expect(input.getAttribute("aria-valuemax")).toBe("5");
    const [less, more] = parts<HTMLButtonElement>(el, ".stepper button");
    expect(less.getAttribute("aria-label")).toBe("Less");
    more.click();
    more.click();
    expect(el.value).toBe("5");
    expect(changes).toEqual([{ value: "5" }]);
    expect(key(input, "ArrowDown")).toBe(true);
    expect(el.value).toBe("4");
    less.click();
    less.click();
    less.click();
    less.click();
    expect(el.value).toBe("1");
    await settle(el);
    expect(input.getAttribute("aria-valuenow")).toBe("1");
  });

  it("search draws a leading glyph; prefix/suffix slots exist", async () => {
    const el = await mount("nsb-text-field", (f) => (f.type = "search"));
    expect(part(el, "svg.lead")).toBeTruthy();
    expect(part(el, 'slot[name="prefix"]')).toBeTruthy();
    expect(part(el, 'slot[name="suffix"]')).toBeTruthy();
    expect(part<HTMLInputElement>(el, "input").type).toBe("search");
  });

  it("disabled disables the input and stepping", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.type = "number";
      f.value = "2";
      f.disabled = true;
    });
    expect(part<HTMLInputElement>(el, "input").disabled).toBe(true);
    el.stepBy(1);
    expect(el.value).toBe("2");
  });

  it("number clamps a typed value to min/max on change and on blur", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.type = "number";
      f.min = 1;
      f.max = 32;
      f.value = "4";
    });
    const changes = record<ValueDetail>(el, "change");
    const input = part<HTMLInputElement>(el, "input");
    input.value = "64";
    input.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    input.dispatchEvent(new Event("change"));
    expect(el.value).toBe("32");
    expect(changes).toEqual([{ value: "32" }]);
    input.value = "0";
    input.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    input.dispatchEvent(new Event("blur"));
    expect(el.value).toBe("1");
    expect(changes).toEqual([{ value: "32" }, { value: "1" }]);
    // In range: blur reports nothing.
    input.dispatchEvent(new Event("blur"));
    expect(changes.length).toBe(2);
    await settle(el);
    expect(input.value).toBe("1");
  });

  it("multiline is a labelled 3-row textarea with the same events, value and validity", async () => {
    const el = await mount("nsb-text-field", (f) => {
      f.multiline = true;
      f.label = "Prompt";
      f.placeholder = "the task for the agent";
      f.help = "Sent with -p.";
      f.value = "fix the tests";
    });
    expect(el.shadowRoot?.querySelector("input")).toBeNull();
    const ta = part<HTMLTextAreaElement>(el, "textarea");
    expect([ta.getAttribute("rows"), ta.getAttribute("aria-label"), ta.placeholder, ta.value]).toEqual(["3", "Prompt", "the task for the agent", "fix the tests"]);
    expect(ta.getAttribute("aria-describedby")).toBe(part(el, ".help").id);
    expect(ta.getAttribute("spellcheck")).toBe("false");
    const inputs = record<ValueDetail>(el, "input");
    const changes = record<ValueDetail>(el, "change");
    ta.value = "line one\nline two";
    ta.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    ta.dispatchEvent(new Event("change"));
    expect(el.value).toBe("line one\nline two");
    expect(inputs).toEqual([{ value: "line one\nline two" }]);
    expect(changes).toEqual([{ value: "line one\nline two" }]);
    el.required = true;
    el.value = "";
    await settle(el);
    expect(ta.getAttribute("aria-required")).toBe("true");
    expect(el.checkValidity()).toBe(false);
  });

  it("focus() focuses the inner input itself, like a native field (no select-all)", async () => {
    const el = await mount("nsb-text-field", (f) => (f.value = "/"));
    const input = part<HTMLInputElement>(el, "input");
    const spy = vi.spyOn(input, "focus");
    el.focus();
    expect(spy).toHaveBeenCalledTimes(1);
    expect([input.selectionStart, input.selectionEnd]).toEqual([1, 1]);
  });
});
