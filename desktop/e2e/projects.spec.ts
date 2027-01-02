// The local projects and the account button in the wide menu, on the
// test-only IPC stub.
import { expect, test, type Page } from "@playwright/test";
import { capture, openScreen, posixPage } from "./support/app";

async function wideMenu(page: Page) {
  await page.addInitScript(() => window.localStorage.setItem("menu.slim", "false"));
  await openScreen(page, "ws");
  return page.locator("nsb-rail");
}

const rows = (page: Page) => page.getByRole("table", { name: "Projects" }).getByRole("row");
const row = (page: Page, name: string) => rows(page).filter({ has: page.getByRole("button", { name, exact: true }) });

test("a_project_opens_beside_the_list_and_can_be_deleted", async ({ page }) => {
  const menu = await wideMenu(page);
  await menu.getByRole("button", { name: "Projects", exact: true }).click();
  await expect(rows(page).first()).toHaveText(/Name\s*Folders\s*Git repositories\s*Sandboxes\s*Last launch/);
  await expect(row(page, "Web shop")).toContainText("webshop and webshop-api");
  await expect(row(page, "Web shop")).toContainText("acme/shop and acme/billing");
  await expect(row(page, "old-demo")).toContainText("Folder not found");
  await capture(page, "projects-app");

  // A click anywhere on the row shows it.
  await row(page, "Web shop").getByRole("cell").nth(4).click();
  const drawer = page.getByRole("dialog", { name: "Web shop" });
  await expect(drawer.locator("dl")).toContainText("~/devdone-labs/webshop-api");
  await expect(drawer.locator("dl")).toContainText("github.com/acme/billing");
  await capture(page, "project-drawer-app");
  await drawer.getByRole("tab", { name: "Sandboxes" }).click();
  await expect(drawer).toContainText("None yet.");
  await page.keyboard.press("Escape");
  await expect(drawer).toHaveCount(0);

  // One with a sandbox stays.
  await row(page, "nanosandbox").click();
  await expect(page.getByRole("dialog", { name: "nanosandbox" }).getByRole("button", { name: "Delete project" })).toBeDisabled();
  await page.keyboard.press("Escape");
  await row(page, "old-demo").click();
  await page.getByRole("button", { name: "Delete project" }).click();
  const ask = page.locator("nsb-projects > nsb-dialog, nsb-projects nsb-dialog").last();
  await expect(ask).toContainText(/stay on this (Mac|computer)/);
  await ask.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(row(page, "old-demo")).toHaveCount(0);
  await expect(page.locator("nsb-toaster")).toContainText("old-demo deleted");
});

test("the_menu_and_the_drawer_launch_in_a_project_and_open_it", async ({ page }) => {
  const menu = await wideMenu(page);
  const line = menu.locator(".pj").filter({ hasText: "Web shop" });
  await line.hover();
  await line.getByRole("button", { name: "Launch agent in Web shop" }).click();
  const project = page.getByRole("dialog", { name: "Launch an agent" }).locator("nsb-select#project");
  await expect(project).toContainText("Web shop");
  await page.keyboard.press("Escape");
  await line.locator(".project").click();
  await expect(page.locator("nsb-ws-bar .proj")).toContainText("Web shop");
  await menu.getByRole("button", { name: "Projects", exact: true }).click();
  await row(page, "docs-site").click();
  await page.getByRole("button", { name: "Launch agent", exact: true }).click();
  await expect(project).toContainText("docs-site");
});

