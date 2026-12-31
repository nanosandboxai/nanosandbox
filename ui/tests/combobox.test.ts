import { describe, expect, it } from "vitest";
import "../src/combobox";
import type { ComboboxOption, NsbCombobox } from "../src/combobox";
import type { ValueDetail } from "../src/text-field";
import { key, mount, part, parts, record, settle } from "./helpers";

const MODELS: ComboboxOption[] = [
  { value: "claude-opus-4" },
  { value: "claude-sonnet-4-5-20250929" },
  { value: "anthropic/claude-3-7-sonnet-20250219-thinking-extended", detail: "long" },
  { value: "gpt-5", label: "GPT-5" }
];

async function combo(set: (c: NsbCombobox) => void = () => undefined): Promise<NsbCombobox> {
  return mount("nsb-combobox", (c) => {
    c.options = MODELS;
    c.label = "Model";
    set(c);
  });
}
const input = (el: NsbCombobox) => part<HTMLInputElement>(el, "input");
const labels = (el: NsbCombobox) => parts(el, '[role="option"] .lbl').map((o) => o.textContent?.trim());
const activeText = (el: NsbCombobox) => {
  const id = input(el).getAttribute("aria-activedescendant");
  return id ? el.shadowRoot?.getElementById(id)?.querySelector(".lbl")?.textContent?.trim() : undefined;
};
async function type(el: NsbCombobox, text: string): Promise<void> {
  const i = input(el);
  i.value = text;
  i.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
  await settle(el);
  await settle(el);
}

