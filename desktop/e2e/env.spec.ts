import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** Open Settings → Environment. */
async function openEnv(page: Page): Promise<ReturnType<Page["locator"]>> {
  await page.addInitScript(() => window.localStorage.setItem("nsb.settings.section", "env"));
  await openScreen(page, "settings");
  const view = page.locator("nsb-settings");
  await expect(view.getByRole("heading", { name: "Environment" })).toBeVisible();
  return view;
}

test("add_an_app_wide_variable_and_never_see_a_secret", async ({ page }) => {
  const view = await openEnv(page);
  const vars = view.getByRole("region", { name: "Variables" });
  await expect(vars.locator('table[aria-label="Variables"] tbody tr')).toHaveCount(3);
  // A secret shows a lock and a mask, never its value.
  await expect(vars.locator('table[aria-label="Variables"] > tbody > tr').first()).toContainText("GITHUB_TOKEN");
  await expect(vars.locator('table[aria-label="Variables"] > tbody > tr').first()).toContainText("••••••••");
  await expect(view.getByRole("region", { name: "Where values come from" })).toContainText("app-wide → provider keys (app env → login shell → secret store) → sandbox env file → sandbox variables → --use-env");
  await expect(view.getByRole("switch", { name: "Import from login shell" })).toHaveAttribute("aria-checked", "true");

  await vars.getByRole("button", { name: "Add variable" }).click();
  const form = page.locator("nsb-dialog.var-form");
  await expect(form).toHaveJSProperty("open", true);
  await form.locator("nsb-text-field.name input").fill("PATH");
  await expect(form).toContainText("PATH is reserved for the sandbox or the runtime");
  await form.locator("nsb-text-field.name input").fill("API_TOKEN");
  await form.getByRole("switch", { name: "Secret" }).click();
  const value = form.getByRole("textbox", { name: "Value for the new variable" });
  await expect(value).toHaveAttribute("type", "password");
  await value.fill("tok-typed-secret");
  await form.locator("nsb-button", { hasText: "Add variable" }).click();
  await expect(form).toHaveJSProperty("open", false);
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("API_TOKEN added; its value is in the encrypted secret store");
  await expect(vars.locator('table[aria-label="Variables"] > tbody > tr')).toHaveCount(4);
  await expect(view).not.toContainText("tok-typed-secret");
});

test("import_a_dotenv_file_with_a_preview", async ({ page }) => {
  const view = await openEnv(page);
  const vars = view.getByRole("region", { name: "Variables" });
  await vars.getByRole("button", { name: "Import .env file" }).click();
  const preview = page.locator("nsb-dialog.import");
  await expect(preview).toHaveJSProperty("open", true);
  await expect(preview).toContainText("/Users/me/devdone-labs/nanosandbox/.env");
  await expect(preview.locator('table[aria-label="Variables to import"] > tbody > tr')).toHaveCount(3);
  await expect(preview).toContainText("Line 3: no = sign");
  // NODE_ENV exists: kept unless Replace is chosen.
  await expect(preview.getByRole("radio", { name: "Keep" })).toBeChecked();
  await preview.getByRole("radio", { name: "Replace" }).click();
  await preview.locator("nsb-button", { hasText: "Save 3 variables" }).click();
  await expect(preview).toHaveJSProperty("open", false);
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("Imported 3 variables");
  await expect(vars.locator('table[aria-label="Variables"] > tbody > tr')).toHaveCount(5);
  await expect(vars.locator('table[aria-label="Variables"] > tbody > tr').filter({ hasText: "NODE_ENV" })).toContainText("production");
  await expect(vars.locator('table[aria-label="Variables"] > tbody > tr').filter({ hasText: "OPENAI_API_KEY" })).toContainText("••••••••");
});

test("create_a_sandbox_with_its_own_variable_and_see_it_listed", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const env = sheet.locator("nsb-env-editor");
  // The app-wide variables are inherited (collapsed).
  await env.getByRole("button", { name: "Inherited (3)" }).click();
  await expect(env.locator('table[aria-label="Inherited variables"] tbody tr')).toHaveCount(3);
  await env.getByRole("button", { name: "Add variable" }).click();
  const form = page.locator("nsb-dialog.var-form");
  await form.locator("nsb-text-field.name input").fill("FEATURE_FLAG");
  await form.getByRole("textbox", { name: "Value for the new variable" }).fill("on");
  await form.locator("nsb-button", { hasText: "Add variable" }).click();
  await expect(form).toHaveJSProperty("open", false);
  await expect(sheet).toBeVisible();
  await expect(env.locator('table[aria-label="Variables"] tbody tr')).toContainText("FEATURE_FLAG");
  await env.getByRole("button", { name: "Load .env file" }).click();
  await expect(env).toContainText("/Users/me/devdone-labs/nanosandbox/.env");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  const pane = page.locator("nsb-pane").filter({ hasText: "claude" });
  await expect(pane).toHaveCount(1);
  // The Workspace panel's Env sheet lists the new sandbox's own variables.
  await page.locator("nsb-ws-drawer").getByRole("toolbar", { name: "Sandbox actions" }).getByRole("button", { name: "Env", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Environment" })).toBeVisible();
  await expect(page.locator('nsb-ws-drawer nsb-env-editor table[aria-label="Variables"] tbody tr')).toContainText("FEATURE_FLAG");
});

// The panel's Env sheet: add a variable to the sandbox, see it listed and
// counted, with "applies when you recreate" and Apply and recreate.
test("panel_env_sheet_adds_a_sandbox_variable", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await expect(drawer.locator(".counts")).toContainText("Env 4");
  await drawer.locator(".counts").getByRole("button", { name: /^Env/ }).click();
  const sheet = page.getByRole("dialog", { name: "Environment" });
  await expect(sheet).toBeVisible();
  const env = drawer.locator("nsb-env-editor");
  await expect(env.locator('table[aria-label="Variables"] tbody tr')).toHaveCount(1);
  await env.getByRole("button", { name: "Add variable" }).click();
  const form = page.locator("nsb-dialog.var-form");
  await form.locator("nsb-text-field.name input").fill("API_URL");
  await form.getByRole("textbox", { name: "Value for the new variable" }).fill("http://localhost:8080");
  await form.locator("nsb-button", { hasText: "Add variable" }).click();
  await expect(form).toHaveJSProperty("open", false);
  await expect(env.locator('table[aria-label="Variables"] tbody tr')).toHaveCount(2);
  await expect(env.locator('table[aria-label="Variables"]')).toContainText("API_URL");
  await expect(env).toContainText("Saved. Applies when you recreate the sandbox.");
  await expect(env.getByRole("button", { name: "Apply and recreate" })).toBeVisible();
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("API_URL added");
  await expect(drawer.locator(".counts")).toContainText("Env 5");
});

// Parity capture of the sheet's Environment section (NSB_PARITY=1).
test("parity_new_env", async ({ page }) => {
  test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const env = sheet.locator("nsb-env-editor");
  await env.getByRole("button", { name: "Add variable" }).click();
  const form = page.locator("nsb-dialog.var-form");
  await form.locator("nsb-text-field.name input").fill("FEATURE_FLAG");
  await form.getByRole("textbox", { name: "Value for the new variable" }).fill("on");
  await form.locator("nsb-button", { hasText: "Add variable" }).click();
  await expect(form).toHaveJSProperty("open", false);
  await page.waitForTimeout(600);
  await page.screenshot({ path: "design/parity/new-env-app.png" });
});