test("a_project_needs_only_a_name_and_gets_folders_and_repositories", async ({ page }) => {
  await posixPage(page);
  const menu = await wideMenu(page);
  await menu.getByRole("button", { name: "New project" }).click();
  const dialog = page.locator("nsb-shell > nsb-project-dialog, nsb-project-dialog").first();
  const button = (name: string) => dialog.getByRole("button", { name, exact: true });
  await expect(button("Create project")).toBeDisabled();
  await dialog.getByRole("textbox", { name: "Name" }).fill("web SHOP");
  await expect(dialog).toContainText("Another project already has this name.");
  await expect(button("Create project")).toBeDisabled();
  await dialog.getByRole("textbox", { name: "Name" }).fill("Notes");
  await button("Create project").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(menu.locator(".pj.shown")).toContainText("Notes");

  await menu.getByRole("button", { name: "Projects", exact: true }).click();
  await row(page, "Notes").click();
  await page.getByRole("button", { name: "Edit project" }).click();
  await expect(dialog.getByRole("textbox", { name: "Name" })).toHaveValue("Notes");
  // A folder: a pasted path, or the system's picker.
  await button("Add folder").click();
  const folder = dialog.getByRole("combobox", { name: "Folder" });
  await folder.fill("/nowhere");
  await button("Add").click();
  await expect(dialog).toContainText("No folder at this path");
  await folder.fill("/Users/me/notes");
  await folder.press("Enter");
  await button("Add folder").click();
  await folder.fill("/Users/me/notes");
  await folder.press("Enter");
  await expect(dialog).toContainText("It is already in the list.");
  await button("Cancel").first().click();
  await button("Add folder").click();
  await button("Choose a folder").click();
  // A repository: an address, or one of the user's own, which says whether it is private.
  await button("Add repository").click();
  const address = dialog.getByRole("combobox", { name: "Git repository" });
  await address.fill("https://dana:x@github.com/acme/shop");
  await button("Add").click();
  await expect(dialog).toContainText("Leave the password or token out");
  await address.fill("");
  await expect(dialog.getByRole("option", { name: /acme\/billing/ })).toContainText("Private");
  await capture(page, "project-pick-app");
  await dialog.getByRole("option", { name: /acme\/billing/ }).click();
  await expect(dialog.locator("nsb-source-list").getByRole("listitem")).toHaveText([/notes.*\/Users\/me\/notes/s, /new-project/, /acme\/billing.*Private/s]);
  await capture(page, "project-edit-app");
  await button("Remove new-project").click();
  await button("Save").click();
  await expect(page.getByRole("dialog", { name: "Edit project" })).toHaveCount(0);
  await expect(row(page, "Notes")).toContainText("acme/billing");
  await expect(page.getByRole("dialog", { name: "Notes" }).locator("dl")).toContainText("/Users/me/notes");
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

test("a_project_says_what_its_new_sandboxes_get", async ({ page }) => {
  const menu = await wideMenu(page);
  await menu.getByRole("button", { name: "Projects", exact: true }).click();
  await page.getByRole("button", { name: "New project" }).last().click();
  const form = page.locator("nsb-project-dialog").first();
  await form.getByRole("textbox", { name: "Name" }).fill("Site");
  const skills = form.getByRole("region", { name: "Skills" });
  // Nothing is chosen for a new project, and a new entry can be made of each kind.
  await expect(form.locator("nsb-gets").getByRole("listitem")).toHaveCount(0);
  for (const name of ["New skill for Skills", "New server for MCP servers", "New entry for Secrets & variables", "Upload to library"]) await expect(form.getByRole("button", { name, exact: true })).toBeVisible();
  await skills.getByRole("button", { name: "New skill for Skills" }).click();
  await expect(page.getByRole("dialog", { name: "New skill" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "New skill" })).toHaveCount(0);
  await expect(form.getByRole("textbox", { name: "Name" }).first()).toHaveValue("Site");
  // What all projects have is offered anyway.
  await skills.getByRole("button", { name: "Choose Skills" }).click();
  const choose = form.locator("nsb-sheet");
  await expect(page.getByRole("dialog", { name: "Skills for this project" })).toBeVisible();
  await expect(choose.getByRole("checkbox", { name: "Use release-notes" })).toBeDisabled();
  await capture(page, "project-gets-choose-app");
  await choose.getByRole("checkbox", { name: "Use sql-conventions" }).click();
  await choose.getByRole("button", { name: "Use these" }).click();
  await expect(page.getByRole("dialog", { name: "Skills for this project" })).toHaveCount(0);
  await expect(form.getByRole("textbox", { name: "Name" })).toHaveValue("Site");
  // Of two that set one variable, one.
  await form.getByRole("button", { name: "Choose Secrets & variables" }).click();
  await choose.getByRole("checkbox", { name: "Use staging key" }).click();
  await choose.getByRole("checkbox", { name: "Use test key" }).click();
  await expect(choose.getByRole("status")).toHaveText("1 of 2 selected");
  await choose.getByRole("button", { name: "Use these" }).click();
  await form.getByRole("region", { name: "Secrets & variables" }).scrollIntoViewIfNeeded();
  await capture(page, "project-gets-app");

  // The project is there when only this fails, and the next try goes on with it.
  await page.evaluate(() => (window.__NSB_GIVE_FAILS__ = true));
  await form.getByRole("button", { name: "Create project" }).click();
  await expect(form.getByRole("alert")).toHaveText(/The project is saved, but not what it gets.*no longer in the library/);
  await form.getByRole("button", { name: "Create project" }).click();
  await expect(form.getByRole("textbox", { name: "Name" })).toHaveCount(0);
  await expect(row(page, "Site")).toHaveCount(1);
  expect((await page.evaluate(() => window.__NSB_GIVEN__))?.map((g) => g.picks)).toEqual([{ "sql-conventions": true, "test key": true }]);

  // Taken away again. A choice that was taken back is no change.
  await row(page, "Site").click();
  await page.getByRole("button", { name: "Edit project" }).click();
  const edit = form;
  await edit.getByRole("button", { name: "Leave out sql-conventions" }).click();
  await edit.getByRole("button", { name: "Leave out test key" }).click();
  await edit.getByRole("button", { name: "Choose Secrets & variables" }).click();
  await choose.getByRole("checkbox", { name: "Use test key" }).click();
  await choose.getByRole("button", { name: "Use these" }).click();
  await edit.getByRole("button", { name: "Save" }).click();
  await expect(form.getByRole("textbox", { name: "Name" })).toHaveCount(0);
  expect((await page.evaluate(() => window.__NSB_GIVEN__))?.at(-1)?.picks).toEqual({ "sql-conventions": false });
});
