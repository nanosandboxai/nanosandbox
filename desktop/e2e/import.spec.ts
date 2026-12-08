import { expect, test } from "@playwright/test";

test("import_sheet_previews_and_applies", async ({ page }) => {
  await page.goto("/?mock=sb");
  await page.getByRole("button", { name: "Import sandbox.yml" }).click();
  const sheet = page.getByRole("dialog", { name: "Import sandbox.yml" });
  await expect(sheet).toBeVisible();
  await expect(sheet).toContainText("examples/sandboxes/sandbox.yml · 4 sandboxes");
  // Key names only, conflicts with existing sandboxes, and what Apply does.
  await expect(sheet).toContainText("ANTHROPIC_API_KEY");
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("skip · unchanged");
  await expect(sheet.locator(".entry").filter({ hasText: "pg-test" })).toContainText("recreate");
  await expect(sheet.locator(".cmdline")).toContainText("$ nanosb apply -f /Users/me/devdone-labs/nanosandbox/examples/sandboxes/sandbox.yml");

  // --force turns the unchanged entry into a recreate.
  await sheet.getByLabel(/Recreate unchanged sandboxes too/).check();
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("recreate");
  await expect(sheet.locator(".cmdline")).toContainText("--force");
  await sheet.getByLabel(/Recreate unchanged sandboxes too/).uncheck();
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("skip · unchanged");

  await sheet.getByRole("button", { name: "Apply 4 sandboxes" }).click();
  await expect(sheet.getByRole("button", { name: "Done" })).toBeVisible();
  await expect(sheet.locator(".entry").filter({ hasText: "claude-fullstack" })).toContainText("✓ created");
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("✓ skipped · unchanged");
  await expect(sheet.locator(".entry").filter({ hasText: "pg-test" })).toContainText("sandbox failed to start");
  await expect(sheet).toContainText("2 created · 1 skipped · 1 failed");

  await sheet.getByRole("button", { name: "Done" }).click();
  await expect(sheet).toBeHidden();
  // The created sandboxes have Workspace panes; the failed one has none.
  await page.getByRole("button", { name: /Workspace/ }).first().click();
  // The pane header shows the id after the agent prefix (`claude-fullstack` → `fullstack`).
  await expect(page.locator("nsb-pane").filter({ hasText: "fullstack" })).toHaveCount(1);
  await expect(page.locator("nsb-pane").filter({ hasText: "net-mounts" })).toHaveCount(1);
  await expect(page.locator("nsb-pane").filter({ hasText: "pg-test" })).toHaveCount(0);
});

test("escape_closes_the_import_sheet", async ({ page }) => {
  await page.goto("/?mock=import");
  const sheet = page.getByRole("dialog", { name: "Import sandbox.yml" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});
