import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "../src/tooltip";
import { TOOLTIP_DELAY_MS, NsbTooltip as NsbTooltipClass, type NsbTooltip } from "../src/tooltip";
import { key, mount, settle } from "./helpers";

async function tip(): Promise<{ el: NsbTooltip; btn: HTMLButtonElement }> {
  const el = await mount("nsb-tooltip", (t) => {
    t.text = "New sandbox";
    t.kbd = "⌘N";
    const b = document.createElement("button");
    b.textContent = "+";
    t.append(b);
  });
  const btn = el.querySelector("button");
  if (!btn) throw new Error("no button");
  await settle(el);
  return { el, btn };
}
const surface = (el: NsbTooltip) => el.shadowRoot?.querySelector<HTMLElement>('[role="tooltip"]') ?? null;

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("nsb-tooltip", () => {
  it("describes the slotted element through a hidden copy of the text", async () => {
    const { el, btn } = await tip();
    const id = btn.getAttribute("aria-describedby");
    expect(id).toBeTruthy();
    const desc = id ? document.getElementById(id) : null;
    expect(desc?.textContent).toBe("New sandbox");
    expect(desc?.hidden).toBe(true);
    expect(desc?.parentElement).toBe(el);
  });

  it("shows on hover only after the delay, hides on leave", async () => {
    const { el } = await tip();
    el.dispatchEvent(new Event("pointerenter"));
    await vi.advanceTimersByTimeAsync(TOOLTIP_DELAY_MS - 50);
    expect(surface(el)).toBeNull();
    await vi.advanceTimersByTimeAsync(60);
    await settle(el);
    expect(surface(el)?.textContent).toContain("New sandbox");
    expect(surface(el)?.querySelector(".kbd")?.textContent).toBe("⌘N");
    await vi.advanceTimersByTimeAsync(20);
    expect(surface(el)?.classList.contains("open")).toBe(true);
    el.dispatchEvent(new Event("pointerleave"));
    await settle(el);
    expect(surface(el)?.classList.contains("open")).toBe(false);
    await vi.advanceTimersByTimeAsync(200);
    await settle(el);
    expect(surface(el)).toBeNull();
  });

  it("wraps a sentence at 240 px when wrap is set", async () => {
    const { el } = await tip();
    el.wrap = true;
    await settle(el);
    expect(el.hasAttribute("wrap")).toBe(true);
    const sheet = (el.constructor as typeof NsbTooltipClass).styles;
    expect(String(sheet)).toContain(":host([wrap]) .tip");
  });

  it("shows at once on keyboard focus and Esc dismisses it", async () => {
    const { el, btn } = await tip();
    btn.focus();
    await settle(el);
    expect(surface(el)).not.toBeNull();
    expect(key(btn, "Escape")).toBe(true);
    await settle(el);
    expect(el.shown).toBe(false);
  });

  it("does not show for a pointer press, and hides on blur", async () => {
    const { el, btn } = await tip();
    el.dispatchEvent(new Event("pointerdown"));
    btn.focus();
    await settle(el);
    expect(el.shown).toBe(false);
    btn.blur();
    btn.focus();
    await settle(el);
    expect(el.shown).toBe(true);
    btn.blur();
    expect(el.shown).toBe(false);
  });

  it("does not show for focus that is not :focus-visible", async () => {
    const { el, btn } = await tip();
    Object.defineProperty(btn, "matches", { value: (sel: string) => sel !== ":focus-visible" && Element.prototype.matches.call(btn, sel) });
    btn.focus();
    await settle(el);
    expect(el.shown).toBe(false);
  });

  it("leaves Esc alone while hidden", async () => {
    const { btn } = await tip();
    expect(key(btn, "Escape")).toBe(false);
  });

  it("pins open in place with data-state=open", async () => {
    const el = await mount("nsb-tooltip", (t) => {
      t.text = "Logs";
      t.dataset.state = "open";
    });
    const s = surface(el);
    expect(s?.classList.contains("open")).toBe(true);
    expect(s?.hasAttribute("popover")).toBe(false);
    await el.show();
    expect(el.shown).toBe(false);
  });
});
