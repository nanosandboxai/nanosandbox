// The sandbox panel's Sessions section (sketch 3f, 3h, 3k): the focused
// pane's saved conversations above Skills; Attach switches the pane to one
// (the agent restarts on it), Delete asks, removes it and notifies; the
// section folds and stays folded. The stub lists four synthetic
// conversations (stubSessions; more with __NSB_MANY_SESSIONS__).
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const opens = (page: Page) => page.evaluate(() => window.__NSB_PTY_OPENS__ ?? []);
const deletes = (page: Page) => page.evaluate(() => window.__NSB_SESSION_DELETES__ ?? []);

/** The panel's Sessions section of the running claude pane of `ws`. */
async function sessionsOf(page: Page): Promise<Locator> {
  await page.setViewportSize({ width: 1180, height: 820 });
  await openScreen(page, "ws");
  const pane = page.locator("nsb-workspace").locator('nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions");
  await expect(section.locator(".it")).toHaveCount(4);
  return section;
}

test("sessions_list_newest_first_above_skills", async ({ page }) => {
  const section = await sessionsOf(page);
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  const top = async (sel: string) => (await drawer.locator(`.body > ${sel}`).boundingBox())!.y;
  expect(await top("nsb-sandbox-sessions")).toBeLessThan(await top("nsb-sandbox-skills"));
  await expect(section.locator(".t")).toHaveText(["Parser refactor and tests", "Fix the flaky upload test", "Add a dark theme toggle", "Untitled"]);
  await expect(section.locator(".it").nth(0).locator("nsb-chip")).toHaveText("Current");
  await expect(section.locator(".it").nth(1).locator(".m")).toHaveText("2 h ago · 9 messages");
  await expect(section.getByRole("button", { name: "Switch claude to Parser refactor and tests" })).toBeDisabled();
  await expect(section.getByRole("button", { name: "Delete Parser refactor and tests" })).toBeDisabled();
  await expect(section.getByRole("button", { name: "Switch claude to Untitled" })).toBeEnabled();
  // The row's two icon buttons sit on one line at its right end.
  const row = section.locator(".it").nth(1);
  const [a, d, r] = await Promise.all([row.locator("nsb-icon-button.attach"), row.locator("nsb-icon-button.delete"), row].map(async (l) => (await l.boundingBox())!));
  expect(Math.abs(a.y + a.height / 2 - (d.y + d.height / 2))).toBeLessThan(1);
  expect(Math.abs(d.x + d.width - (r.x + r.width))).toBeLessThan(1);
});

test("attach_switches_the_pane_to_that_conversation", async ({ page }) => {
  const section = await sessionsOf(page);
  await section.getByRole("button", { name: "Switch claude to Fix the flaky upload test" }).click();
  await expect.poll(async () => (await opens(page)).filter((o) => o.paneId === 1).at(-1)).toEqual({ paneId: 1, resumed: true, sessionId: "s-upload" });
  // The list is read again: the switched-to conversation is now current.
  await expect(section.locator(".it").nth(1).locator("nsb-chip")).toHaveText("Current", { timeout: 5_000 });
  await expect(section.getByRole("button", { name: "Switch claude to Fix the flaky upload test" })).toBeDisabled();
  await expect(section.getByRole("button", { name: "Delete Parser refactor and tests" })).toBeEnabled();
});

test("delete_asks_then_removes_and_notifies", async ({ page }) => {
  const section = await sessionsOf(page);
  await section.getByRole("button", { name: "Delete Add a dark theme toggle" }).click();
  const dialog = page.getByRole("alertdialog", { name: "Delete this conversation?" });
  await expect(dialog).toBeVisible();
  await expect(section.locator("nsb-dialog.confirm")).toContainText("“Add a dark theme toggle”. It is removed from Claude's saved conversations and can't be restored.");
  await section.locator("nsb-dialog.confirm").getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
  expect(await deletes(page)).toEqual([]);
  await section.getByRole("button", { name: "Delete Add a dark theme toggle" }).click();
  await section.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete", exact: true }).click();
  await expect(section.locator(".it")).toHaveCount(3);
  await expect(section.locator(".t")).toHaveText(["Parser refactor and tests", "Fix the flaky upload test", "Untitled"]);
  expect(await deletes(page)).toEqual([{ paneId: 1, sessionId: "s-theme" }]);
  await expect(page.locator("nsb-app-toaster nsb-toast").filter({ hasText: "Conversation deleted" })).toBeVisible();
});

test("many_conversations_show_the_newest_ten_then_show_all", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_MANY_SESSIONS__ = 12));
  await page.setViewportSize({ width: 1180, height: 820 });
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions");
  await expect(section.locator(".it")).toHaveCount(10);
  await section.getByRole("button", { name: "Show all" }).click();
  await expect(section.locator(".it")).toHaveCount(12);
  await section.getByRole("button", { name: "Show fewer" }).click();
  await expect(section.locator(".it")).toHaveCount(10);
});

test("an_empty_list_says_so_and_the_section_stays_folded", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_NO_SESSIONS__ = true));
  await page.setViewportSize({ width: 1180, height: 820 });
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions");
  await expect(section.getByText("No saved conversations yet.")).toBeVisible();
  const head = section.locator("nsb-disclosure").getByRole("button", { name: /^Sessions/ });
  await head.click();
  await expect(head).toHaveAttribute("aria-expanded", "false");
  await expect(section.getByText("No saved conversations yet.")).toBeHidden();
  await expect(section.getByRole("button", { name: "Refresh conversations" })).toBeVisible();
  await page.reload();
  await expect(page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions nsb-disclosure").getByRole("button", { name: /^Sessions/ })).toHaveAttribute("aria-expanded", "false");
});
