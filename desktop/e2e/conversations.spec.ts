// A pane's saved conversations (sketch 1f, sessions.rs): the pane menu's
// Conversations sheet resumes one by id in a running pane; a stopped pane's
// Start menu offers Continue last conversation, New conversation and Choose
// conversation (the same sheet: Resume starts the sandbox on it). The stub
// lists four synthetic conversations (stubSessions).
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const opens = (page: Page) => page.evaluate(() => window.__NSB_PTY_OPENS__ ?? []);
const starts = (page: Page) => page.evaluate(() => window.__NSB_STARTS__ ?? []);

async function box(l: Locator) {
  const b = await l.boundingBox();
  if (!b) throw new Error("not visible");
  return b;
}

/** The running claude pane of `ws`, its terminal up. */
async function runningPane(page: Page): Promise<Locator> {
  await openScreen(page, "ws");
  const pane = page.locator("nsb-workspace").locator('nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  return pane;
}

/** The open sheet's dialog. Its content is slotted into the kit host, not inside the dialog: find it from {@link content}. */
const dialog = (pane: Locator) => pane.getByRole("dialog", { name: "Conversations" });
const content = (pane: Locator) => pane.locator("nsb-conversations nsb-sheet");

async function openSheet(pane: Locator): Promise<Locator> {
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await pane.getByRole("menuitem", { name: "Conversations" }).click();
  await expect(dialog(pane)).toBeVisible();
  return content(pane);
}

test("conversations_lists_and_resumes_one_in_a_running_pane", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const pane = await runningPane(page);
  const sheet = await openSheet(pane);
  await expect(sheet.getByText("Switching restarts the agent in this pane. Your current conversation stays saved.")).toBeVisible();
  const rows = pane.locator("nsb-conversations nsb-row");
  await expect(rows).toHaveCount(4);
  await expect(rows.locator(".title > span")).toHaveText(["Parser refactor and tests", "Fix the flaky upload test", "Add a dark theme toggle", "Untitled"]);
  // The newest is current (the pane continued it): its Resume is off.
  await expect(rows.nth(0).locator("nsb-chip")).toHaveText("Current");
  await expect(rows.nth(0).getByRole("button", { name: "Resume Parser refactor and tests" })).toBeDisabled();
  await expect(rows.nth(1).locator('[slot="help"]')).toHaveText("2 h ago · 9 messages");
  await expect(rows.nth(3).locator('[slot="help"]')).toHaveText("5 days ago");
  await rows.nth(1).getByRole("button", { name: "Resume Fix the flaky upload test" }).click();
  await expect(dialog(pane)).toBeHidden();
  // The terminal reopens on that conversation (by id), and the step says so.
  await expect.poll(async () => (await opens(page)).filter((o) => o.paneId === 1).at(-1)).toEqual({ paneId: 1, resumed: true, sessionId: "s-upload" });
  // Now the current one.
  const again = await openSheet(pane);
  await expect(pane.locator("nsb-conversations nsb-row").nth(1).locator("nsb-chip")).toHaveText("Current");
  // New conversation (top right) reopens fresh.
  await again.getByRole("button", { name: "New conversation" }).click();
  await expect(dialog(pane)).toBeHidden();
  await expect.poll(async () => (await opens(page)).filter((o) => o.paneId === 1).at(-1)).toEqual({ paneId: 1, resumed: false });
  // The open conversation is the unsaved one; the sheet follows it to the saved one.
  await openSheet(pane);
  await expect(rows).toHaveCount(5);
  await expect(rows.nth(0)).toContainText("New conversation");
  await expect(rows.nth(0).locator("nsb-chip")).toHaveText("Current");
  await expect(rows.nth(0).locator('[slot="help"]')).toHaveText("Saved after your first message");
  await expect(rows.nth(0).getByRole("button")).toHaveCount(0);
  await expect(pane.locator("nsb-conversations nsb-chip")).toHaveCount(1);
  await page.evaluate(() => window.__NSB_SAVE_CONVERSATION__!(1, "Add a health check"));
  await expect(rows.nth(0).locator(".title > span")).toHaveText("Add a health check");
  await expect(rows).toHaveCount(5);
  await expect(rows.nth(0).locator("nsb-chip")).toHaveText("Current");
  await expect(rows.nth(0).getByRole("button", { name: "Resume Add a health check" })).toBeDisabled();
});

