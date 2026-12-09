import { describe, expect, it } from "vitest";
import "../src/segmented";
import "../src/slider";
import type { NumberDetail } from "../src/slider";
import type { ValueDetail } from "../src/text-field";
import { key, mount, part, parts, record, settle } from "./helpers";

const LAYOUTS = [
  { value: "tabs", label: "Tabs" },
  { value: "grid", label: "Grid" },
  { value: "zoom", label: "Zoom" }
];

describe("nsb-segmented", () => {
  it("renders a radiogroup with one checked radio in the tab order", async () => {
    const el = await mount("nsb-segmented", (s) => {
      s.options = LAYOUTS;
      s.value = "grid";
      s.label = "Layout";
    });
    const group = part(el, '[role="radiogroup"]');
    expect(group.getAttribute("aria-label")).toBe("Layout");
    const radios = parts(el, '[role="radio"]');
    expect(radios.map((r) => r.getAttribute("aria-checked"))).toEqual(["false", "true", "false"]);
    expect(radios.map((r) => r.getAttribute("tabindex"))).toEqual(["-1", "0", "-1"]);
    const ind = part(el, ".ind");
    expect(ind.hidden).toBe(false);
    expect(ind.style.transform).toMatch(/^translateX\(/);
    el.value = "";
    await settle(el);
    expect(ind.hidden).toBe(true);
    expect(parts(el, '[role="radio"]').map((r) => r.getAttribute("tabindex"))).toEqual(["0", "-1", "-1"]);
  });

  it("arrow keys move and select, wrapping and skipping disabled; Home/End", async () => {
    const el = await mount("nsb-segmented", (s) => {
      s.options = [...LAYOUTS.slice(0, 2), { ...LAYOUTS[2], disabled: true }];
      s.value = "tabs";
    });
    const changes = record<ValueDetail>(el, "change");
    const radio = (i: number) => parts(el, '[role="radio"]')[i];
    expect(key(radio(0), "ArrowRight")).toBe(true);
    await settle(el);
    expect(el.value).toBe("grid");
    key(radio(1), "ArrowRight");
    await settle(el);
    expect(el.value).toBe("tabs");
    key(radio(0), "ArrowLeft");
    await settle(el);
    expect(el.value).toBe("grid");
    key(radio(1), "Home");
    await settle(el);
    expect(el.value).toBe("tabs");
    key(radio(0), "End");
    await settle(el);
    expect(el.value).toBe("grid");
    expect(changes.map((c) => c.value)).toEqual(["grid", "tabs", "grid", "tabs", "grid"]);
    expect(radio(2).getAttribute("aria-disabled")).toBe("true");
  });

  it("click selects; disabled group ignores input", async () => {
    const el = await mount("nsb-segmented", (s) => {
      s.options = LAYOUTS;
      s.value = "tabs";
    });
    parts(el, '[role="radio"]')[2].click();
    expect(el.value).toBe("zoom");
    el.disabled = true;
    await settle(el);
    parts(el, '[role="radio"]')[0].click();
    key(parts(el, '[role="radio"]')[2], "ArrowLeft");
    expect(el.value).toBe("zoom");
    expect(parts(el, '[role="radio"]').every((r) => r.getAttribute("tabindex") === "-1")).toBe(true);
  });
});

describe("nsb-segmented frozen states", () => {
  it("an option's state is drawn on its item (gallery cells)", async () => {
    const el = await mount("nsb-segmented", (s) => {
      s.options = [{ ...LAYOUTS[0] }, { ...LAYOUTS[1], state: "hover" }, { ...LAYOUTS[2], state: "focus" }];
      s.value = "tabs";
    });
    expect(parts(el, '[role="radio"]').map((r) => r.getAttribute("data-state"))).toEqual([null, "hover", "focus"]);
  });
});

describe("nsb-slider", () => {
  it("renders role=slider with aria values and the value label", async () => {
    const el = await mount("nsb-slider", (s) => {
      s.min = 1;
      s.max = 16;
      s.value = 4;
      s.unit = " GB";
      s.label = "Memory";
    });
    const input = part<HTMLInputElement>(el, "input");
    expect(input.getAttribute("role")).toBe("slider");
    expect(input.getAttribute("aria-valuenow")).toBe("4");
    expect(input.getAttribute("aria-valuemin")).toBe("1");
    expect(input.getAttribute("aria-valuemax")).toBe("16");
    expect(input.getAttribute("aria-valuetext")).toBe("4 GB");
    expect(input.getAttribute("aria-label")).toBe("Memory");
    expect(part(el, "output").textContent).toBe("4 GB");
    expect(el.getAttribute("value")).toBe("4");
  });

  it("arrows step, PageUp/PageDown move a tenth, Home/End jump; events carry { value }", async () => {
    const el = await mount("nsb-slider", (s) => {
      s.min = 0;
      s.max = 100;
      s.value = 50;
    });
    const inputs = record<NumberDetail>(el, "input");
    const changes = record<NumberDetail>(el, "change");
    const input = part(el, "input");
    expect(key(input, "ArrowRight")).toBe(true);
    expect(el.value).toBe(51);
    key(input, "ArrowDown");
    expect(el.value).toBe(50);
    key(input, "PageUp");
    expect(el.value).toBe(60);
    key(input, "PageDown");
    expect(el.value).toBe(50);
    key(input, "End");
    expect(el.value).toBe(100);
    key(input, "ArrowUp");
    expect(el.value).toBe(100);
    key(input, "Home");
    expect(el.value).toBe(0);
    expect(inputs.map((d) => d.value)).toEqual([51, 50, 60, 50, 100, 0]);
    expect(changes.map((d) => d.value)).toEqual([51, 50, 60, 50, 100, 0]);
    await settle(el);
    expect(part(el, "output").textContent).toBe("0");
  });

  it("snaps typed input to the step", async () => {
    const el = await mount("nsb-slider", (s) => {
      s.min = 0;
      s.max = 10;
      s.step = 2;
      s.value = 4;
    });
    const input = part<HTMLInputElement>(el, "input");
    input.value = "7";
    input.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    expect(el.value).toBe(8);
  });

  it("disabled ignores keys", async () => {
    const el = await mount("nsb-slider", (s) => {
      s.value = 30;
      s.disabled = true;
    });
    const input = part<HTMLInputElement>(el, "input");
    key(input, "ArrowRight");
    expect(el.value).toBe(30);
    expect(input.disabled).toBe(true);
  });
});
