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

test("images_pull_shows_progress_then_completes", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await view.getByRole("button", { name: "Pull image" }).click();
  await view.getByLabel("Image reference").fill("alpine:3.20");
  await view.getByRole("button", { name: "Pull", exact: true }).click();
  await expect(view.getByRole("status")).toContainText("Pulling alpine:3.20");
  await expect(view.getByRole("status")).toContainText("Pulled alpine:3.20.");
});

test("images_remove_and_prune_confirm_first", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await view.getByRole("button", { name: "Remove docker.io/library/node:22-alpine" }).click();
  const dialog = page.getByRole("alertdialog", { name: "Remove image node:22-alpine?" });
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
