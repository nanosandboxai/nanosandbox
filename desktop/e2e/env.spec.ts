import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** Open the Environment page from the rail. */
async function openEnv(page: Page): Promise<Locator> {
  await openScreen(page, "sb");
  await page.locator("nsb-rail").getByRole("button", { name: "Environment" }).click();
  const view = page.locator("nsb-environment");
  await expect(view.getByRole("heading", { name: "Environment" })).toBeVisible();
  return view;
}

const rows = (view: Locator) => view.locator('table[aria-label="Variables"] > tbody > tr');
const row = (view: Locator, name: string) => rows(view).filter({ has: view.page().locator(`td.name[title="${name}"]`) });

test("environment_store_adds_edits_and_deletes", async ({ page }) => {
  const view = await openEnv(page);
  await expect(rows(view)).toHaveCount(3);
  await expect(view.locator(".sub")).toHaveText("3 variables · 2 default");
  await expect(row(view, "staging-api")).toContainText("API_URL");
  await expect(row(view, "staging-api")).toContainText("https://staging.internal");
  await expect(view.locator("th", { hasText: "Type" })).toHaveCount(0);

  // Add: a reserved Variable says why under the field and keeps Add off.
  await view.getByRole("button", { name: "Add variable" }).click();
  const dialog = view.getByRole("dialog", { name: "Add variable" });
  await expect(dialog).toBeVisible();
  await view.getByLabel("Name", { exact: true }).fill("PATH");
  const variable = view.getByLabel("Variable", { exact: true });
  // A Name that can't be a variable (reserved) is not copied.
  await expect(variable).toHaveValue("");
  await variable.fill("PATH");
  await variable.blur();
  await expect(view.locator("nsb-store-dialog")).toContainText("PATH is reserved for the sandbox or the runtime");
  const add = view.locator("nsb-store-dialog nsb-button", { hasText: "Add variable" });
  await expect(add).toHaveAttribute("disabled", "");
  await view.getByLabel("Name", { exact: true }).fill("LOG_LEVEL");
  // Variable was typed in: it no longer follows the Name.
  await expect(variable).toHaveValue("PATH");
  await variable.fill("LOG_LEVEL");
  const value = view.getByLabel("Value", { exact: true });
  await expect(value).toHaveAttribute("type", "text");
  await value.fill("debug");
  await view.getByRole("switch", { name: "Default for all sandboxes" }).click();
  await add.click();
  await expect(dialog).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("LOG_LEVEL added");
  await expect(rows(view)).toHaveCount(4);
  await expect(view.locator(".sub")).toHaveText("4 variables · 3 default");

  // Edit a plain value (pre-filled).
  await view.getByRole("button", { name: "Edit NODE_ENV" }).click();
  await expect(view.getByRole("dialog", { name: "Edit NODE_ENV" })).toBeVisible();
  await expect(value).toHaveValue("development");
  await value.fill("production");
  await view.locator("nsb-store-dialog nsb-button", { hasText: "Save" }).click();
  await expect(row(view, "NODE_ENV")).toContainText("production");

  // Delete asks first, in the kit's danger dialog.
  await view.getByRole("button", { name: "Delete staging-api" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Delete staging-api?" });
  await expect(confirm).toBeVisible();
  await expect(view.locator("nsb-dialog.confirm")).toContainText("Removes staging-api.");
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete" }).click();
  await expect(confirm).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("staging-api deleted");
  await expect(row(view, "staging-api")).toHaveCount(0);
});

test("import_routes_secret_names_to_secrets", async ({ page }) => {
  const view = await openEnv(page);
  await view.getByRole("button", { name: "Import .env file" }).click();
  const preview = page.locator("nsb-dialog.import");
  await expect(preview).toHaveJSProperty("open", true);
  await expect(preview).toContainText("/Users/me/devdone-labs/nanosandbox/.env");
  const lines = preview.locator('table[aria-label="Variables to import"] > tbody > tr');
  await expect(lines).toHaveCount(3);
  await expect(preview).toContainText("Line 3: no = sign");
  // OPENAI_API_KEY looks secret: offered for Secrets, its value never shown.
  await expect(preview.getByRole("checkbox", { name: "Add OPENAI_API_KEY to Secrets" })).toBeChecked();
  await expect(lines.filter({ hasText: "OPENAI_API_KEY" })).toContainText("••••••••");
  // NODE_ENV exists in Environment: kept unless Replace is chosen.
  await expect(preview.getByRole("checkbox", { name: "Add NODE_ENV to Secrets" })).not.toBeChecked();
  await expect(preview.getByRole("radio", { name: "Keep" })).toBeChecked();
  await preview.getByRole("radio", { name: "Replace" }).click();
  await preview.locator("nsb-button", { hasText: "Save 3 variables" }).click();
  await expect(preview).toHaveJSProperty("open", false);
  await expect(page.locator("nsb-app-toaster")).toContainText("Imported 1 secret to Secrets and 2 variables to Environment");
  await expect(rows(view)).toHaveCount(4);
  await expect(row(view, "NODE_ENV")).toContainText("production");
  await expect(row(view, "OPENAI_API_KEY")).toHaveCount(0);
  // The secret went to the Secrets page, not a default.
  await page.locator("nsb-rail").getByRole("button", { name: "Secrets" }).click();
  const secrets = page.locator("nsb-secrets");
  await expect(secrets.locator('table[aria-label="Secrets"] td.name[title="OPENAI_API_KEY"]')).toHaveCount(1);
  await expect(secrets.locator(".sub")).toHaveText("4 secrets · 1 default");
});

test("environment_page_bulk_deletes_after_one_confirm", async ({ page }) => {
  const view = await openEnv(page);
  await view.getByRole("checkbox", { name: "Select NODE_ENV" }).click();
  await view.getByRole("checkbox", { name: "Select HTTP_PROXY" }).click();
  const bar = view.getByRole("group", { name: "Selection" });
  await expect(bar).toContainText("2 selected");
  await bar.getByRole("button", { name: "Delete" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Delete 2 variables?" });
  await expect(confirm).toBeVisible();
  await expect(view.locator("nsb-dialog.confirm")).toContainText("claude-a3f9c1 uses them and loses them when it is recreated.");
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("2 variables removed");
  await expect(rows(view)).toHaveCount(1);
  await expect(bar).toHaveCount(0);
});

// Parity captures of the Environment page (NSB_PARITY=1; sketch 5e).
test("parity_env_app", async ({ page }) => {
  test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");
  await openScreen(page, "env");
  await expect(rows(page.locator("nsb-environment"))).toHaveCount(3);
  await page.waitForTimeout(600);
  await page.screenshot({ path: "design/parity/env-app.png" });
});

// The panel's Env sheet is the sandbox picker: a tick is saved at once and
// marked "applies when you recreate", the Env count follows, and Apply and
// recreate asks first.
test("panel_env_sheet_picks_an_entry_and_applies_on_recreate", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await expect(drawer.locator(".counts")).toContainText("Env 3");
  await drawer.locator(".counts").getByRole("button", { name: /^Env/ }).click();
  await expect(page.getByRole("dialog", { name: "Environment" })).toBeVisible();
  const env = drawer.locator("nsb-panel-env");
  const picker = env.locator("nsb-entry-picker");
  await expect(picker.getByRole("checkbox", { name: /^Use GITHUB_TOKEN / })).toBeChecked();
  await expect(env.locator(".pending")).toHaveCount(0);
  await picker.getByRole("checkbox", { name: /^Use staging-api / }).click();
  await expect(env.locator(".pending")).toContainText("Saved. Applies when you recreate the sandbox.");
  await expect(drawer.locator(".counts")).toContainText("Env 4");
  // No "saved" notification for an instant save.
  await expect(page.locator("nsb-toaster nsb-toast")).toHaveCount(0);
  // Picking the other key for a variable replaces the default here.
  await picker.getByRole("button", { name: "New secret" }).click();
  const dialog = picker.locator("nsb-store-dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("ci-github");
  await dialog.getByLabel("Variable", { exact: true }).fill("GITHUB_TOKEN");
  await dialog.getByLabel("Value", { exact: true }).fill("ghp-typed");
  await dialog.locator("nsb-button", { hasText: "Add secret" }).click();
  await expect(picker.getByRole("checkbox", { name: /^Use ci-github / })).toBeChecked();
  await expect(picker.getByRole("checkbox", { name: /^Use GITHUB_TOKEN / })).not.toBeChecked();
  await expect(picker.locator(".hint")).toHaveText("Replaces GITHUB_TOKEN for this sandbox");
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("ci-github added");
  await expect(page.locator("nsb-ws-drawer")).not.toContainText("ghp-typed");
  // Apply and recreate asks first.
  await env.locator(".pending").getByRole("button", { name: "Apply and recreate" }).click();
  const confirm = env.locator("nsb-dialog.recreate");
  await expect(page.getByRole("dialog", { name: "Apply and recreate?" })).toBeVisible();
  await confirm.locator("nsb-button", { hasText: "Apply and recreate" }).click();
  await expect(page.locator("nsb-toaster nsb-toast").filter({ hasText: "Recreating claude-a3f9c1 with its variables" })).toBeVisible();
});
