// Alignment (skill §3a) of the New sandbox sheet and the sandbox picker it
// shares with the panel's Env sheet, at a wide and a narrow window: a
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
    const picker = root.querySelector("nsb-entry-picker")?.shadowRoot;
    return {
      model: inner(root.querySelector("#model"), ".field"),
      project: inner(root.querySelector("#project"), ".field"),
      choose: inner(root.querySelector(".pick nsb-button"), "button"),
      timeout: inner(root.querySelector("#timeout"), ".field"),
      unit: inner(root.querySelector("#timeout-unit"), ".trigger"),
      summary: box(root.querySelector(".rsum span")),
      edit: inner(root.querySelector(".rsum nsb-button"), "button"),
      creds: box(root.querySelector(".creds")),
      needs: box(root.querySelector(".creds .needs")),
      openKeys: inner(root.querySelector(".creds nsb-button"), "button"),
      titles: [...root.querySelectorAll(".grp > h4")].map((h) => box(h)),
      labels: [...root.querySelectorAll(".form:not([hidden]) > label")].map((l) => box(l)),
      groupTitles: [...(picker?.querySelectorAll(".gh h4") ?? [])].map((h) => box(h)),
      groupButtons: [...(picker?.querySelectorAll(".gh nsb-button") ?? [])].map((b) => inner(b, "button")),
      tables: [...(picker?.querySelectorAll("table") ?? [])].map((t) => box(t)),
      fileLabel: box(picker?.querySelector(".file .lab")),
      fileButton: inner(picker?.querySelector(".file nsb-button"), "button")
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
    await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
    const sheet = page.getByRole("dialog", { name: "New sandbox" });
    // Goose headless has no key: Credentials shows "Needs one of" with Open Provider keys.
    await sheet.getByRole("radio", { name: /Goose/ }).click();
    await sheet.getByRole("radiogroup", { name: "Mode" }).getByRole("radio", { name: "Headless (-p)" }).click();
    await sheet.getByRole("textbox", { name: "Prompt" }).fill("fix the tests");
    await expect(sheet.locator(".creds.missing")).toBeVisible();
    await expect(sheet.locator(".rsum")).toBeVisible();

    // Resources closed: the summary and Edit share a centre.
    let b = await sheetBoxes(page);
    const model = one(b.model, "Model");
    const right = model.right;
    const left = all(b.titles, "group titles")[0].left;
    near(one(b.summary, "summary").mid, one(b.edit, "Edit").mid, "Resources summary vs Edit, centre");
    near(one(b.edit, "Edit").right, right, "Edit, right edge");
    near(one(b.summary, "summary").left, left, "Resources summary, left edge");

    // Project field and Choose folder: one height, one centre; the button ends on the right edge.
    const project = one(b.project, "Project");
    const choose = one(b.choose, "Choose folder");
    near(choose.top, project.top, "Choose folder vs Project, top");
    near(choose.bottom, project.bottom, "Choose folder vs Project, bottom");
    near(choose.height, project.height, "Choose folder vs Project, height");
    near(choose.right, right, "Choose folder, right edge");
    near(project.left, model.left, "Project, left edge");

    // Credentials: the message and Open Provider keys on one line, centred; the box spans the section.
    const creds = one(b.creds, "Credentials");
    const open = one(b.openKeys, "Open Provider keys");
    near(open.mid, one(b.needs, "Needs one of").mid, "Open Provider keys vs its message, centre");
    expect(open.left, "Open Provider keys sits after its message").toBeGreaterThan(one(b.needs, "Needs one of").right);
    near(creds.left, left, "Credentials, left edge");
    near(creds.right, right, "Credentials, right edge");

    // The picker: titles and tables on the section's left edge; New secret / New variable centred on their title, ending on the right edge.
    for (const t of all(b.groupTitles, "picker titles")) near(t.left, left, "picker title, left edge");
    for (const t of all(b.tables, "picker tables")) {
      near(t.left, left, "picker table, left edge");
      near(t.right, right, "picker table, right edge");
    }
    const titles = all(b.groupTitles, "picker titles");
    all(b.groupButtons, "New secret / New variable").forEach((btn, i) => {
      near(btn.mid, titles[i].mid, "New … vs its title, centre");
      near(btn.right, right, "New …, right edge");
    });
    near(one(b.fileButton, "Load .env file").mid, one(b.fileLabel, "Env file").mid, "Load .env file vs its label, centre");
    near(one(b.fileButton, "Load .env file").right, right, "Load .env file, right edge");
    near(one(b.fileLabel, "Env file").left, left, "Env file, left edge");

    // Resources open: Timeout and its unit share one height and centre and fill the field column.
    await sheet.getByRole("button", { name: "Edit resources" }).click();
    b = await sheetBoxes(page);
    const timeout = one(b.timeout, "Timeout");
    const unit = one(b.unit, "Timeout unit");
    near(unit.top, timeout.top, "unit vs Timeout, top");
    near(unit.height, timeout.height, "unit vs Timeout, height");
    near(timeout.left, model.left, "Timeout, left edge");
    near(unit.right, right, "Timeout unit, right edge");
    // Every group title and label on one left edge.
    for (const t of [...all(b.titles, "group titles"), ...all(b.labels, "labels")]) near(t.left, left, "title / label, left edge");
  });

  test(`panel_env_picker_is_aligned_at_${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-ws-drawer");
    await drawer.locator(".bar").getByRole("button", { name: /^Env/ }).click();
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
