import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

// A pane's state view is centred in the pane, on a wide and a narrow pane:
// with no steps (a stopped sandbox) the heading, reason and actions are
// centred on the line; with steps (a failed create) the column is as wide as
// its content (≤ 560 px) and centred, the steps left-aligned in it.

async function box(loc: Locator) {
  const b = await loc.boundingBox();
  if (!b) throw new Error("not laid out");
  return b;
}

/** |centre of `inner` − centre of `outer`|, in px. */
async function offCentre(outer: Locator, inner: Locator): Promise<number> {
  const o = await box(outer);
  const i = await box(inner);
  return Math.abs(i.x + i.width / 2 - (o.x + o.width / 2));
}

/** The largest distance between the centre of a line of action buttons (they wrap on a narrow pane) and the view's centre. */
async function actionsOffCentre(view: Locator): Promise<number> {
  const o = await box(view);
  const lines = new Map<number, { left: number; right: number }>();
  for (const b of await view.locator(".foot nsb-button").all()) {
    const r = await box(b);
    const y = Math.round(r.y);
    const line = lines.get(y) ?? { left: Infinity, right: -Infinity };
    lines.set(y, { left: Math.min(line.left, r.x), right: Math.max(line.right, r.x + r.width) });
  }
  expect(lines.size).toBeGreaterThan(0);
  return Math.max(...[...lines.values()].map((l) => Math.abs((l.left + l.right) / 2 - (o.x + o.width / 2))));
}

/** |centre of the text drawn in `el` (its glyphs, not its box) − centre of `outer`|, in px. */
async function textOffCentre(outer: Locator, el: Locator): Promise<number> {
  const o = await box(outer);
  const r = await el.evaluate((node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    const b = range.getBoundingClientRect();
    return { x: b.x, width: b.width };
  });
  expect(r.width).toBeGreaterThan(0);
  return Math.abs(r.x + r.width / 2 - (o.x + o.width / 2));
}

async function failedCreate(page: Page, width: number) {
  await page.setViewportSize({ width, height: 800 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await sheet.getByRole("combobox", { name: "Model" }).fill("stub/fail-once");
  await sheet.getByRole("combobox", { name: "Model" }).press("Tab");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  const view = page.locator('nsb-pane[aria-label^="claude"] .loading.centred');
  await expect(view.locator(".head")).toHaveText("Could not start", { timeout: 10_000 });
  return view;
}

for (const width of [1600, 900]) {
  test(`a_stopped_pane_is_centred_at_${width}`, async ({ page }) => {
    await page.addInitScript(() => {
      window.__NSB_STOPPED_PANE__ = true;
    });
    await page.setViewportSize({ width, height: 900 });
    await openScreen(page, "ws-grid");
    const view = page.locator('nsb-pane[aria-label^="codex"] .loading.centred');
    await expect(view.locator(".head")).toHaveText("Failed");
    await expect(view.locator(".startup")).toHaveClass(/\bbare\b/);
    expect(await offCentre(view, view.locator(".startup"))).toBeLessThanOrEqual(3);
    // The text and the buttons themselves are centred, not only their column.
    for (const sel of [".head", ".msg"]) {
      expect(await textOffCentre(view, view.locator(sel)), sel).toBeLessThanOrEqual(3);
    }
    expect(await actionsOffCentre(view)).toBeLessThanOrEqual(3);
    // Start and its menu button share one line, one height and one centre (§3a), joined.
    const start = await box(view.getByRole("button", { name: "Start", exact: true }));
    const more = await box(view.getByRole("button", { name: "More ways to start" }));
    expect(Math.abs(start.height - more.height)).toBeLessThanOrEqual(0.5);
    expect(Math.abs(start.y + start.height / 2 - (more.y + more.height / 2))).toBeLessThanOrEqual(0.5);
    expect(more.x).toBeGreaterThanOrEqual(start.x + start.width);
    expect(more.x - (start.x + start.width)).toBeLessThanOrEqual(2);
    // Show log opens below without moving the block.
    const before = await box(view.locator(".startup"));
    await view.getByRole("button", { name: "Show log" }).click();
    await expect(view.locator(".bootlog")).toBeVisible();
    const after = await box(view.locator(".startup"));
    expect(Math.abs(after.x - before.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(after.y - before.y)).toBeLessThanOrEqual(1);
    expect(await offCentre(view, view.locator(".logrow"))).toBeLessThanOrEqual(3);
  });

  // A sandbox that stopped cleanly: a short line, "The sandbox is not running.",
  // drawn in the middle of the pane (its glyphs, not only its box).
  test(`a_cleanly_stopped_pane_centres_its_short_message_at_${width}`, async ({ page }) => {
    await page.addInitScript(() => {
      window.__NSB_STOPPED_PANE__ = "plain";
    });
    await page.setViewportSize({ width, height: 900 });
    await openScreen(page, "ws-grid");
    const view = page.locator('nsb-pane[aria-label^="codex"] .loading.centred');
    await expect(view.locator(".head")).toHaveText("Stopped");
    await expect(view.locator(".msg")).toHaveText("The sandbox is not running.");
    for (const sel of [".head", ".msg"]) {
      expect(await textOffCentre(view, view.locator(sel)), sel).toBeLessThanOrEqual(3);
    }
    expect(await actionsOffCentre(view)).toBeLessThanOrEqual(3);
  });

  test(`a_failed_create_pane_is_centred_at_${width}`, async ({ page }) => {
    const view = await failedCreate(page, width);
    const column = view.locator(".startup");
    await expect(column).not.toHaveClass(/\bbare\b/);
    expect(await offCentre(view, column)).toBeLessThanOrEqual(3);
    expect((await box(column)).width).toBeLessThanOrEqual(560);
    // The steps stay left-aligned in the column.
    const c = await box(column);
    const step = await box(view.locator(".st").first());
    expect(Math.abs(step.x - c.x)).toBeLessThanOrEqual(1);
    expect(await view.locator(".head").evaluate((el) => getComputedStyle(el).textAlign)).not.toBe("center");
  });
}
