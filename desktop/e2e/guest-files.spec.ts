import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";
import type { Page } from "@playwright/test";

/** The Workspace with the claude pane's sandbox having no project: shown under All projects. */
async function openNoProject(page: Page): Promise<void> {
  await openScreen(page, "ws");
  const bar = page.locator("nsb-ws-bar");
  await bar.locator(".proj").click();
  await bar.getByRole("menuitem", { name: /All projects/ }).click();
  await page.locator("nsb-ws-tabs").getByText("claude").first().click();
}

// A sandbox with no project (sketches 3l / 3m): its files are only in the
// guest; Save to a folder copies a group out, Save again copies later changes.
test("a_sandbox_without_a_project_lists_its_files_and_saves_them", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_NO_PROJECT__ = true));
  await openNoProject(page);
  const drawer = page.locator("nsb-ws-drawer");
  const row = drawer.locator(".brow.onlyin");
  await expect(row.locator(".nm")).toHaveText("todo-app");
  await expect(row.locator(".tot")).toHaveText("+425");
  await expect(drawer.locator(".note.only")).toHaveText("These files are only in this sandbox, not on your computer.");
  await expect(drawer.locator(".outs button.outf")).toHaveCount(5);
  await drawer.getByRole("button", { name: "Show more (2)" }).click();
  await expect(drawer.locator(".outs button.outf")).toHaveCount(7);
  await row.getByRole("button", { name: "Save to a folder" }).click();
  const toaster = page.locator("nsb-app-toaster");
  await expect(toaster).toContainText("Saved todo-app to ~/code/new-project");
  await expect(toaster).toContainText("7 files. node_modules was left out.");
  await expect(toaster.getByRole("button", { name: /Show in Finder|Show in Explorer|Open folder/ })).toBeVisible();
  await expect(drawer.locator(".note.only")).toContainText("Copied to ~/code/new-project/todo-app.");
  // Save again: to the same folder, no dialog.
  await row.getByRole("button", { name: "Save again" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_SAVES__?.map((s) => [s.group, s.dest, s.mode]))).toEqual([
    ["todo-app", "/Users/me/code/new-project", "ask"],
    ["todo-app", null, "ask"]
  ]);
});

test("a_folder_with_other_copies_asks_before_replacing", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_NO_PROJECT__ = true;
    window.__NSB_SAVE_DIFFERS__ = true;
  });
  await openNoProject(page);
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.locator(".brow.onlyin").getByRole("button", { name: "Save to a folder" }).click();
  const dialog = drawer.locator("nsb-dialog.replace");
  await expect(dialog).toContainText("has other copies of 1 file");
  await expect(dialog).toContainText("src/App.jsx");
  await dialog.getByRole("button", { name: "Replace the files that differ" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_SAVES__?.map((s) => s.mode))).toEqual(["ask", "replace"]);
  await expect(page.locator("nsb-app-toaster")).toContainText("Saved todo-app");
});

test("a_file_of_the_sandbox_opens_beside_the_panel", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_NO_PROJECT__ = true));
  await openNoProject(page);
  await page.locator("nsb-ws-drawer").getByRole("button", { name: "App.jsx", exact: true }).click();
  await expect(page.locator("nsb-workspace nsb-editor-view")).toHaveCount(1);
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_OPENS__?.at(-1)?.path)).toBe("todo-app/src/App.jsx");
});
