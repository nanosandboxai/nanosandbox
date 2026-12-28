import { afterEach, describe, expect, it, vi } from "vitest";
import "../src/select";
import type { NsbSelect, SelectOption } from "../src/select";
import type { ValueDetail } from "../src/text-field";
import { key, mount, part, parts, record, settle } from "./helpers";

const AGENTS: SelectOption[] = [
  { value: "claude", label: "Claude Code", meta: "claude-opus-4" },
  { value: "codex", label: "Codex", meta: "gpt-5" },
  { value: "goose", label: "Goose" },
  { value: "opencode", label: "OpenCode" },
  { value: "gemini", label: "Gemini CLI", meta: "no key", disabled: true }
];

async function select(set: (s: NsbSelect) => void = () => undefined): Promise<NsbSelect> {
  return mount("nsb-select", (s) => {
    s.options = AGENTS;
    s.value = "claude";
    s.label = "Default agent";
    set(s);
  });
}
const trigger = (el: NsbSelect) => part(el, '[role="combobox"]');
const activeLabel = (el: NsbSelect) => {
  const id = trigger(el).getAttribute("aria-activedescendant");
  return id ? el.shadowRoot?.getElementById(id)?.textContent?.trim() : undefined;
};

afterEach(() => {
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 768 });
});

describe("nsb-select", () => {
  it("renders a combobox with the selected label and aria wiring", async () => {
    const el = await select();
    const t = trigger(el);
    expect(t.textContent).toContain("Claude Code");
    expect(t.getAttribute("aria-haspopup")).toBe("listbox");
    expect(t.getAttribute("aria-expanded")).toBe("false");
    expect(t.hasAttribute("aria-controls")).toBe(false);
    expect(t.getAttribute("aria-label")).toBe("Default agent");
    expect(t.getAttribute("tabindex")).toBe("0");
    expect(el.shadowRoot?.querySelector("select")).toBeNull();
  });

  it("shows the placeholder when nothing is selected", async () => {
    const el = await select((s) => {
      s.value = "";
      s.placeholder = "Choose a model";
    });
    expect(part(el, ".val.placeholder").textContent).toBe("Choose a model");
  });

  it("opens with ArrowDown on the selected option and moves with arrows, skipping disabled and wrapping", async () => {
    const el = await select();
    const t = trigger(el);
    expect(key(t, "ArrowDown")).toBe(true);
    await settle(el);
    expect(t.getAttribute("aria-expanded")).toBe("true");
    const list = part(el, '[role="listbox"]');
    expect(t.getAttribute("aria-controls")).toBe(list.id);
    expect(activeLabel(el)).toContain("Claude Code");
    key(t, "ArrowDown");
    await settle(el);
    expect(activeLabel(el)).toContain("Codex");
    key(t, "End");
    await settle(el);
    expect(activeLabel(el)).toContain("OpenCode");
    key(t, "ArrowDown");
    await settle(el);
    expect(activeLabel(el)).toContain("Claude Code");
    key(t, "ArrowUp");
    await settle(el);
    expect(activeLabel(el)).toContain("OpenCode");
    key(t, "Home");
    await settle(el);
    expect(activeLabel(el)).toContain("Claude Code");
  });

  it("marks the selected option with a check and disabled options aria-disabled", async () => {
    const el = await select();
    await el.show();
    const opts = parts(el, '[role="option"]');
    expect(opts.map((o) => o.getAttribute("aria-selected"))).toEqual(["true", "false", "false", "false", "false"]);
    expect(opts[4].getAttribute("aria-disabled")).toBe("true");
    expect(opts[0].querySelector(".check")).toBeTruthy();
    expect(opts[0].querySelector(".meta")?.textContent).toBe("claude-opus-4");
  });

  it("typeahead jumps to the option starting with the typed text", async () => {
    const el = await select();
    const t = trigger(el);
    key(t, "ArrowDown");
    await settle(el);
    key(t, "o");
    await settle(el);
    expect(activeLabel(el)).toContain("OpenCode");
    key(t, "g");
    await settle(el);
    // "og" matches nothing; the highlight stays put.
    expect(activeLabel(el)).toContain("OpenCode");
  });

  it("Enter picks the highlighted option, fires change and closes", async () => {
    const el = await select();
    const changes = record<ValueDetail>(el, "change");
    const t = trigger(el);
    key(t, "ArrowDown");
    await settle(el);
    key(t, "ArrowDown");
    key(t, "Enter");
    await settle(el);
    expect(el.value).toBe("codex");
    expect(changes).toEqual([{ value: "codex" }]);
    expect(t.getAttribute("aria-expanded")).toBe("false");
    expect(t.hasAttribute("aria-activedescendant")).toBe(false);
    expect(t.hasAttribute("aria-controls")).toBe(false);
    expect(t.textContent).toContain("Codex");
  });

  it("Space opens and picks; picking the current value fires nothing", async () => {
    const el = await select();
    const changes = record<ValueDetail>(el, "change");
    const t = trigger(el);
    key(t, " ");
    await settle(el);
    expect(el.expanded).toBe(true);
    key(t, " ");
    await settle(el);
    expect(el.expanded).toBe(false);
    expect(changes).toEqual([]);
  });

  it("Esc closes without picking and keeps focus on the trigger", async () => {
    const el = await select();
    const t = trigger(el);
    t.focus();
    key(t, "ArrowDown");
    await settle(el);
    key(t, "ArrowDown");
    expect(key(t, "Escape")).toBe(true);
    await settle(el);
    expect(el.expanded).toBe(false);
    expect(el.value).toBe("claude");
    expect(el.shadowRoot?.activeElement).toBe(t);
  });

  it("clicking an option picks it; disabled options are ignored", async () => {
    const el = await select();
    const changes = record<ValueDetail>(el, "change");
    trigger(el).click();
    await settle(el);
    const opts = parts(el, '[role="option"]');
    opts[4].click();
    expect(el.value).toBe("claude");
    expect(el.expanded).toBe(true);
    opts[2].click();
    await settle(el);
    expect(el.value).toBe("goose");
    expect(changes).toEqual([{ value: "goose" }]);
  });

  it("closes on an outside click", async () => {
    const el = await select();
    await el.show();
    document.body.click();
    await settle(el);
    expect(el.expanded).toBe(false);
  });

  it("flips upward when there is no room below", async () => {
    const el = await select();
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    trigger(el).getBoundingClientRect = () => new DOMRect(0, 260, 200, 28);
    const proto = HTMLElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, "offsetHeight");
    Object.defineProperty(proto, "offsetHeight", { configurable: true, get: () => 180 });
    try {
      await el.show();
      await settle(el);
      expect(el.up).toBe(true);
      expect(part(el, ".list").classList.contains("up")).toBe(true);
    } finally {
      if (original) Object.defineProperty(proto, "offsetHeight", original);
    }
  });

  it("sm size, mono and error reflect; error is announced", async () => {
    const el = await select((s) => {
      s.size = "sm";
      s.mono = true;
      s.error = "Choose a model";
    });
    expect(el.getAttribute("size")).toBe("sm");
    expect(el.hasAttribute("mono")).toBe(true);
    const t = trigger(el);
    expect(t.getAttribute("aria-invalid")).toBe("true");
    expect(t.getAttribute("aria-describedby")).toBe(part(el, ".help.err").id);
    expect(part(el, 'slot[name="icon"]')).toBeTruthy();
  });

  it("disabled cannot open", async () => {
    const el = await select((s) => (s.disabled = true));
    const t = trigger(el);
    expect(t.getAttribute("tabindex")).toBe("-1");
    expect(t.getAttribute("aria-disabled")).toBe("true");
    t.click();
    key(t, "ArrowDown");
    await settle(el);
    expect(el.expanded).toBe(false);
  });

  it("a hide during the opening render leaves no document listener behind", async () => {
    const el = await select();
    const add = vi.spyOn(document, "addEventListener");
    const opening = el.show();
    el.hide(false);
    await opening;
    await settle(el);
    expect(add.mock.calls.filter(([type]) => type === "click")).toEqual([]);
    add.mockRestore();
  });

  it("data-state=open draws the list open in place with the active option highlighted", async () => {
    const el = await select((s) => {
      s.dataset.state = "open";
      s.active = 1;
    });
    const t = trigger(el);
    const list = part(el, '[role="listbox"]');
    expect(list.hasAttribute("popover")).toBe(false);
    expect(list.classList.contains("open")).toBe(true);
    expect(t.getAttribute("aria-expanded")).toBe("true");
    expect(t.getAttribute("aria-controls")).toBe(list.id);
    expect(activeLabel(el)).toContain("Codex");
    expect(parts(el, ".option.active").length).toBe(1);
    t.click();
    key(t, "ArrowDown");
    await settle(el);
    expect(el.expanded).toBe(false);
    expect(part(el, '[role="listbox"]').classList.contains("open")).toBe(true);
  });
});