test("a_chosen_conversation_shows_opening_it", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_AGENT__ = 2000;
  });
  const pane = page.locator("nsb-workspace").locator('nsb-pane[aria-label^="claude"]');
  await openScreen(page, "ws");
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  const sheet = await openSheet(pane);
  await sheet.getByRole("button", { name: "Resume Add a dark theme toggle" }).click();
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step.locator(".det")).toContainText("Opening the chosen conversation", { timeout: 10_000 });
});

test("a_stopped_pane_starts_on_a_chosen_conversation", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_STOPPED_PANE__ = true;
  });
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "ws-grid");
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  const view = pane.locator(".loading.centred");
  await view.getByRole("button", { name: "More ways to start" }).click();
  await expect(pane.getByRole("menuitem")).toHaveText(["Continue last conversation", "New conversation", "Choose conversation"]);
  await pane.getByRole("menuitem", { name: "Choose conversation" }).click();
  const sheet = content(pane);
  await expect(dialog(pane)).toBeVisible();
  await expect(sheet.getByText("Resume starts the sandbox on that conversation.")).toBeVisible();
  // Not running: nothing is current.
  await expect(pane.locator("nsb-conversations nsb-chip")).toHaveCount(0);
  await sheet.getByRole("button", { name: "Resume Add a dark theme toggle" }).click();
  await expect(dialog(pane)).toBeHidden();
  await expect.poll(() => starts(page)).toEqual([{ paneId: 2, fresh: false, sessionId: "s-theme" }]);
  await expect.poll(async () => (await opens(page)).filter((o) => o.paneId === 2).at(-1), { timeout: 10_000 }).toEqual({ paneId: 2, resumed: true, sessionId: "s-theme" });
});

test("the_sheet_loads_with_a_skeleton_then_shows_the_unsaved_conversation", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_SESSIONS__ = 1500;
    window.__NSB_NO_SESSIONS__ = true;
  });
  const pane = await runningPane(page);
  const sheet = await openSheet(pane);
  await expect(pane.locator("nsb-conversations nsb-skeleton").first()).toBeVisible();
  await expect(sheet.getByText("Saved after your first message")).toBeVisible({ timeout: 5_000 });
  await expect(pane.locator("nsb-conversations nsb-skeleton")).toHaveCount(0);
});

// §3a: New conversation sits at the top right by Close, on the heading's
// line; every Resume ends on one right edge, centred on its row's text.
for (const width of [1400, 820]) {
  test(`the_sheet_is_aligned_at_${width}`, async ({ page }) => {
    // No slide-in while the boxes are measured (reduced motion: a fade only).
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.setViewportSize({ width, height: 800 });
    const pane = await runningPane(page);
    const sheet = await openSheet(pane);
    await expect(pane.locator("nsb-conversations nsb-row")).toHaveCount(4);
    const heading = await box(dialog(pane).getByRole("heading", { name: "Conversations" }));
    const fresh = await box(sheet.getByRole("button", { name: "New conversation" }));
    const close = await box(dialog(pane).getByRole("button", { name: "Close" }));
    expect(fresh.x).toBeGreaterThan(heading.x + heading.width);
    expect(close.x).toBeGreaterThanOrEqual(fresh.x + fresh.width);
    expect(close.x - (fresh.x + fresh.width)).toBeLessThanOrEqual(12);
    expect(Math.abs(fresh.y + fresh.height / 2 - (heading.y + heading.height / 2))).toBeLessThanOrEqual(3);
    const resumes = pane.locator("nsb-conversations nsb-row nsb-button");
    const rights = await Promise.all([0, 1, 2, 3].map(async (i) => box(resumes.nth(i)).then((b) => b.x + b.width)));
    for (const r of rights) expect(Math.abs(r - rights[0])).toBeLessThanOrEqual(0.5);
    const row = await box(pane.locator("nsb-conversations nsb-row").nth(1));
    const btn = await box(resumes.nth(1));
    expect(Math.abs(row.y + row.height / 2 - (btn.y + btn.height / 2))).toBeLessThanOrEqual(3);
  });
}
