import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** Open Settings on `section` (the page remembers the last one per viewer). */
async function openSettings(page: Page, section: string): Promise<ReturnType<Page["locator"]>> {
  await page.addInitScript((s: string) => window.localStorage.setItem("nsb.settings.section", s), section);
  await openScreen(page, "settings");
  const view = page.locator("nsb-settings");
  await expect(view.getByRole("navigation", { name: "Settings sections" })).toBeVisible();
  return view;
}

test("settings_navigates_and_finds_a_setting", async ({ page }) => {
  const view = await openSettings(page, "defaults");
  await expect(view.getByRole("heading", { name: "Sandbox defaults" })).toBeVisible();
  await view.getByRole("button", { name: /Runtime & storage/ }).click();
  const runtime = view.getByRole("region", { name: "Runtime" });
  await expect(runtime).toContainText("Started by the app (bundled)");
  await expect(runtime).toContainText("/Users/me/.nanosandbox/helper.sock");
  await expect(runtime.getByRole("button")).toHaveCount(0);
  await expect(view.getByRole("region", { name: "Data location" })).toContainText("/Users/me/.nanosandbox/desktop");

  await view.getByRole("searchbox", { name: "Find a setting" }).fill("shortcut");
  await expect(view.getByRole("heading", { name: "Terminal & appearance" })).toBeVisible();
  await expect(view.locator("mark").first()).toHaveText("shortcut");
  await expect(view.getByRole("navigation").getByRole("button")).toHaveCount(1);
  await expect(view.getByRole("region", { name: "Keyboard shortcuts" })).toContainText("New sandbox");
  await view.getByRole("button", { name: "Light" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
});

test("sandbox_defaults_prefill_new_sandbox", async ({ page }) => {
  const view = await openSettings(page, "defaults");
  await view.getByLabel("Default agent").selectOption("codex");
  await expect(view.getByRole("status").filter({ hasText: "Saved: default agent" })).toBeVisible();
  await view.getByLabel("Codex").selectOption("gpt-5.4-mini");
  await view.getByLabel("Timeout").fill("900");
  await view.getByLabel("Timeout").press("Tab");
  await view.getByRole("radio", { name: "Ask" }).click();
  await expect(view.getByRole("status").filter({ hasText: "Saved: project" })).toBeVisible();

  await page.getByRole("button", { name: "＋ New sandbox" }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  // "Ask": the title bar's project is still used when one is selected.
  await expect(sheet.locator(".cmdline")).toContainText("$ /add codex --model gpt-5.4-mini --project /Users/me/devdone-labs/nanosandbox --timeout 900");
  // Overriding in the sheet leaves the saved defaults alone.
  await sheet.getByRole("radio", { name: /Claude Code/ }).click();
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "＋ New sandbox" }).first().click();
  await expect(sheet.locator(".cmdline")).toContainText("/add codex --model gpt-5.4-mini");
});

test("provider_keys_never_show_a_value", async ({ page }) => {
  const view = await openSettings(page, "keys");
  const keys = view.getByRole("region", { name: "Keys" });
  await expect(keys.locator("tbody tr")).toHaveCount(4);
  await expect(keys.locator("tbody tr").first()).toContainText("ANTHROPIC_API_KEY");
  await expect(keys.locator("tbody tr").first()).toContainText("Keychain");
  await view.getByRole("button", { name: "Set… GEMINI_API_KEY" }).click();
  const field = view.getByLabel("Value for GEMINI_API_KEY");
  await expect(field).toHaveAttribute("type", "password");
  await field.fill("sk-typed-value");
  await field.press("Enter");
  await expect(view.getByRole("status")).toHaveText("GEMINI_API_KEY saved to the macOS Keychain");
  await expect(view).not.toContainText("sk-typed-value");
  await expect(view.getByRole("region", { name: "Environment" })).toContainText("sandbox env-file → app env → login shell → Keychain");
  await expect(view.getByRole("switch", { name: "Import from login shell" })).toHaveAttribute("aria-checked", "true");
});

test("runtime_storage_shows_usage_and_previews_cleanup", async ({ page }) => {
  const view = await openSettings(page, "storage");
  const usage = view.getByRole("region", { name: "Disk usage" });
  await expect(usage.locator(".total")).toHaveText("10.5 GB");
  await expect(usage.locator(".legend")).toContainText("Images 4.2 GB");
  await expect(usage).toContainText("200.0 GB free on this disk");
  await view.getByRole("button", { name: "Preview cleanup" }).click();
  await expect(view.getByRole("region", { name: "Cleanup" })).toContainText("gc dry run");
  await view.getByRole("button", { name: "Clean up…" }).click();
  await expect(view.getByRole("alertdialog")).toBeVisible();
  await view.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();
  await expect(view.getByRole("alertdialog")).toBeHidden();
});

test("terminal_settings_save_and_persist", async ({ page }) => {
  const view = await openSettings(page, "terminal");
  await view.getByRole("group", { name: "Cursor style" }).getByRole("button", { name: "Bar" }).click();
  await expect(view.getByRole("group", { name: "Cursor style" }).getByRole("button", { name: "Bar" })).toHaveAttribute("aria-pressed", "true");
  await view.getByLabel("Font size").fill("16");
  await view.getByLabel("Font size").dispatchEvent("change");
  await expect(view.locator('[data-setting="Font size"]')).toContainText("16 px");
  await view.getByRole("group", { name: "Default workspace layout" }).getByRole("button", { name: "Grid" }).click();
  await expect(view.getByRole("group", { name: "Default workspace layout" }).getByRole("button", { name: "Grid" })).toHaveAttribute("aria-pressed", "true");
});

// Parity captures for desktop/design/parity (NSB_PARITY=1 npx playwright test e2e/settings.spec.ts).
for (const section of ["keys", "defaults", "storage", "terminal", "about"]) {
  test(`parity_settings_${section}`, async ({ page }) => {
    test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");
    await openSettings(page, section);
    await page.waitForTimeout(600);
    await page.screenshot({ path: `design/parity/settings-${section}-app.png` });
  });
}
