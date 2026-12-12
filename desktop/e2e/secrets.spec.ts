import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("secrets_lists_names_and_sets_one_in_a_dialog", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await expect(view.getByRole("heading", { name: "Secrets" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("4 secrets · 4 running sandboxes · in memory");
  await expect(view).not.toContainText("lost when it stops");
  await expect(view.getByRole("row", { name: /POSTGRES_PASSWORD/ })).toContainText("pg-test");

  await view.getByRole("button", { name: "Set secret" }).click();
  const dialog = view.getByRole("dialog", { name: "Set secret" });
  await expect(dialog).toBeVisible();
  // Nothing opens under the page title: the fields are in the dialog only.
  await expect(view.locator("nsb-select, nsb-text-field")).toHaveCount(3);
  await expect(view.locator("nsb-dialog.set nsb-select, nsb-dialog.set nsb-text-field")).toHaveCount(3);
  // Focus starts on the first field.
  const sandbox = view.getByRole("combobox", { name: "Sandbox" });
  await expect(sandbox).toBeFocused();
  await sandbox.click();
  await view.getByRole("option", { name: "web-preview" }).click();
  // A name breaking its rule says why under the field and keeps Set off.
  const name = view.getByLabel("Secret name");
  await name.pressSequentially("9");
  await expect(name).toHaveValue("9");
  await name.blur();
  await expect(view.locator("nsb-dialog.set")).toContainText("Start with a letter or _");
  const set = view.locator("nsb-dialog.set nsb-button", { hasText: "Set" });
  await expect(set).toHaveAttribute("disabled", "");
  await name.fill("API_TOKEN");
  await expect(set).not.toHaveAttribute("disabled", "");
  const value = view.getByLabel("Secret value");
  await expect(value).toHaveAttribute("type", "password");
  await value.fill("t0ken");
  // Enter in a kit field sends; the dialog closes and the list reloads.
  await value.press("Enter");
  await expect(dialog).toBeHidden();
  await expect(view.getByRole("row", { name: /API_TOKEN/ })).toContainText("web-preview");
  await expect(view).not.toContainText("t0ken");
  await expect(page.locator("nsb-app-toaster")).toContainText("API_TOKEN set in web-preview");

  await view.getByRole("button", { name: "Remove API_TOKEN from web-preview" }).click();
  await expect(view.getByRole("alertdialog", { name: "Remove API_TOKEN from web-preview?" })).toBeVisible();
});

test("set_secret_closes_on_escape_and_keeps_nothing", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await view.getByRole("button", { name: "Set secret" }).click();
  const dialog = view.getByRole("dialog", { name: "Set secret" });
  await view.getByLabel("Secret name").fill("DRAFT");
  await view.getByLabel("Secret value").fill("x");
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(view.getByRole("row", { name: /DRAFT/ })).toHaveCount(0);
  // Reopened, it starts empty.
  await view.getByRole("button", { name: "Set secret" }).click();
  await expect(dialog).toBeVisible();
  await expect(view.getByLabel("Secret name")).toHaveValue("");
  await expect(view.getByLabel("Secret value")).toHaveValue("");
  await view.locator("nsb-dialog.set").getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
});
