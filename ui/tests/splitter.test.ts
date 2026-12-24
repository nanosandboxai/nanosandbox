import { describe, expect, it } from "vitest";
import "../src/splitter";
import type { NsbSplitter } from "../src/splitter";
import type { NumberDetail } from "../src/slider";
import splitterSrc from "../src/splitter.ts?raw";
import { key, mount, record, settle } from "./helpers";

async function splitter(set: (s: NsbSplitter) => void = () => undefined): Promise<NsbSplitter> {
  return mount("nsb-splitter", (s) => {
    s.value = 340;
    s.min = 260;
    s.max = 560;
    s.label = "Resize the panel";
    set(s);
  });
}
const pointer = (el: Element, type: string, clientX: number) =>
  el.dispatchEvent(new PointerEvent(type, { clientX, button: 0, pointerId: 1, bubbles: true, cancelable: true }));
const frame = () => new Promise((r) => setTimeout(r, 30));

describe("nsb-splitter", () => {
  it("is a focusable vertical separator with its value range", async () => {
    const el = await splitter();
    expect(el.getAttribute("role")).toBe("separator");
    expect(el.getAttribute("aria-orientation")).toBe("vertical");
    expect(el.tabIndex).toBe(0);
    expect(el.getAttribute("aria-valuenow")).toBe("340");
    expect(el.getAttribute("aria-valuemin")).toBe("260");
    expect(el.getAttribute("aria-valuemax")).toBe("560");
    expect(el.getAttribute("aria-label")).toBe("Resize the panel");
    expect(getComputedStyle(el).width).toBe("8px");
  });

  it("←/→ step 16 px, Home/End go to min/max, clamped; each fires input and change", async () => {
    const el = await splitter();
    const changes = record<NumberDetail>(el, "change");
    const inputs = record<NumberDetail>(el, "input");
    expect(key(el, "ArrowRight")).toBe(true);
    expect(el.value).toBe(356);
    key(el, "ArrowLeft");
    key(el, "ArrowLeft");
    expect(el.value).toBe(324);
    key(el, "End");
    expect(el.value).toBe(560);
    key(el, "ArrowRight");
    key(el, "Home");
    expect(el.value).toBe(260);
    expect(changes.map((c) => c.value)).toEqual([356, 340, 324, 560, 260]);
    expect(inputs).toEqual(changes);
    await settle(el);
    expect(el.getAttribute("aria-valuenow")).toBe("260");
    expect(key(el, "a")).toBe(false);
  });

  it("reverse: the region is after the line, so ← grows it", async () => {
    const el = await splitter((s) => (s.reverse = true));
    key(el, "ArrowLeft");
    expect(el.value).toBe(356);
  });

  it("drags with the pointer: input once per frame while moving, change at the end", async () => {
    const el = await splitter((s) => (s.reverse = true));
    const inputs = record<NumberDetail>(el, "input");
    const changes = record<NumberDetail>(el, "change");
    pointer(el, "pointerdown", 500);
    await settle(el);
    expect(el.hasAttribute("dragging")).toBe(true);
    pointer(el, "pointermove", 480);
    pointer(el, "pointermove", 460);
    expect(el.value).toBe(380);
    await frame();
    expect(inputs).toEqual([{ value: 380 }]);
    // Past max: clamped.
    pointer(el, "pointermove", 100);
    expect(el.value).toBe(560);
    pointer(el, "pointerup", 100);
    await settle(el);
    expect(el.hasAttribute("dragging")).toBe(false);
    expect(changes).toEqual([{ value: 560 }]);
    pointer(el, "pointermove", 0);
    expect(el.value).toBe(560);
  });

  it("losing the pointer capture ends the drag", async () => {
    const el = await splitter();
    const changes = record<NumberDetail>(el, "change");
    pointer(el, "pointerdown", 500);
    pointer(el, "pointermove", 520);
    pointer(el, "lostpointercapture", 520);
    await settle(el);
    expect(el.hasAttribute("dragging")).toBe(false);
    expect(changes).toEqual([{ value: 360 }]);
  });

  it("double-click fires reset", async () => {
    const el = await splitter();
    let resets = 0;
    el.addEventListener("reset", () => resets++);
    el.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    expect(resets).toBe(1);
  });

  it("only fades the grip (reduced motion keeps an opacity fade)", () => {
    expect(splitterSrc).toContain("transition: opacity var(--_fast) var(--_ease);");
    expect(splitterSrc).not.toMatch(/transition:[^;]*transform/);
  });
});
