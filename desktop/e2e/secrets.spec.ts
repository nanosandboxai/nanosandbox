import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const rows = (view: Locator) => view.locator('table[aria-label="Secrets"] > tbody > tr');
const row = (view: Locator, name: string) => rows(view).filter({ has: view.page().locator(`td.name[title="${name}"]`) });

/** The store_save calls the stub saw. */
const saves = (page: Page) => page.evaluate(() => window.__NSB_STORE_SAVES__ ?? []);

test("secrets_store_lists_entries_and_adds_one_in_a_dialog", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await expect(view.getByRole("heading", { name: "Secrets" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("3 secrets · 1 default");
  await expect(rows(view)).toHaveCount(3);
  await expect(row(view, "GITHUB_TOKEN")).toContainText("••••••••");
  await expect(row(view, "personal-openai")).toContainText("Value missing");
  await expect(row(view, "GITHUB_TOKEN").locator("td.used")).toHaveAttribute("title", "claude-a3f9c1");

  await view.getByRole("button", { name: "Add secret" }).click();
  const dialog = view.getByRole("dialog", { name: "Add secret" });
  await expect(dialog).toBeVisible();
  const name = view.getByLabel("Name", { exact: true });
  await expect(name).toBeFocused();
  // Variable follows a Name that is a variable name…
  await name.fill("ANTHROPIC_API_KEY");
  const variable = view.getByLabel("Variable", { exact: true });
  await expect(variable).toHaveValue("ANTHROPIC_API_KEY");
  // …and is empty for one that is not.
  await name.fill("work-anthropic");
  await expect(variable).toHaveValue("");
  const add = view.locator("nsb-store-dialog nsb-button", { hasText: "Add secret" });
  await expect(add).toHaveAttribute("disabled", "");
  // A character a variable name can't hold does nothing.
  await variable.pressSequentially("ANTHROPIC-API_KEY");
  await expect(variable).toHaveValue("ANTHROPICAPI_KEY");
  await variable.fill("ANTHROPIC_API_KEY");
  const value = view.getByLabel("Value", { exact: true });
  await expect(value).toHaveAttribute("type", "password");
  await value.fill("sk-ant-typed");
  await expect(add).not.toHaveAttribute("disabled", "");
  await value.press("Enter");
  await expect(dialog).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("work-anthropic added");
  await expect(row(view, "work-anthropic")).toContainText("ANTHROPIC_API_KEY");
  await expect(view).not.toContainText("sk-ant-typed");
  expect((await saves(page)).at(-1)).toEqual({ kind: "secret", input: { id: null, name: "work-anthropic", variable: "ANTHROPIC_API_KEY", value: "sk-ant-typed", default: false } });
});

test("edit_with_a_blank_value_keeps_the_secret", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await view.getByRole("button", { name: "Edit work-openai" }).click();
  const dialog = view.getByRole("dialog", { name: "Edit work-openai" });
  await expect(dialog).toBeVisible();
  const value = view.getByLabel("Value", { exact: true });
  await expect(value).toHaveValue("");
  await expect(value).toHaveAttribute("placeholder", "Unchanged");
  await view.getByLabel("Name", { exact: true }).fill("work-openai-2");
  await view.locator("nsb-store-dialog nsb-button", { hasText: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("work-openai-2 saved");
  await expect(row(view, "work-openai-2")).toContainText("••••••••");
  expect((await saves(page)).at(-1)?.input).toEqual({ id: "00000000000000a2", name: "work-openai-2", variable: "OPENAI_API_KEY", value: null, default: false });
});

test("default_switch_saves_and_a_second_default_is_refused", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await view.getByRole("switch", { name: "Default for work-openai" }).click();
  await expect(view.locator(".sub")).toHaveText("3 secrets · 2 default");
  await expect(view.getByRole("switch", { name: "Default for work-openai" })).toBeChecked();
  // personal-openai sets the same variable: refused, notified, switched back.
  const other = view.getByRole("switch", { name: "Default for personal-openai" });
  await other.click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Could not make personal-openai a default");
  await expect(other).not.toBeChecked();
  await expect(view.locator(".sub")).toHaveText("3 secrets · 2 default");
});

test("delete_in_use_confirm_names_sandboxes", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await view.getByRole("button", { name: "Delete GITHUB_TOKEN" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Delete GITHUB_TOKEN?" });
  await expect(confirm).toBeVisible();
  await expect(view.locator("nsb-dialog.confirm")).toContainText(
    "Removes GITHUB_TOKEN and its value in the encrypted secret store. claude-a3f9c1 uses it and loses it when it is recreated."
  );
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete" }).click();
  await expect(confirm).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("GITHUB_TOKEN deleted");
  await expect(rows(view)).toHaveCount(2);
});

test("add_secret_closes_on_escape_and_keeps_nothing", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await view.getByRole("button", { name: "Add secret" }).click();
  const dialog = view.getByRole("dialog", { name: "Add secret" });
  await view.getByLabel("Name", { exact: true }).fill("DRAFT");
  await view.getByLabel("Value", { exact: true }).fill("x");
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(row(view, "DRAFT")).toHaveCount(0);
  await view.getByRole("button", { name: "Add secret" }).click();
  await expect(dialog).toBeVisible();
  await expect(view.getByLabel("Name", { exact: true })).toHaveValue("");
  await expect(view.getByLabel("Value", { exact: true })).toHaveValue("");
});
