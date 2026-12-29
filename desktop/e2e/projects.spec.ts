// The local projects and the account button in the wide menu, on the
// test-only IPC stub.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

async function wideMenu(page: Page) {
  await page.addInitScript(() => window.localStorage.setItem("menu.slim", "false"));
  await openScreen(page, "ws");
  return page.locator("nsb-rail");
}

test("projects_are_added_opened_and_removed", async ({ page }) => {
  const menu = await wideMenu(page);
  await menu.getByRole("button", { name: "Projects", exact: true }).click();
  const table = page.getByRole("table", { name: "Projects" });
  const row = (name: string) => table.getByRole("row").filter({ has: page.getByRole("button", { name, exact: true }) });
  await expect(row("webshop")).toContainText("dev");
  await expect(row("old-demo")).toContainText("Folder not found");
  await row("old-demo").getByRole("button", { name: /^Remove old-demo/ }).click();
  await expect(row("old-demo")).toHaveCount(0);
  await expect(page.locator("nsb-toaster")).toContainText("Its folder stays on this computer.");

  // The menu's project: a plus on hover starts a sandbox in it, its name opens it.
  const line = menu.locator(".pj").filter({ hasText: "webshop" });
  await line.hover();
  await line.getByRole("button", { name: "New sandbox in webshop" }).click();
  await expect(page.getByRole("dialog", { name: "New sandbox" }).locator(".cmdline")).toContainText("/webshop");
  await page.keyboard.press("Escape");
  await line.locator(".project").click();
  await expect(page.locator("nsb-ws-bar .proj")).toContainText("webshop");

  await menu.getByRole("button", { name: "Add project" }).click();
  await expect(menu.locator(".pj.shown")).toHaveCount(1);
});

test("the_account_menu_opens_above_its_button", async ({ page }) => {
  const menu = await wideMenu(page);
  const account = menu.getByRole("button", { name: "Account and settings" });
  await account.click();
  const items = menu.getByRole("menuitem");
  await expect(items).toHaveCount(4);
  const last = (await items.last().boundingBox())!;
  expect(last.y + last.height).toBeLessThan((await account.boundingBox())!.y);
  await items.filter({ hasText: "Settings" }).click();
  await expect(page.locator("nsb-settings")).toBeVisible();
  await account.click();
  await items.filter({ hasText: "About" }).click();
  await expect(page.locator("nsb-settings").getByRole("heading", { name: "About" })).toBeVisible();
});
