import { expect, test } from "@playwright/test";
import { capture, openScreen } from "./support/app";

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

test("a_login_for_a_private_registry_is_added_tried_and_deleted", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await view.getByRole("radio", { name: "Registries" }).click();
  const table = view.getByRole("table", { name: "Registries" });
  await expect(table.getByRole("row", { name: /ghcr\.io/ })).toContainText("dana");
  await capture(page, "img-registries-app");
  await view.getByRole("button", { name: "Add registry" }).click();
  const dialog = view.locator("nsb-dialog.login");
  await dialog.getByRole("textbox", { name: "Registry" }).fill("registry.example.com/team");
  await dialog.getByRole("textbox", { name: "Registry" }).press("Tab");
  await expect(dialog).toContainText("Name the registry only");
  await dialog.getByRole("textbox", { name: "Registry" }).fill("registry.example.com:5000");
  await dialog.getByLabel("User name").fill("robot");
  await expect(dialog.getByRole("button", { name: "Add", exact: true })).toBeDisabled();
  await expect(dialog.getByLabel("Password")).toHaveAttribute("type", "password");
  await dialog.getByLabel("Password").fill("token");
  await capture(page, "img-registry-add-app");
  await dialog.getByRole("button", { name: "Add", exact: true }).click();
  await expect(table.getByRole("row", { name: /registry\.example\.com:5000/ })).toContainText("robot");

  await view.getByRole("button", { name: "Try registry.example.com:5000" }).click();
  await expect(view.locator("nsb-dialog.pull").getByRole("textbox")).toHaveValue("registry.example.com:5000/");
  await view.locator("nsb-dialog.pull").getByRole("button", { name: "Cancel" }).click();

  await view.getByRole("button", { name: "Delete the login for ghcr.io" }).click();
  await expect(page.getByRole("alertdialog", { name: "Delete the login for ghcr.io?" })).toBeVisible();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete" }).click();
  await expect(table.getByRole("row", { name: /ghcr\.io/ })).toHaveCount(0);
});

test("images_without_the_capability_shows_the_preview_banner", async ({ page }) => {
  await openScreen(page, "img-nocap");
  const view = page.locator("nsb-images");
  await expect(view.locator(".banner")).toContainText("Preview — needs the images protocol capability");
  await expect(view.locator("table")).toHaveCount(0);
  await expect(view.getByRole("button", { name: "Pull image" })).toBeDisabled();
});
