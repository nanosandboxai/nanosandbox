// The home volume of a project (docs/desktop.md, "The project's home"): the launch form
// asks only whether the files are kept, and the pane asks when a start that wants an answer meets it in use.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const setHome = (page: Page, by: string | null) =>
  page.evaluate((b) => {
    window.__NSB_HOME__ = { by: b };
  }, by);

async function openSheet(page: Page, by: string | null) {
  await openScreen(page, "ws-grid");
  await setHome(page, by);
  await page.locator("nsb-ws-bar").getByRole("button", { name: "Launch agent" }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet.getByRole("button", { name: /Launch/ })).toBeEnabled();
  return sheet;
}

test("the_files_are_kept_unless_the_user_says_no_and_a_copy_is_used_while_they_are_in_use", async ({ page }) => {
  const sheet = await openSheet(page, "claude-a3f9c1");
  await expect(sheet).not.toContainText(/\bhome\b/i);
  await sheet.getByRole("button", { name: "Launch with a copy", exact: true }).click();
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0]?.home_volume)).toBe("copy");
  await page.locator("nsb-ws-bar").getByRole("button", { name: "Launch agent" }).first().click();
  const keep = sheet.getByRole("radiogroup", { name: "Keep the files?" });
  await expect(keep.getByRole("radio", { name: "Yes, for the next sandbox" })).toBeChecked();
  await keep.getByRole("radio", { name: "No", exact: true }).click();
  await expect(sheet.locator(".help.keep")).toContainText("deleted with the sandbox");
  await sheet.getByRole("button", { name: "Launch", exact: true }).click();
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[1]?.home_volume)).toBe("off");
});

// Another start was faster than this one: the pane asks, and goes on with the answer.
test("a_create_that_meets_a_home_in_use_asks_in_its_pane", async ({ page }) => {
  await openScreen(page, "ws-grid");
  // A request that asks (`auto`), as a sandbox started again sends it.
  await page.locator("nsb-rail").evaluate((el) =>
    el.dispatchEvent(new CustomEvent("nsb-new-agent", { detail: { project: "~/devdone-labs/nanosandbox", home_volume: "auto" }, bubbles: true, composed: true }))
  );
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet.getByRole("button", { name: /Launch/ })).toBeEnabled();
  await setHome(page, "claude-a3f9c1");
  await sheet.getByRole("button", { name: /Launch/ }).click();
  const pane = page.locator("nsb-pane", { hasText: "The home of nanosandbox is in use" });
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".foot nsb-button")).toHaveText(["Use a copy", "Start empty", "Open claude-a3f9c1", "Close pane"]);
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("is waiting for your choice");
  await view.getByRole("button", { name: "Use a copy" }).click();
  await expect(view).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_HOME_ANSWERS__)).toEqual(["copy"]);
});
