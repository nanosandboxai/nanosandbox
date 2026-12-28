// Removing a sandbox whose files are only in it (sketches 3n / 3n′): one
// asks Save and remove or Remove without saving; several are named in the
// bulk confirm, and one that can't be asked gets the general sentence.
import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

const UNSAVED = {
  "opencode-91aa4e": { groups: [{ group: "todo-app", name: "todo-app", files: 7 }], unknown: false },
  "web-preview": { groups: [], unknown: true }
};

test("save_and_remove_saves_every_group_then_removes", async ({ page }) => {
  await page.addInitScript((u) => (window.__NSB_LOST_FILES__ = u), UNSAVED);
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await view.getByRole("row", { name: /opencode-91aa4e/ }).click();
  const drawer = page.locator("nsb-sandbox-drawer");
  await drawer.getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Remove" }).click();
  const host = view.locator("nsb-dialog.confirm");
  await expect(host).toContainText("todo-app (7 files) is only in this sandbox and would be deleted.");
  await expect(host.getByRole("button", { name: "Remove without saving" })).toBeVisible();
  await host.getByRole("button", { name: "Save and remove" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_REMOVED__)).toEqual(["opencode-91aa4e"]);
  expect(await page.evaluate(() => window.__NSB_SB_SAVES__)).toEqual([{ name: "opencode-91aa4e", group: "todo-app", dest: "/Users/me/code/new-project" }]);
});

test("remove_without_saving_removes_at_once", async ({ page }) => {
  await page.addInitScript((u) => (window.__NSB_LOST_FILES__ = u), UNSAVED);
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await view.getByRole("row", { name: /opencode-91aa4e/ }).click();
  await page.locator("nsb-sandbox-drawer").getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Remove" }).click();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Remove without saving" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_REMOVED__)).toEqual(["opencode-91aa4e"]);
  expect(await page.evaluate(() => window.__NSB_SB_SAVES__ ?? [])).toEqual([]);
});

test("removing_several_names_the_files_they_would_lose", async ({ page }) => {
  await page.addInitScript((u) => (window.__NSB_LOST_FILES__ = u), UNSAVED);
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  for (const name of ["opencode-91aa4e", "web-preview"]) {
    await view.getByRole("checkbox", { name: `Select ${name}` }).click();
  }
  await view.getByRole("group", { name: "Selection" }).getByRole("button", { name: "Delete" }).click();
  const host = view.locator("nsb-dialog.confirm");
  await expect(host).toContainText(
    "Files only in these sandboxes would be deleted: opencode-91aa4e: todo-app (7 files); web-preview: files the agent created outside a project are deleted with it (it can't be asked for them now)."
  );
});
