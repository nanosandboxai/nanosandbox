import { describe, expect, it, vi } from "vitest";
import "../src/menu";
import type { MenuEntry, NsbMenu } from "../src/menu";
import type { ValueDetail } from "../src/text-field";
import { key, mount, part, parts, record, settle } from "./helpers";

const ITEMS: MenuEntry[] = [
  { value: "terminal", label: "Open terminal", shortcut: "↵" },
  { value: "logs", label: "View logs", shortcut: "⌘L" },
  { value: "snapshot", label: "Take snapshot", disabled: true },
  { value: "rename", label: "Rename…" },
  { separator: true },
  { value: "stop", label: "Stop" },
  { value: "remove", label: "Remove…", danger: true }
];

async function menu(): Promise<{ el: NsbMenu; btn: HTMLButtonElement }> {
  const el = await mount("nsb-menu", (m) => {
    m.items = ITEMS;
    m.label = "Sandbox actions";
    const b = document.createElement("button");
    b.slot = "trigger";
    b.textContent = "More";
    m.append(b);
  });
  const btn = el.querySelector("button");
  if (!btn) throw new Error("no trigger");
  await settle(el);
  return { el, btn };
}
const list = (el: NsbMenu) => part(el, '[role="menu"]');
const activeLabel = (el: NsbMenu) => {
  const id = list(el).getAttribute("aria-activedescendant");
  return id ? el.shadowRoot?.getElementById(id)?.textContent?.trim() : undefined;
};

describe("nsb-menu", () => {
  it("wires the trigger and renders menu items, separators and shortcuts", async () => {
    const { el, btn } = await menu();
    expect(btn.getAttribute("aria-haspopup")).toBe("menu");
    expect(btn.getAttribute("aria-expanded")).toBe("false");
    expect(el.shadowRoot?.querySelector('[role="menu"]')).toBeNull();
    btn.click();
    await settle(el);
    expect(btn.getAttribute("aria-expanded")).toBe("true");
    expect(list(el).getAttribute("aria-label")).toBe("Sandbox actions");
    expect(parts(el, '[role="menuitem"]').length).toBe(6);
    expect(parts(el, '[role="separator"]').length).toBe(1);
    expect(part(el, ".option.danger").textContent).toContain("Remove…");
    expect(parts(el, ".meta").map((m) => m.textContent)).toEqual(["↵", "⌘L"]);
    expect(el.shadowRoot?.activeElement).toBe(list(el));
    // No aria-controls: the menu lives in the shadow root, an id reference would dangle.
    expect(btn.hasAttribute("aria-controls")).toBe(false);
    expect(btn.getAttribute("aria-haspopup")).toBe("menu");
  });

  it("aria-expanded follows the state, never aria-controls; comes back closed after a removal", async () => {
    const { el, btn } = await menu();
    btn.click();
    await settle(el);
    key(list(el), "Escape");
    await settle(el);
    expect(btn.getAttribute("aria-expanded")).toBe("false");
    expect(btn.hasAttribute("aria-controls")).toBe(false);
    btn.click();
    await settle(el);
    expect(btn.getAttribute("aria-expanded")).toBe("true");
    expect(btn.hasAttribute("aria-controls")).toBe(false);
    await settle(el);
    expect(el.expanded).toBe(true);
    el.remove();
    document.body.append(el);
    await settle(el);
    expect(el.expanded).toBe(false);
    expect(btn.getAttribute("aria-expanded")).toBe("false");
  });

  it("arrows move skipping disabled items and separators, wrapping; Home/End", async () => {
    const { el, btn } = await menu();
    btn.click();
    await settle(el);
    expect(activeLabel(el)).toContain("Open terminal");
    const l = list(el);
    key(l, "ArrowDown");
    key(l, "ArrowDown");
    await settle(el);
    expect(activeLabel(el)).toContain("Rename");
    key(l, "ArrowDown");
    await settle(el);
    expect(activeLabel(el)).toContain("Stop");
    key(l, "End");
    key(l, "ArrowDown");
    await settle(el);
    expect(activeLabel(el)).toContain("Open terminal");
    key(l, "ArrowUp");
    await settle(el);
    expect(activeLabel(el)).toContain("Remove");
    key(l, "Home");
    await settle(el);
    expect(activeLabel(el)).toContain("Open terminal");
  });

  it("typeahead jumps to the next matching item", async () => {
    const { el, btn } = await menu();
    btn.click();
    await settle(el);
    vi.useFakeTimers();
    key(list(el), "r");
    await settle(el);
    expect(activeLabel(el)).toContain("Rename");
    key(list(el), "e");
    await settle(el);
    expect(activeLabel(el)).toContain("Rename");
    vi.advanceTimersByTime(600);
    vi.useRealTimers();
    key(list(el), "s");
    await settle(el);
    expect(activeLabel(el)).toContain("Stop");
  });

  it("Enter activates: select with the value, closes and refocuses the trigger", async () => {
    const { el, btn } = await menu();
    const picked = record<ValueDetail>(el, "select");
    btn.click();
    await settle(el);
    key(list(el), "ArrowDown");
    key(list(el), "Enter");
    await settle(el);
    expect(picked).toEqual([{ value: "logs" }]);
    expect(el.expanded).toBe(false);
    expect(btn.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(btn);
  });

  it("clicks activate enabled items only", async () => {
    const { el, btn } = await menu();
    const picked = record<ValueDetail>(el, "select");
    btn.click();
    await settle(el);
    parts(el, '[role="menuitem"]')[2].click();
    expect(picked).toEqual([]);
    parts(el, '[role="menuitem"]')[5].click();
    expect(picked).toEqual([{ value: "remove" }]);
  });

  it("Esc closes and returns focus; ArrowUp on the trigger opens on the last item", async () => {
    const { el, btn } = await menu();
    btn.click();
    await settle(el);
    expect(key(list(el), "Escape")).toBe(true);
    await settle(el);
    expect(el.expanded).toBe(false);
    expect(document.activeElement).toBe(btn);
    expect(key(btn, "ArrowUp")).toBe(true);
    await settle(el);
    expect(activeLabel(el)).toContain("Remove");
  });

  it("an outside click and Tab close it", async () => {
    const { el, btn } = await menu();
    btn.click();
    await settle(el);
    document.body.click();
    await settle(el);
    expect(el.expanded).toBe(false);
    btn.click();
    await settle(el);
    expect(key(list(el), "Tab")).toBe(false);
    expect(el.expanded).toBe(false);
  });

  it("data-state=open draws it open in place with `active` highlighted", async () => {
    const el = await mount("nsb-menu", (m) => {
      m.items = ITEMS;
      m.active = 3;
      m.dataset.state = "open";
    });
    expect(list(el).hasAttribute("popover")).toBe(false);
    expect(list(el).classList.contains("open")).toBe(true);
    expect(activeLabel(el)).toContain("Rename");
    el.dispatchEvent(new MouseEvent("click"));
    await el.show();
    expect(el.expanded).toBe(false);
  });
});
