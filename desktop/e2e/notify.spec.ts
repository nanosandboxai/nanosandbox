// One place for notifications (sketch screen 5d, toast-variants.html A): an
// action failure is one toast at the bottom right, above the status bar, and
// an entry in the bell; a runtime refusal is worded plainly with its action.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const toasts = (page: Page) => page.locator("nsb-app-toaster nsb-toast");

test("an_action_failure_is_one_toast_bottom_right_and_a_bell_entry", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await view.getByRole("button", { name: "Kill web-preview" }).click();
  await page.getByRole("alertdialog", { name: "Kill web-preview?" }).getByRole("button", { name: "Kill" }).click();

  await expect(toasts(page)).toHaveCount(1);
  const toast = toasts(page).first();
  await expect(toast.getByRole("alert")).toContainText("Could not kill web-preview");
  await expect(toast).toContainText("Sandbox 'web-preview' is busy.");
  // No raw protocol code in what the user reads.
  expect(await toast.getByRole("alert").innerText()).not.toMatch(/\b[a-z]+_[a-z_]+:/);
  // Nothing inline on the page.
  await expect(view.locator(".notice")).toHaveCount(0);

  // Bottom right: 12 px from the right edge, just above the 24 px status bar.
  const box = await toast.boundingBox();
  const vp = page.viewportSize();
  if (!box || !vp) throw new Error("no layout");
  expect(Math.round(vp.width - (box.x + box.width))).toBe(12);
  expect(Math.round(vp.height - (box.y + box.height))).toBe(34);

  // The bell keeps it, with the raw code under the plain words.
  const bell = page.locator("nsb-notifications");
  await expect(bell.getByRole("button", { name: "Notifications (1 unread)" })).toBeVisible();
  await bell.getByRole("button", { name: /Notifications/ }).click();
  const list = bell.getByRole("dialog", { name: "Notifications" });
  await expect(list).toContainText("Could not kill web-preview");
  await expect(list.locator("code")).toHaveText("Conflict: invalid_state: sandbox 'web-preview' is busy");

  // An error stays until dismissed.
  await page.waitForTimeout(4500);
  await expect(toasts(page)).toHaveCount(1);
  await toast.getByRole("button", { name: "Dismiss" }).click();
  await expect(toasts(page)).toHaveCount(0);
});

test("a_full_disk_says_so_plainly_and_opens_storage", async ({ page }) => {
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("row", { name: /codex-7be210/ }).click();
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("heading", { name: "codex-7be210" })).toBeVisible();
  await drawer.getByRole("button", { name: "Fork", exact: true }).click();

  const toast = toasts(page).first();
  await expect(toast).toContainText("Not enough disk space to start a sandbox");
  await expect(toast).toContainText("785 MB free, 2 GB needed.");
  await expect(toast).not.toContainText("invalid_state");
  await toast.getByRole("button", { name: "Open storage" }).click();
  await expect(page.locator("nsb-settings").getByRole("heading", { name: "Runtime & storage" })).toBeVisible();
  await expect(toasts(page)).toHaveCount(0);
});
