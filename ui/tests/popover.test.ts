import { describe, expect, it, vi } from "vitest";
import { AnchoredPopover, placeAnchored } from "../src/internal/popover";

const viewport = { width: 1000, height: 800 };
const anchor = (top: number, left = 100, width = 200) => ({ top, bottom: top + 28, left, width });

describe("placeAnchored", () => {
  it("opens below when the surface fits below", () => {
    const p = placeAnchored(anchor(100), { width: 240, height: 200 }, viewport);
    expect(p).toEqual({ top: 132, left: 100, up: false, room: 800 - 128 - 4 - 8 });
  });

  it("flips up when it does not fit below and there is more room above", () => {
    const p = placeAnchored(anchor(700), { width: 240, height: 200 }, viewport);
    expect(p.up).toBe(true);
    expect(p.top).toBe(700 - 4 - 200);
    expect(p.room).toBe(700 - 4 - 8);
  });

  it("stays below when above has even less room, and reports the room to scroll in", () => {
    const p = placeAnchored(anchor(60), { width: 240, height: 900 }, viewport);
    expect(p.up).toBe(false);
    expect(p.top).toBe(92);
    expect(p.room).toBe(800 - 88 - 4 - 8);
  });

  it("clamps an up surface taller than the room to the room", () => {
    const p = placeAnchored(anchor(500), { width: 240, height: 700 }, { width: 1000, height: 560 });
    expect(p.up).toBe(true);
    expect(p.top).toBe(500 - 4 - (500 - 4 - 8));
  });

  it("prefers above when asked (tooltips) and falls back below without room", () => {
    const up = placeAnchored(anchor(300), { width: 80, height: 24 }, viewport, { prefer: "above", gap: 6 });
    expect(up.up).toBe(true);
    expect(up.top).toBe(300 - 6 - 24);
    expect(placeAnchored(anchor(10), { width: 80, height: 24 }, viewport, { prefer: "above" }).up).toBe(false);
  });

  it("aligns to the anchor's centre or end, without stretching when matchWidth is off", () => {
    const c = placeAnchored(anchor(100, 100, 28), { width: 80, height: 24 }, viewport, { align: "center", matchWidth: false });
    expect(c.left).toBe(100 + 14 - 40);
    const e = placeAnchored(anchor(100, 300, 100), { width: 230, height: 200 }, viewport, { align: "end" });
    expect(e.left).toBe(400 - 230);
  });

  it("keeps the surface inside the viewport horizontally", () => {
    expect(placeAnchored(anchor(100, 900), { width: 240, height: 100 }, viewport).left).toBe(1000 - 240 - 8);
    expect(placeAnchored(anchor(100, -20), { width: 240, height: 100 }, viewport).left).toBe(8);
  });
});

function setup(topLayer: boolean) {
  const host = document.createElement("div");
  const trigger = document.createElement("button");
  const surface = document.createElement("div");
  host.append(trigger, surface);
  document.body.append(host);
  trigger.getBoundingClientRect = () => new DOMRect(100, 700, 200, 28);
  Object.defineProperty(surface, "offsetHeight", { value: 200 });
  Object.defineProperty(surface, "clientHeight", { value: 198 });
  Object.defineProperty(surface, "scrollHeight", { configurable: true, value: 198 });
  Object.defineProperty(surface, "offsetWidth", { value: 240 });
  let shown = 0;
  if (topLayer) {
    surface.setAttribute("popover", "manual");
    surface.showPopover = () => void shown++;
    // happy-dom does not know :popover-open; the surface starts hidden.
    Object.defineProperty(surface, "matches", { value: (sel: string) => sel !== ":popover-open" && Element.prototype.matches.call(surface, sel) });
  }
  const events: string[] = [];
  const pop = new AnchoredPopover({
    host,
    anchor: () => trigger,
    surface: () => surface,
    onDismiss: () => events.push("dismiss"),
    onPlace: (p) => events.push(p.up ? "up" : "down")
  });
  return { host, trigger, surface, pop, events, shown: () => shown };
}

describe("AnchoredPopover", () => {
  it("leaves a surface without the popover attribute in place (frozen pictures)", () => {
    const { surface, pop, shown } = setup(true);
    surface.removeAttribute("popover");
    pop.show();
    expect(shown()).toBe(0);
    expect(surface.style.position).toBe("");
    pop.release();
  });

  it("shows in the top layer, fixed at the anchor, flipped up near the bottom", () => {
    const { surface, pop, events, shown } = setup(true);
    pop.show();
    expect(shown()).toBe(1);
    expect(surface.style.position).toBe("fixed");
    expect(surface.style.top).toBe(`${700 - 4 - 200}px`);
    expect(surface.style.left).toBe("100px");
    expect(surface.style.minWidth).toBe("200px");
    expect(events).toEqual(["up"]);
    pop.release();
  });

  it("repositions on scroll and resize while open, not after release", () => {
    const { trigger, surface, pop, events } = setup(true);
    pop.show();
    trigger.getBoundingClientRect = () => new DOMRect(100, 100, 200, 28);
    document.body.dispatchEvent(new Event("scroll"));
    expect(surface.style.top).toBe("132px");
    window.dispatchEvent(new Event("resize"));
    expect(events).toEqual(["up", "down", "down"]);
    pop.release();
    window.dispatchEvent(new Event("resize"));
    expect(events.length).toBe(3);
  });

  it("dismisses on an outside click only", () => {
    const { trigger, pop, events } = setup(true);
    pop.show();
    trigger.click();
    expect(events).not.toContain("dismiss");
    document.body.click();
    expect(events).toContain("dismiss");
    pop.release();
  });

  it("without showPopover keeps CSS placement and only decides up/down", () => {
    const { surface, pop, events } = setup(false);
    pop.show();
    expect(surface.style.position).toBe("");
    expect(events).toEqual(["up"]);
    pop.release();
  });

  it("ignores scrolling inside the surface: no re-place, scrollTop and maxHeight kept", () => {
    const { surface, pop } = setup(true);
    // A list taller than the room: it scrolls inside its max-height.
    Object.defineProperty(surface, "scrollHeight", { configurable: true, value: 898 });
    pop.show();
    const maxHeight = surface.style.maxHeight;
    expect(maxHeight).toBe(`${700 - 4 - 8}px`);
    surface.scrollTop = 120;
    const place = vi.spyOn(pop, "place");
    surface.dispatchEvent(new Event("scroll"));
    expect(place).not.toHaveBeenCalled();
    expect(surface.scrollTop).toBe(120);
    expect(surface.style.maxHeight).toBe(maxHeight);
    // A page scroll still re-places, without clearing max-height first.
    document.body.dispatchEvent(new Event("scroll"));
    expect(place).toHaveBeenCalledTimes(1);
    expect(surface.style.maxHeight).toBe(maxHeight);
    pop.release();
  });
});
