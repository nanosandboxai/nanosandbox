// Bulk delete (plan polish 4, section 2; sketch #sb-bulk): a kit checkbox
// per row and in the header, "N selected · Delete · Clear" in the page head,
// one danger confirm listing what goes, then one notification with the
// result. Space toggles the focused row, ⌘A / Ctrl+A selects every shown row.
// Rows in use are skipped with the reason.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const toasts = (page: Page) => page.locator("nsb-toaster nsb-toast");

test("sandboxes_bulk_delete_stops_running_ones_and_reports_once", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  const head = view.getByRole("checkbox", { name: "Select all sandboxes" });
  await expect(head).toHaveAttribute("aria-checked", "false");
  await expect(view.getByRole("group", { name: "Selection" })).toHaveCount(0);

  // A row's checkbox ticks it without opening that row's drawer (claude's stays).
  await expect(view.locator("tr.sel")).toContainText("claude-a3f9c1");
  await view.getByRole("checkbox", { name: "Select opencode-91aa4e" }).click();
  await expect(view.locator("tr.sel")).toContainText("claude-a3f9c1");
  await expect(head).toHaveAttribute("aria-checked", "mixed");
  const bar = view.getByRole("group", { name: "Selection" });
  await expect(bar).toContainText("1 selected");

  // Space on a focused row toggles it.
  const web = view.getByRole("row", { name: /web-preview/ });
  await web.focus();
  await page.keyboard.press("Space");
  await expect(view.getByRole("checkbox", { name: "Select web-preview" })).toHaveAttribute("aria-checked", "true");
  // ⌘A / Ctrl+A selects every row; Clear empties the selection.
  await page.keyboard.press("ControlOrMeta+a");
  await expect(head).toHaveAttribute("aria-checked", "true");
  await expect(bar).toContainText("6 selected");
  await bar.getByRole("button", { name: "Clear" }).click();
  await expect(bar).toHaveCount(0);

  for (const name of ["opencode-91aa4e", "web-preview", "goose-c41d08"]) {
    await view.getByRole("checkbox", { name: `Select ${name}` }).click();
  }
  await view.getByRole("group", { name: "Selection" }).getByRole("button", { name: "Delete" }).click();
  const dialog = page.getByRole("alertdialog", { name: "Delete 3 sandboxes?" });
  await expect(dialog).toBeVisible();
  const host = view.locator("nsb-dialog.confirm");
  await expect(host).toHaveAttribute("tone", "danger");
  await expect(host).toContainText(
    "goose-c41d08, opencode-91aa4e and web-preview are removed with their state. goose-c41d08 and web-preview are running: they are stopped first. Project work is saved to its branch first. This cannot be undone."
  );
  await expect(host.getByRole("button", { name: "Cancel" })).toBeFocused();
  await host.getByRole("button", { name: "Stop and delete" }).click();
  await expect(dialog).toBeHidden();

  // One notification: two removed, goose refused its stop.
  await expect(toasts(page)).toHaveCount(1);
  await expect(toasts(page).first()).toContainText("2 sandboxes removed, 1 failed");
  await expect(toasts(page).first()).toContainText("goose-c41d08:");
  await page.evaluate(() => document.querySelector("nsb-shell")?.loadSandboxes());
  await expect(view.getByRole("row", { name: /opencode-91aa4e|web-preview/ })).toHaveCount(0);
  await expect(view.getByRole("row", { name: /goose-c41d08/ })).toHaveCount(1);
});

test("images_bulk_delete_skips_images_in_use", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await view.getByRole("row", { name: /ubuntu/ }).waitFor();
  await view.getByRole("checkbox", { name: "Select all images" }).click();
  await view.getByRole("group", { name: "Selection" }).getByRole("button", { name: "Delete" }).click();
  const host = view.locator("nsb-dialog.confirm");
  await expect(page.getByRole("alertdialog", { name: "Delete 1 image?" })).toBeVisible();
  await expect(host).toContainText("Removes ubuntu:24.04");
  await expect(host).toContainText("node:22-alpine (used by web-preview)");
  await host.getByRole("button", { name: "Delete" }).click();
  await expect(toasts(page).first()).toContainText("1 image removed, 6 skipped");
  await expect(view.getByRole("row", { name: /ubuntu/ })).toHaveCount(0);
});

test("volumes_bulk_delete_skips_volumes_running_sandboxes_mount", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await view.getByRole("row", { name: /scratch/ }).waitFor();
  await view.getByRole("table").getByRole("row").nth(1).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await expect(view.getByRole("group", { name: "Selection" })).toContainText("5 selected");
  await view.getByRole("group", { name: "Selection" }).getByRole("button", { name: "Delete" }).click();
  const host = view.locator("nsb-dialog.confirm");
  await expect(page.getByRole("alertdialog", { name: "Delete 2 volumes?" })).toBeVisible();
  await expect(host).toContainText("Saved versions of shared volumes are deleted too.");
  await expect(host).toContainText("Skipped: pg-data (mounted in running pg-test), npm-cache (mounted in running web-preview)");
  await host.getByRole("button", { name: "Delete" }).click();
  await expect(toasts(page).first()).toContainText("2 volumes removed, 3 skipped");
  await expect(view.getByRole("row", { name: /scratch/ })).toHaveCount(0);
});

test("secrets_bulk_delete_removes_the_ticked_names", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  const boxes = view.getByRole("checkbox", { name: /^Select (?!all)/ });
  await expect(boxes.first()).toBeVisible();
  const n = await boxes.count();
  await view.getByRole("checkbox", { name: "Select all secrets" }).click();
  await view.getByRole("group", { name: "Selection" }).getByRole("button", { name: "Delete" }).click();
  const host = view.locator("nsb-dialog.confirm");
  await expect(page.getByRole("alertdialog", { name: `Delete ${n} secret${n === 1 ? "" : "s"}?` })).toBeVisible();
  await host.getByRole("button", { name: "Delete" }).click();
  await expect(toasts(page).first()).toContainText(`${n} secret${n === 1 ? "" : "s"} removed`);
  await expect(view.getByRole("checkbox", { name: /^Select (?!all)/ })).toHaveCount(0);
});
