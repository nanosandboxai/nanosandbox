import { afterEach, describe, expect, it } from "vitest";
import "../src/disclosure";
import { DISCLOSURE_STORAGE_PREFIX, type NsbDisclosure } from "../src/disclosure";
import { mount, part, settle } from "./helpers";

afterEach(() => localStorage.clear());

const toggleOf = (d: NsbDisclosure) => part(d, ".toggle") as HTMLButtonElement;
const bodyOf = (d: NsbDisclosure) => part(d, ".body") as HTMLElement;

describe("nsb-disclosure", () => {
  it("shows heading, count and the dot in its header button, the actions at the right end", async () => {
    const d = await mount("nsb-disclosure", (el) => {
      el.heading = "Skills";
      el.count = 2;
      el.dot = true;
      const add = document.createElement("button");
      add.slot = "actions";
      add.textContent = "Add skills";
      el.append(add);
    });
    const t = toggleOf(d);
    expect(t.querySelector(".cap")?.textContent).toBe("Skills");
    expect(t.querySelector(".n")?.textContent).toBe("2");
    expect(t.querySelector(".dot")?.getAttribute("aria-label")).toBe("Changes not applied");
    const head = part(d, ".head");
    expect(head.lastElementChild?.classList.contains("actions")).toBe(true);
    expect((head.querySelector("slot[name=actions]") as HTMLSlotElement).assignedElements()[0]?.textContent).toBe("Add skills");
  });

  it("is open by default; a click folds it, hides the body and fires nsb-toggle", async () => {
    const d = await mount("nsb-disclosure", (el) => (el.heading = "MCP servers"));
    expect(d.open).toBe(true);
    expect(toggleOf(d).getAttribute("aria-expanded")).toBe("true");
    const seen: boolean[] = [];
    d.addEventListener("nsb-toggle", (e) => seen.push((e as CustomEvent<{ open: boolean }>).detail.open));
    toggleOf(d).click();
    await settle(d);
    expect(d.open).toBe(false);
    expect(d.hasAttribute("open")).toBe(false);
    expect(toggleOf(d).getAttribute("aria-expanded")).toBe("false");
    expect(bodyOf(d).hidden).toBe(true);
    toggleOf(d).click();
    await settle(d);
    expect(seen).toEqual([false, true]);
    expect(bodyOf(d).hidden).toBe(false);
  });

  it("leaves out an empty count and the dot when not set", async () => {
    const d = await mount("nsb-disclosure", (el) => (el.heading = "Changed files"));
    expect(toggleOf(d).querySelector(".n")).toBeNull();
    expect(toggleOf(d).querySelector(".dot")).toBeNull();
  });

  it("keeps the ones with the same key in step", async () => {
    const one = await mount("nsb-disclosure", (el) => (el.persist = "panel.step"));
    const same = await mount("nsb-disclosure", (el) => (el.persist = "panel.step"));
    const other = await mount("nsb-disclosure", (el) => (el.persist = "panel.else"));
    one.toggle();
    expect([one.open, same.open, other.open]).toEqual([false, false, true]);
    same.toggle();
    expect([one.open, same.open]).toEqual([true, true]);
  });

  it("remembers its open state under persist", async () => {
    const d = await mount("nsb-disclosure", (el) => {
      el.heading = "Skills";
      el.persist = "panel.skills";
    });
    toggleOf(d).click();
    await settle(d);
    expect(localStorage.getItem(DISCLOSURE_STORAGE_PREFIX + "panel.skills")).toBe("closed");
    const again = await mount("nsb-disclosure", (el) => {
      el.heading = "Skills";
      el.persist = "panel.skills";
    });
    expect(again.open).toBe(false);
    expect(bodyOf(again).hidden).toBe(true);
    // Another key keeps its own state.
    const other = await mount("nsb-disclosure", (el) => (el.persist = "panel.mcp"));
    expect(other.open).toBe(true);
  });
});
