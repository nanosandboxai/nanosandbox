import { describe, expect, it } from "vitest";
import * as kit from "../src/index";

describe("gallery", () => {
  it("KIT_TAGS lists every element the kit exports, each registered", () => {
    const exported: unknown[] = Object.values(kit);
    const classes = exported.filter((v): v is CustomElementConstructor => typeof v === "function" && v.prototype instanceof HTMLElement);
    expect(classes.length).toBe(kit.KIT_TAGS.length);
    for (const tag of kit.KIT_TAGS) expect(customElements.get(tag), tag).toBeTruthy();
    for (const cls of classes) expect(kit.KIT_TAGS.some((t) => customElements.get(t) === cls), cls.name).toBe(true);
  });

  it("renders every kit tag at least once", async () => {
    await import("../gallery");
    const missing = kit.KIT_TAGS.filter((tag) => !document.querySelector(tag));
    expect(missing).toEqual([]);
    expect(document.querySelectorAll("section.g-sec").length).toBeGreaterThanOrEqual(3);
  });
});