describe("nsb-combobox", () => {
  it("is a text input with the ARIA combobox wiring, closed at first", async () => {
    const el = await combo((c) => (c.placeholder = "Agent default"));
    const i = input(el);
    expect(i.getAttribute("role")).toBe("combobox");
    expect(i.getAttribute("aria-autocomplete")).toBe("list");
    expect(i.getAttribute("aria-expanded")).toBe("false");
    expect(i.getAttribute("aria-label")).toBe("Model");
    expect(i.placeholder).toBe("Agent default");
    expect(el.shadowRoot?.querySelector("datalist, select")).toBeNull();
    expect(el.shadowRoot?.querySelector('[role="listbox"]')).toBeNull();
  });

  it("ArrowDown opens every option, aria-controls points into the same shadow root", async () => {
    const el = await combo((c) => (c.value = "claude-opus-4"));
    expect(key(input(el), "ArrowDown")).toBe(true);
    await settle(el);
    await settle(el);
    const i = input(el);
    expect(i.getAttribute("aria-expanded")).toBe("true");
    const list = el.shadowRoot?.getElementById(i.getAttribute("aria-controls") ?? "");
    expect(list?.getAttribute("role")).toBe("listbox");
    // Opened, not typed: every option, the first highlighted.
    expect(labels(el)).toHaveLength(4);
    expect(activeText(el)).toBe("claude-opus-4");
  });

  it("typing filters case-insensitively by value or label and marks the match", async () => {
    const el = await combo();
    const seen = record<ValueDetail>(el, "input");
    await type(el, "CLAUDE");
    expect(seen).toEqual([{ value: "CLAUDE" }]);
    expect(input(el).getAttribute("aria-expanded")).toBe("true");
    expect(labels(el)).toEqual(["claude-opus-4", "claude-sonnet-4-5-20250929", "anthropic/claude-3-7-sonnet-20250219-thinking-extended"]);
    expect(parts(el, "mark")[0]?.textContent).toBe("claude");
    await type(el, "gpt");
    expect(labels(el)).toEqual(["GPT-5"]);
  });

  it("uses a custom filter", async () => {
    const el = await combo((c) => (c.filter = (o, t) => o.value.startsWith(t)));
    await type(el, "claude");
    expect(labels(el)).toEqual(["claude-opus-4", "claude-sonnet-4-5-20250929"]);
  });

  it("long options stay one line with an ellipsis and the full value as title", async () => {
    const el = await combo();
    key(input(el), "ArrowDown");
    await settle(el);
    const long = parts(el, '[role="option"]')[2];
    expect(long.getAttribute("title")).toBe("anthropic/claude-3-7-sonnet-20250219-thinking-extended");
    expect(long.querySelector(".meta")?.textContent).toBe("long");
    const style = getComputedStyle(part(el, ".lbl"));
    expect(style.textOverflow).toBe("ellipsis");
    expect(getComputedStyle(long).whiteSpace).toBe("nowrap");
  });

  it("↑/↓ move and wrap; Enter picks the highlighted option and fires change", async () => {
    const el = await combo();
    const changes = record<ValueDetail>(el, "change");
    await type(el, "claude");
    key(input(el), "ArrowDown");
    await settle(el);
    expect(activeText(el)).toBe("claude-opus-4");
    key(input(el), "ArrowUp");
    await settle(el);
    expect(activeText(el)).toBe("anthropic/claude-3-7-sonnet-20250219-thinking-extended");
    key(input(el), "ArrowDown");
    key(input(el), "ArrowDown");
    await settle(el);
    expect(activeText(el)).toBe("claude-sonnet-4-5-20250929");
    const ev = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, composed: true, cancelable: true });
    let outside = false;
    el.addEventListener("keydown", () => (outside = true));
    input(el).dispatchEvent(ev);
    await settle(el);
    expect(ev.defaultPrevented).toBe(true);
    // A pick is the whole action: the host's Enter handler (send) does not run.
    expect(outside).toBe(false);
    expect(el.value).toBe("claude-sonnet-4-5-20250929");
    expect(changes).toEqual([{ value: "claude-sonnet-4-5-20250929" }]);
    expect(input(el).getAttribute("aria-expanded")).toBe("false");
  });

  it("Enter with nothing highlighted keeps the typed text and lets the event through", async () => {
    const el = await combo();
    const changes = record<ValueDetail>(el, "change");
    await type(el, "my-model");
    expect(key(input(el), "Enter")).toBe(false);
    await settle(el);
    expect(el.value).toBe("my-model");
    expect(changes).toEqual([{ value: "my-model" }]);
  });

  it("Esc closes and keeps the text; a second Esc is not handled (it clears nothing)", async () => {
    const el = await combo();
    await type(el, "claude");
    expect(key(input(el), "Escape")).toBe(true);
    await settle(el);
    expect(input(el).getAttribute("aria-expanded")).toBe("false");
    expect(key(input(el), "Escape")).toBe(false);
    expect(el.value).toBe("claude");
  });

  it("Tab accepts the typed text, not the highlighted option", async () => {
    const el = await combo();
    const changes = record<ValueDetail>(el, "change");
    await type(el, "claude");
    key(input(el), "ArrowDown");
    expect(key(input(el), "Tab")).toBe(false);
    input(el).dispatchEvent(new FocusEvent("blur"));
    await settle(el);
    expect(el.value).toBe("claude");
    expect(changes).toEqual([{ value: "claude" }]);
  });

  it("a click on the field shows every option; clicking an option picks it", async () => {
    const el = await combo((c) => (c.value = "gpt-5"));
    const changes = record<ValueDetail>(el, "change");
    input(el).click();
    await settle(el);
    expect(labels(el)).toHaveLength(4);
    parts(el, '[role="option"]')[0].click();
    await settle(el);
    expect(el.value).toBe("claude-opus-4");
    input(el).click();
    await settle(el);
    parts(el, '[role="option"]')[3].click();
    await settle(el);
    expect(el.value).toBe("gpt-5");
    expect(changes).toEqual([{ value: "claude-opus-4" }, { value: "gpt-5" }]);
  });

  it("shows No matches only when there are options, and never opens without any", async () => {
    const el = await combo();
    await type(el, "zzz");
    expect(part(el, ".empty").textContent).toBe("No matches");
    expect(parts(el, '[role="option"]')).toHaveLength(0);
    const none = await combo((c) => (c.options = []));
    await type(none, "zzz");
    expect(input(none).getAttribute("aria-expanded")).toBe("false");
    expect(none.shadowRoot?.querySelector(".empty")).toBeNull();
  });

  it("help, error and description are wired to the input", async () => {
    const el = await combo((c) => {
      c.help = "Blank uses the agent's default.";
      c.description = "From the provider catalog.";
    });
    const ids = input(el).getAttribute("aria-describedby")?.split(" ") ?? [];
    expect(ids).toHaveLength(2);
    el.error = "Unknown model.";
    await settle(el);
    expect(input(el).getAttribute("aria-invalid")).toBe("true");
    expect(part(el, ".help.err").textContent).toContain("Unknown model.");
  });

  it("is form-associated: reset restores the first value; required without a value is invalid", async () => {
    const el = await combo((c) => (c.value = "gpt-5"));
    await type(el, "other");
    el.formResetCallback();
    await settle(el);
    expect(el.value).toBe("gpt-5");
    el.required = true;
    el.value = "";
    await settle(el);
    expect(el.checkValidity()).toBe(false);
    expect(el.validationMessage).toBe("Fill in this field.");
  });

  it("uses the shared control width", async () => {
    const el = await combo();
    expect(getComputedStyle(el).width).toBe("280px");
  });

  it("ignores keys during IME composition (Enter confirms the candidate, not an option)", async () => {
    const el = await combo();
    const changes = record<ValueDetail>(el, "change");
    await type(el, "claude");
    key(input(el), "ArrowDown");
    await settle(el);
    expect(key(input(el), "Enter", { isComposing: true })).toBe(false);
    expect(key(input(el), "ArrowDown", { keyCode: 229 } as KeyboardEventInit)).toBe(false);
    await settle(el);
    expect(el.value).toBe("claude");
    expect(changes).toEqual([]);
    expect(input(el).getAttribute("aria-expanded")).toBe("true");
  });
});

describe("an inline combobox", () => {
  it("keeps its options in the page and tells a picked one", async () => {
    const el = document.createElement("nsb-combobox");
    el.inline = true;
    el.options = [{ value: "one" }, { value: "two" }];
    document.body.append(el);
    await el.updateComplete;
    const options = () => [...el.renderRoot.querySelectorAll<HTMLElement>("[role=option]")];
    const input = el.renderRoot.querySelector("input")!;
    expect(options()).toHaveLength(2);
    expect(input.getAttribute("aria-expanded")).toBe("true");
    expect(el.renderRoot.querySelector(".list")?.hasAttribute("popover")).toBe(false);
    const picked: string[] = [];
    el.addEventListener("pick", (e) => picked.push((e as CustomEvent<{ value: string }>).detail.value));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", cancelable: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", cancelable: true }));
    expect(picked).toEqual(["one"]);
    // Leaving the field leaves them there, and Esc is for the box around it.
    input.dispatchEvent(new Event("blur"));
    const esc = new KeyboardEvent("keydown", { key: "Escape", cancelable: true });
    input.dispatchEvent(esc);
    await el.updateComplete;
    expect(esc.defaultPrevented).toBe(false);
    expect(options().length).toBeGreaterThan(0);
    el.remove();
  });
});
