// The home volume of a project (docs/desktop.md, "The project's home"): what the New
// sandbox sheet asks when another sandbox uses it, and what the pane asks when only the
// create found out.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const setHome = (page: Page, by: string | null) =>
  page.evaluate((b) => {
    window.__NSB_HOME__ = { by: b };
  }, by);

async function openSheet(page: Page, by: string | null) {
  await openScreen(page, "ws-grid");
  await setHome(page, by);
  await page.locator("nsb-toolbar, nsb-titlebar").getByRole("button", { name: "New sandbox" }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet.getByRole("button", { name: /Create & open terminal/ })).toBeEnabled();
  return sheet;
}

test("the_sheet_asks_about_a_home_in_use_and_sends_the_answer", async ({ page }) => {
  const sheet = await openSheet(page, "claude-a3f9c1");
  await expect(sheet.locator(".home-used")).toContainText("claude-a3f9c1 is using the home of nanosandbox. Only one sandbox can use it at a time.");
  const copy = sheet.getByRole("radio", { name: "Start with a copy" });
  await expect(copy).toHaveAttribute("aria-checked", "true");
  // The label, the choice and the line above it share the form's columns.
  const [seg, field] = [await sheet.locator("#home").boundingBox(), await sheet.locator("#branch").boundingBox()];
  expect([seg?.x, seg?.width]).toEqual([field?.x, field?.width]);
  await sheet.getByRole("radio", { name: "Start with an empty home" }).click();
  await expect(sheet).toContainText("The home starts empty and is removed with the sandbox.");
  await expect(sheet.locator(".left-out")).toContainText("the home");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0]?.home_volume)).toBe("off");
});

test("the_sheet_opens_the_sandbox_that_uses_the_home_instead", async ({ page }) => {
  const sheet = await openSheet(page, "claude-a3f9c1");
  await sheet.getByRole("button", { name: "Open claude-a3f9c1" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.locator('nsb-pane[aria-label^="claude"][focused]')).toHaveCount(1);
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__)).toBeUndefined();
});

test("a_free_home_asks_nothing", async ({ page }) => {
  const sheet = await openSheet(page, null);
  await expect(sheet.locator(".help.home")).toHaveText("Its home still has the files and tools of your last sandbox there.");
  await expect(sheet.locator("#home")).toHaveCount(0);
});

// Another start was faster than this one: the pane asks, and goes on with the answer.
test("a_create_that_meets_a_home_in_use_asks_in_its_pane", async ({ page }) => {
  const sheet = await openSheet(page, null);
  await setHome(page, "claude-a3f9c1");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  const pane = page.locator("nsb-pane", { hasText: "The home of nanosandbox is in use" });
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".foot nsb-button")).toHaveText(["Start with a copy", "Start with an empty home", "Open claude-a3f9c1", "Close pane"]);
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("is waiting for your choice");
  await view.getByRole("button", { name: "Start with a copy" }).click();
  await expect(view).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_HOME_ANSWERS__)).toEqual(["copy"]);
});
