// The one control width (--nsb-control-width, 280 px) laid out by Chromium:
// happy-dom (ui/tests) checks the computed widths, this checks the boxes.
import { expect, test, type Page } from "@playwright/test";

async function open(page: Page): Promise<void> {
  await page.setViewportSize({ width: 1180, height: 720 });
  await page.goto("/e2e/fixtures/kit-rows.html");
  await expect(page.locator("body")).toHaveAttribute("data-ready", "true");
}

const INPUTS = "nsb-text-field, nsb-select, nsb-slider, nsb-segmented";

/** [left, right, width] of every input-type control on the page. */
const edges = (page: Page) =>
  page.locator(INPUTS).evaluateAll((els) =>
    els.map((el) => {
      const r = el.getBoundingClientRect();
      return [Math.round(r.left), Math.round(r.right), Math.round(r.width)];
    })
  );

test("kit_row_controls_share_one_width_and_edges", async ({ page }) => {
  await open(page);
  const boxes = await edges(page);
  expect(boxes).toHaveLength(5);
  for (const [left, right, width] of boxes) {
    expect(width).toBe(280);
    expect(Math.abs(left - boxes[0][0])).toBeLessThanOrEqual(1);
    expect(Math.abs(right - boxes[0][1])).toBeLessThanOrEqual(1);
  }
  // A switch keeps its own size, at the same right end.
  const sw = await page.locator("nsb-switch").boundingBox();
  expect(sw?.width).toBeLessThan(60);
  expect(Math.abs((sw?.x ?? 0) + (sw?.width ?? 0) - boxes[0][1])).toBeLessThanOrEqual(1);
});

test("kit_number_field_unit_does_not_overlap_the_placeholder", async ({ page }) => {
  await open(page);
  const field = page.locator("#cpus");
  const input = field.locator("input");
  const measure = () =>
    field.evaluate((el) => {
      const inp = el.shadowRoot?.querySelector("input");
      const unit = el.querySelector('[slot="suffix"]');
      const stepper = el.shadowRoot?.querySelector(".stepper");
      if (!inp || !unit || !stepper) throw new Error("number field parts missing");
      // The text's own width (placeholder or value), in the input's font.
      const ctx = document.createElement("canvas").getContext("2d");
      if (!ctx) throw new Error("no canvas");
      ctx.font = getComputedStyle(inp).font;
      const i = inp.getBoundingClientRect();
      return {
        align: getComputedStyle(inp).textAlign,
        textWidth: ctx.measureText(inp.value || inp.placeholder).width,
        inputStart: i.left,
        inputEnd: i.right,
        unitStart: unit.getBoundingClientRect().left,
        unitEnd: unit.getBoundingClientRect().right,
        stepperStart: stepper.getBoundingClientRect().left,
        host: el.getBoundingClientRect().right
      };
    });
  const empty = await measure();
  // Placeholder right-aligned next to the unit, inside the input, never under it.
  expect(empty.align).toBe("right");
  expect(empty.textWidth).toBeLessThanOrEqual(empty.inputEnd - empty.inputStart);
  expect(Math.round(empty.unitStart - empty.inputEnd)).toBe(8);
  expect(empty.unitEnd).toBeLessThanOrEqual(empty.stepperStart);
  expect(empty.stepperStart).toBeLessThan(empty.host);
  // Typing and clearing keep the same alignment and boxes: nothing jumps.
  await input.fill("4");
  const typed = await measure();
  expect(typed.align).toBe("right");
  expect([typed.inputEnd, typed.unitStart]).toEqual([empty.inputEnd, empty.unitStart]);
  await input.fill("");
  expect((await measure()).align).toBe("right");
});

test("kit_row_control_goes_full_width_below_the_wrap_point", async ({ page }) => {
  await open(page);
  await page.locator("#card").evaluate((el) => ((el as HTMLElement).style.width = "400px"));
  const row = await page.locator('nsb-row[label="Permissions"]').evaluate((el) => {
    const r = el.getBoundingClientRect();
    return [r.left, r.right];
  });
  const sel = await page.locator("#perm").boundingBox();
  expect(Math.round(sel?.x ?? 0)).toBe(Math.round(row[0]));
  expect(Math.round((sel?.x ?? 0) + (sel?.width ?? 0))).toBe(Math.round(row[1]));
  // Still one width: every input control spans the row.
  const widths = new Set((await edges(page)).map(([, , w]) => w));
  expect(widths.size).toBe(1);
});
