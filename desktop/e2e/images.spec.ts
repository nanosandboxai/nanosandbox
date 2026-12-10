import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("images_lists_the_cache_like_the_sketch", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await expect(view.getByRole("heading", { name: "Images" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("7 cached · 6.4 GB");
  await expect(view.locator(".banner")).toHaveCount(0);
  await expect(view.getByRole("row", { name: /ghcr\.io\/nanosandboxai\/claude/ })).toContainText("1.2 GB");
  await expect(view.getByRole("row", { name: /ubuntu/ })).toContainText("unused");
});

test("images_pull_via_the_dialog_shows_progress_then_completes", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await view.getByRole("button", { name: "Pull image" }).click();
  const dialog = view.locator("nsb-dialog.pull");
  await expect(view.getByRole("dialog", { name: "Pull image" })).toBeVisible();
  const field = dialog.getByRole("textbox");
  await expect(field).toHaveAttribute("placeholder", "ghcr.io/org/image:tag");
  await field.fill("alpine 3.20");
  await expect(dialog).toContainText("An image reference has no spaces");
  await field.fill("alpine:3.20");
  await dialog.getByRole("button", { name: "Pull", exact: true }).click();
  await expect(dialog.getByRole("status")).toContainText("Pulling alpine:3.20");
  // Not in the table yet: a temporary row at the top shows the pull.
  await expect(view.locator("tbody tr").first()).toHaveClass(/pulling-row/);
  await expect(view.locator("tr.pulling-row")).toContainText("alpine");
  await expect(view.getByRole("dialog", { name: "Pull image" })).toBeHidden();
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("Pulled alpine:3.20");
  await expect(view.locator("tr.pulling-row")).toHaveCount(0);
});

test("images_pull_again_shows_progress_in_that_row", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  const row = view.getByRole("row", { name: /postgres/ });
  await row.getByRole("button", { name: "Pull docker.io/library/postgres:17 again" }).click();
  await expect(row.locator(".rowpull nsb-progress")).toBeVisible();
  await expect(row.getByRole("button", { name: "Cancel pull" })).toBeVisible();
  await expect(row.getByRole("button", { name: /^Remove/ })).toHaveCount(0);
  await expect(view.locator("tr.pulling-row")).toHaveCount(0);
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("Pulled docker.io/library/postgres:17");
  await expect(row.locator(".rowpull")).toHaveCount(0);
});

test("images_closing_the_pull_dialog_keeps_the_pull_running", async ({ page }) => {
  await openScreen(page, "img-pull");
  const view = page.locator("nsb-images");
  const dialog = view.locator("nsb-dialog.pull");
  await expect(dialog.getByRole("status")).toContainText("Pulling ghcr.io/nanosandboxai/claude:latest · 1/3 layers");
  await dialog.getByRole("button", { name: "Close" }).click();
  const row = view.getByRole("row", { name: /ghcr\.io\/nanosandboxai\/claude/ });
  await expect(row.locator(".rowpull .status")).toHaveText("Pulling 33 / 72 MB");
  await expect(row.getByRole("button", { name: "Cancel pull" })).toBeVisible();
});

test("images_remove_and_prune_confirm_first", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await view.getByRole("button", { name: "Remove docker.io/library/node:22-alpine" }).click();
  await expect(page.getByRole("alertdialog", { name: "Remove image node:22-alpine?" })).toBeVisible();
  // Slotted content is not inside the kit's <dialog>: read it from the host.
  const dialog = view.locator("nsb-dialog.confirm");
  await expect(dialog).toContainText("It is used by web-preview");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await view.getByRole("button", { name: "Prune unused" }).click();
  await expect(page.getByRole("alertdialog", { name: "Prune 1 unused image?" })).toBeVisible();
});

test("images_without_the_capability_shows_the_preview_banner", async ({ page }) => {
  await openScreen(page, "img-nocap");
  const view = page.locator("nsb-images");
  await expect(view.locator(".banner")).toContainText("Preview — needs the images protocol capability");
  await expect(view.locator("table")).toHaveCount(0);
  await expect(view.getByRole("button", { name: "Pull image" })).toBeDisabled();
});
