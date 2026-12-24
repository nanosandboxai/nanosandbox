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

test("a_new_sandbox_shows_the_open_conversation_then_the_saved_one_with_no_click", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_NO_SESSIONS__ = true));
  await page.setViewportSize({ width: 1180, height: 820 });
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions");
  const rows = section.locator(".it");
  // Open, nothing sent: the agent has saved nothing.
  await expect(rows).toHaveCount(1);
  await expect(rows.locator(".t")).toHaveText("New conversation");
  await expect(rows.locator("nsb-chip")).toHaveText("Current");
  await expect(rows.locator(".m")).toHaveText("Saved after your first message");
  await expect(rows.locator("nsb-icon-button")).toHaveCount(0);
  await expect(section.getByText("No saved conversations yet.")).toHaveCount(0);
  await expect(section.locator("nsb-disclosure").getByRole("button", { name: /^Sessions/ })).toContainText("0");
  // The agent saves it; then a /clear inside the agent saves another one.
  await page.evaluate(() => window.__NSB_SAVE_CONVERSATION__!(1, "Add a health check"));
  await expect(rows.locator(".t")).toHaveText(["Add a health check"]);
  await expect(rows.locator("nsb-chip")).toHaveText("Current");
  await page.evaluate(() => window.__NSB_SAVE_CONVERSATION__!(1, "Write the changelog"));
  await expect(rows.locator(".t")).toHaveText(["Write the changelog", "Add a health check"]);
  await expect(rows.nth(0).locator("nsb-chip")).toHaveText("Current");
  // The one just left was written since the pane opened: in use, kept; it can be attached.
  await expect(rows.nth(1).locator("nsb-chip")).toHaveText("In use");
  await expect(section.getByRole("button", { name: "Delete Add a health check" })).toBeDisabled();
  await expect(section.getByRole("button", { name: "Switch claude to Add a health check" })).toBeEnabled();
});

test("a_live_change_keeps_the_delete_confirm_open_and_show_all", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_MANY_SESSIONS__ = 12));
  await page.setViewportSize({ width: 1180, height: 820 });
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions");
  await expect(section.locator(".it")).toHaveCount(10);
  await section.getByRole("button", { name: "Show all" }).click();
  await section.getByRole("button", { name: "Delete Fix the flaky upload test" }).click();
  const dialog = page.getByRole("alertdialog", { name: "Delete this conversation?" });
  await expect(dialog).toBeVisible();
  await page.evaluate(() => window.__NSB_SAVE_CONVERSATION__!(1, "Write the changelog"));
  await expect(section.locator(".it")).toHaveCount(13);
  await expect(dialog).toBeVisible();
  await section.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete", exact: true }).click();
  await expect(section.locator(".it")).toHaveCount(12);
  expect(await deletes(page)).toEqual([{ paneId: 1, sessionId: "s-upload" }]);
});

test("a_live_change_keeps_the_focused_button", async ({ page }) => {
  const section = await sessionsOf(page);
  // The button inside the row (its shadow root delegates the focus to it).
  const focused = () =>
    page.evaluate(() => {
      let el: Element | null = document.activeElement;
      let label = "";
      while (el) {
        label = el.getAttribute("label") ?? label;
        el = el.shadowRoot?.activeElement ?? null;
      }
      return label;
    });
  await section.getByRole("button", { name: "Switch claude to Add a dark theme toggle" }).focus();
  expect(await focused()).toBe("Switch claude to Add a dark theme toggle");
  await page.evaluate(() => window.__NSB_SAVE_CONVERSATION__!(1, "Write the changelog"));
  await expect(section.locator(".it")).toHaveCount(5);
  expect(await focused()).toBe("Switch claude to Add a dark theme toggle");
});

test("nothing_is_read_while_another_page_shows", async ({ page }) => {
  const section = await sessionsOf(page);
  const reads = () => page.evaluate(() => window.__NSB_SESSION_READS__?.[1] ?? 0);
  await page.getByRole("button", { name: "Images", exact: true }).click();
  await expect(section).toBeHidden();
  const before = await reads();
  await page.evaluate(() => {
    window.__NSB_SAVE_CONVERSATION__!(1, "First");
    window.__NSB_SAVE_CONVERSATION__!(1, "Second");
  });
  await page.waitForTimeout(300);
  expect(await reads()).toBe(before);
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  await expect(section.locator(".t").first()).toHaveText("Second");
  expect(await reads()).toBe(before + 1);
});

test("the_section_folds_and_stays_folded", async ({ page }) => {
  const section = await sessionsOf(page);
  const head = section.locator("nsb-disclosure").getByRole("button", { name: /^Sessions/ });
  await head.click();
  await expect(head).toHaveAttribute("aria-expanded", "false");
  await expect(section.locator(".it").first()).toBeHidden();
  await expect(section.getByRole("button", { name: "Refresh conversations" })).toBeVisible();
  await page.reload();
  await expect(page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions nsb-disclosure").getByRole("button", { name: /^Sessions/ })).toHaveAttribute("aria-expanded", "false");
});

test("a_stopped_pane_with_nothing_saved_says_so", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_NO_SESSIONS__ = true;
    window.__NSB_STOPPED_PANE__ = true;
  });
  await page.setViewportSize({ width: 1180, height: 820 });
  await openScreen(page, "ws-grid");
  await page.locator('nsb-pane[aria-label^="codex"]').click({ position: { x: 60, y: 12 } });
  await expect(page.locator("nsb-workspace nsb-ws-drawer section.summary")).toContainText("codex");
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-sessions");
  await expect(section.getByText("No saved conversations yet.")).toBeVisible();
  await expect(section.locator(".it")).toHaveCount(0);
});
