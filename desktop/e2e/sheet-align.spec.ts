// Alignment (skill §3a) of the New sandbox sheet and of the picker in
// the panel's Env sheet, at a wide and a narrow window: a
// control and the button beside it share one height and vertical centre;
// a section's labels, titles and tables start on one left edge; its
// controls and buttons end on one right edge. Compared on the drawn boxes
// (a kit field's `.field`, a select's `.trigger`, a button's `<button>`),
// not the hosts, whose help text below would skew them.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

type Box = { top: number; bottom: number; left: number; right: number; height: number; mid: number };

/** The boxes of the sheet's lines, by name (null when not drawn). */
async function sheetBoxes(page: Page): Promise<Record<string, Box | null | (Box | null)[]>> {
  return page.evaluate(() => {
    const box = (el: Element | null | undefined) => {
      if (!el) return null;
      const b = el.getBoundingClientRect();
      if (b.width === 0 && b.height === 0) return null;
      return { top: b.top, bottom: b.bottom, left: b.left, right: b.right, height: b.height, mid: (b.top + b.bottom) / 2 };
    };
    const inner = (el: Element | null | undefined, sel: string) => box(el?.shadowRoot?.querySelector(sel));
    const shell = document.querySelector("nsb-shell")?.shadowRoot;
    const root = shell?.querySelector("nsb-new-agent")?.shadowRoot;
    if (!root) throw new Error("no sheet");
    const gets = root.querySelector("nsb-launch-library")?.shadowRoot?.querySelector("nsb-gets")?.shadowRoot;
    return {
      model: inner(root.querySelector("#model"), ".trigger"),
      project: inner(root.querySelector("#project"), ".trigger"),
      kind: box(root.querySelector("#works-with")),
      sources: box(root.querySelector("nsb-source-list")),
      hours: inner(root.querySelector(".time .hours"), ".field"),
      minutes: inner(root.querySelector(".time .minutes"), ".field"),
      name: inner(root.querySelector(".ev-name"), ".field"),
      value: inner(root.querySelector(".ev-value"), ".field"),
      titles: [...root.querySelectorAll(".grp > h4")].map((h) => box(h)),
      labels: [...root.querySelectorAll(".form:not([hidden]) > label")].map((l) => box(l)),
      boxes: [...(gets?.querySelectorAll("section") ?? [])].map((s) => box(s)),
      boxTitles: [...(gets?.querySelectorAll("header b") ?? [])].map((t) => box(t)),
      boxButtons: [...(gets?.querySelectorAll("header .choose") ?? [])].map((t) => inner(t, "button"))
    };
  });
}

const near = (a: number, b: number, what: string) => expect(Math.abs(a - b), `${what}: ${a} vs ${b}`).toBeLessThanOrEqual(0.5);
const one = (b: Box | null | (Box | null)[] | undefined, what: string): Box => {
  if (!b || Array.isArray(b)) throw new Error(`${what} not drawn`);
  return b;
};
const all = (b: Box | null | (Box | null)[] | undefined, what: string): Box[] => {
  // Empty is "not drawn" too.
  if (!Array.isArray(b) || b.length === 0 || b.some((x) => x === null)) throw new Error(`${what} not drawn`);
  return b as Box[];
};

for (const width of [1180, 560]) {
  test(`new_sandbox_sheet_is_aligned_at_${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1600 });
    await openScreen(page, "first");
    await page.getByRole("button", { name: "Launch agent", exact: true }).first().click();
    const sheet = page.getByRole("dialog", { name: "Launch an agent" });
    await sheet.getByRole("radio", { name: /Goose/ }).click();
    await sheet.getByRole("radiogroup", { name: "Mode" }).getByRole("radio", { name: "Non-interactive" }).click();
    await sheet.getByRole("textbox", { name: "Task" }).fill("fix the tests");

    await sheet.getByRole("radio", { name: "Own time" }).click();

    const b = await sheetBoxes(page);
    const model = one(b.model, "Model");
    const right = model.right;
    const left = all(b.titles, "group titles")[0].left;

    // The project, what to work with and its list: one under the other, edge to edge.
    const project = one(b.project, "Project");
    for (const [what, line] of [["Project", project], ["Works with", one(b.kind, "Works with")], ["its list", one(b.sources, "its list")]] as const) {
      near(line.left, model.left, `${what}, left edge`);
      near(line.right, right, `${what}, right edge`);
    }

    // What it gets: each box from edge to edge, its buttons centred on its title.
    const boxTitles = all(b.boxTitles, "box titles");
    for (const box of all(b.boxes, "boxes")) {
      near(box.left, left, "box, left edge");
      near(box.right, right, "box, right edge");
    }
    all(b.boxButtons, "Choose").forEach((btn, i) => near(btn.mid, boxTitles[i].mid, "Choose vs its title, centre"));

    // Hours and minutes, and a variable's name and value, share one height. The variable fills the column.
    for (const [first, second] of [["hours", "minutes"], ["name", "value"]] as const) {
      const [one1, two] = [one(b[first], first), one(b[second], second)];
      near(two.top, one1.top, `${second} vs ${first}, top`);
      near(two.height, one1.height, `${second} vs ${first}, height`);
      near(one1.left, model.left, `${first}, left edge`);
      if (first === "name") near(two.right, right, `${second}, right edge`);
      else near(two.right - two.left, one1.right - one1.left, `${second} vs ${first}, width`);
    }
    // Every group title and label on one left edge.
    for (const t of [...all(b.titles, "group titles"), ...all(b.labels, "labels")]) near(t.left, left, "title / label, left edge");
  });

  test(`panel_env_picker_is_aligned_at_${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-ws-drawer");
    await drawer.locator(".bar").getByRole("button", { name: /^Variables/ }).click();
    const picker = drawer.locator("nsb-entry-picker");
    await expect(picker.getByRole("button", { name: "New secret" })).toBeVisible();
    const b = await picker.evaluate((el) => {
      const r = el.shadowRoot;
      const box = (e: Element | null | undefined) => {
        const x = e?.getBoundingClientRect();
        return x ? { left: x.left, right: x.right, mid: (x.top + x.bottom) / 2 } : null;
      };
      const btn = (e: Element | null | undefined) => box(e?.shadowRoot?.querySelector("button"));
      return {
        host: box(el),
        titles: [...(r?.querySelectorAll(".gh h4") ?? [])].map(box),
        buttons: [...(r?.querySelectorAll(".gh nsb-button") ?? [])].map(btn),
        tables: [...(r?.querySelectorAll("table") ?? [])].map(box),
        file: box(r?.querySelector(".file .lab")),
        fileButton: btn(r?.querySelector(".file nsb-button"))
      };
    });
    const host = b.host;
    if (!host || !b.file || !b.fileButton) throw new Error("picker not drawn");
    // Both groups and their tables are drawn (an empty picker must not pass).
    expect(b.titles).toHaveLength(2);
    expect(b.buttons).toHaveLength(2);
    expect(b.tables.length).toBeGreaterThan(0);
    b.titles.forEach((t, i) => {
      const btn = b.buttons[i];
      if (!t || !btn) throw new Error("group title not drawn");
      near(t.left, host.left, "title, left edge");
      near(btn.mid, t.mid, "New … vs its title, centre");
      near(btn.right, host.right, "New …, right edge");
    });
    for (const t of b.tables) {
      if (!t) throw new Error("table not drawn");
      near(t.left, host.left, "table, left edge");
      near(t.right, host.right, "table, right edge");
    }
    near(b.fileButton.mid, b.file.mid, "Load .env file vs its label, centre");
    near(b.fileButton.right, host.right, "Load .env file, right edge");
  });
}
