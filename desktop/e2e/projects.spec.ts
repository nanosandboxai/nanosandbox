// The local projects and the account button in the wide menu, on the
// test-only IPC stub.
import { expect, test, type Page } from "@playwright/test";
import { capture, openScreen } from "./support/app";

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
  await expect(page.getByRole("dialog", { name: "Launch an agent" }).locator("nsb-select#project")).toContainText("webshop");
  await page.keyboard.press("Escape");
  await line.locator(".project").click();
  await expect(page.locator("nsb-ws-bar .proj")).toContainText("webshop");

  await menu.getByRole("button", { name: "Add project" }).click();
  const dialog = page.locator("nsb-add-project");
  await expect(dialog.getByRole("radio", { name: "Local folder" })).toBeChecked();
  await expect(dialog.getByRole("button", { name: "Add", exact: true })).toBeDisabled();
  await dialog.getByRole("button", { name: "Choose folder" }).click();
  await dialog.getByRole("button", { name: "Add", exact: true }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(menu.locator(".pj.shown")).toHaveCount(1);
});

test("a_git_repository_is_added_as_a_project", async ({ page }) => {
  const menu = await wideMenu(page);
  const add = async () => {
    await menu.getByRole("button", { name: "Add project" }).click();
    await dialog.getByRole("radio", { name: "Git repository" }).click();
  };
  const dialog = page.locator("nsb-add-project");
  const button = (name: string) => dialog.getByRole("button", { name, exact: true });
  await add();
  await expect(button("Add")).toBeDisabled();
  await dialog.getByRole("combobox", { name: "Address" }).fill("https://dana:x@github.com/acme/shop");
  await dialog.getByRole("combobox", { name: "Address" }).press("Tab");
  await expect(dialog.locator("nsb-combobox").first()).toContainText("Leave the password or token out");
  await expect(button("Add")).toBeDisabled();

  // The user's own repositories are there to pick from.
  await dialog.getByRole("combobox", { name: "Address" }).fill("");
  await expect(dialog.getByRole("option")).toHaveCount(2);
  await capture(page, "project-pick-app");
  await dialog.getByRole("option", { name: /acme\/billing/ }).click();
  await expect(dialog.getByRole("combobox", { name: "Address" })).toHaveValue("https://github.com/acme/billing.git");
  await expect(dialog.getByLabel("Name")).toHaveValue("billing");

  // An error stays in the dialog.
  await dialog.getByRole("combobox", { name: "Address" }).fill("https://github.com/acme/private.git");
  await expect(dialog.getByLabel("Name")).toHaveValue("private");
  await button("Add").click();
  await expect(dialog.getByRole("alert")).toContainText("github.com wants a sign-in");

  // Cancel stops the copy, and closes only then.
  await dialog.getByRole("combobox", { name: "Address" }).fill("git@github.com:acme/shop.git");
  await expect(dialog.getByLabel("Name")).toHaveValue("shop");
  await dialog.getByRole("combobox", { name: "Address" }).press("Enter");
  await expect(dialog.getByRole("status")).toHaveText("Copying the repository… 40%");
  await button("Cancel").click();
  await expect(dialog.getByRole("status")).toHaveCount(0);
  await expect(button("Add")).toBeEnabled();

  await button("Add").click();
  await expect(dialog.getByRole("status")).toBeVisible();
  await page.evaluate(() => window.__NSB_COPY_GO__!());
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator("nsb-toaster")).toContainText("shop added");
  await expect(page.locator("nsb-toaster")).toContainText("Its submodules are not copied.");
  await expect(menu.locator(".pj.shown")).toContainText("shop");
  await menu.getByRole("button", { name: "Projects", exact: true }).click();
  await expect(page.getByRole("table", { name: "Projects" })).toContainText("git@github.com:acme/shop");

  // A second one joins it, each in a folder of its own.
  await page.getByRole("button", { name: "Repositories of shop" }).click();
  const list = page.locator("nsb-project-sources");
  await expect(list.getByRole("listitem")).toHaveCount(1);
  await expect(list.getByRole("button", { name: /^Remove/ })).toHaveCount(0);
  await list.getByRole("button", { name: "Add repository" }).click();
  await dialog.getByRole("combobox", { name: "Address" }).fill("https://github.com/acme/api");
  await expect(dialog.getByLabel("Folder")).toHaveValue("api");
  await button("Add").click();
  await page.evaluate(() => window.__NSB_COPY_GO__!());
  await expect(list.getByRole("listitem")).toHaveText([/shop.*acme\/shop · main/s, /api.*github\.com\/acme\/api · main/s]);
  await expect(page.getByRole("table", { name: "Projects" })).toContainText("shop, api");
  await list.getByRole("button", { name: "Remove shop" }).click();
  await list.getByRole("button", { name: "Delete copy" }).click();
  await expect(list.getByRole("alert")).toContainText("only on this computer");
  await list.getByRole("button", { name: "Remove api" }).click();
  await list.getByRole("button", { name: "Delete copy" }).click();
  await expect(list.getByRole("listitem")).toHaveCount(1);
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
