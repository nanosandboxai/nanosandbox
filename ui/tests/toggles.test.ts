import { describe, expect, it } from "vitest";
import "../src/checkbox";
import "../src/switch";
import type { CheckedDetail } from "../src/switch";
import { key, mount, part, record, settle } from "./helpers";

describe("nsb-switch", () => {
  it("renders role=switch with aria-checked and its label", async () => {
    const el = await mount("nsb-switch", (s) => (s.label = "Auto-start"));
    const sw = part(el, '[role="switch"]');
    expect(sw.getAttribute("aria-checked")).toBe("false");
    expect(sw.getAttribute("aria-label")).toBe("Auto-start");
    expect(sw.getAttribute("tabindex")).toBe("0");
  });

  it("Space, Enter and click toggle and fire change with { checked }", async () => {
    const el = await mount("nsb-switch");
    const changes = record<CheckedDetail>(el, "change");
    const sw = part(el, '[role="switch"]');
    expect(key(sw, " ")).toBe(true);
    await settle(el);
    expect(el.checked).toBe(true);
    expect(el.hasAttribute("checked")).toBe(true);
    expect(sw.getAttribute("aria-checked")).toBe("true");
    key(sw, "Enter");
    sw.click();
    expect(changes).toEqual([{ checked: true }, { checked: false }, { checked: true }]);
    expect(key(sw, "a")).toBe(false);
  });

  it("disabled blocks toggling and leaves the tab order", async () => {
    const el = await mount("nsb-switch", (s) => (s.disabled = true));
    const changes = record<CheckedDetail>(el, "change");
    let clicks = 0;
    el.addEventListener("click", () => clicks++);
    document.body.addEventListener("click", () => clicks++, { once: true });
    const sw = part(el, '[role="switch"]');
    key(sw, " ");
    el.click();
    expect(el.checked).toBe(false);
    expect(changes).toEqual([]);
    expect(sw.getAttribute("aria-disabled")).toBe("true");
    expect(sw.getAttribute("tabindex")).toBe("-1");
    expect(clicks).toBe(0);
  });
});

describe("nsb-checkbox", () => {
  it("renders role=checkbox labelled by its slotted text", async () => {
    const el = await mount("nsb-checkbox", (c) => (c.textContent = "Mount project"));
    const box = part(el, '[role="checkbox"]');
    expect(box.getAttribute("aria-checked")).toBe("false");
    const labelledby = box.getAttribute("aria-labelledby");
    expect(labelledby).toBeTruthy();
    expect(el.shadowRoot?.getElementById(labelledby ?? "")?.querySelector("slot")).toBeTruthy();
  });

  it("on / off / mixed / error states", async () => {
    const el = await mount("nsb-checkbox", (c) => {
      c.label = "Select all";
      c.indeterminate = true;
      c.error = true;
    });
    const box = part(el, '[role="checkbox"]');
    expect(box.getAttribute("aria-checked")).toBe("mixed");
    expect(box.getAttribute("aria-invalid")).toBe("true");
    expect(box.getAttribute("aria-label")).toBe("Select all");
    expect(box.hasAttribute("aria-labelledby")).toBe(false);
    expect(el.hasAttribute("indeterminate")).toBe(true);
    expect(el.hasAttribute("error")).toBe(true);
  });

  it("Space toggles; mixed becomes checked; change carries { checked }", async () => {
    const el = await mount("nsb-checkbox", (c) => (c.indeterminate = true));
    const changes = record<CheckedDetail>(el, "change");
    const box = part(el, '[role="checkbox"]');
    expect(key(box, " ")).toBe(true);
    await settle(el);
    expect(el.checked).toBe(true);
    expect(el.indeterminate).toBe(false);
    expect(box.getAttribute("aria-checked")).toBe("true");
    el.click();
    await settle(el);
    expect(box.getAttribute("aria-checked")).toBe("false");
    expect(changes).toEqual([{ checked: true }, { checked: false }]);
  });

  it("disabled blocks toggling", async () => {
    const el = await mount("nsb-checkbox", (c) => {
      c.disabled = true;
      c.checked = true;
    });
    const changes = record<CheckedDetail>(el, "change");
    let clicks = 0;
    el.addEventListener("click", () => clicks++);
    const box = part(el, '[role="checkbox"]');
    key(box, " ");
    el.click();
    box.click();
    expect(clicks).toBe(0);
    expect(el.checked).toBe(true);
    expect(changes).toEqual([]);
    expect(box.getAttribute("aria-disabled")).toBe("true");
    expect(box.getAttribute("tabindex")).toBe("-1");
  });
});
