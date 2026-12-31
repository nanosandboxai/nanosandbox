import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("import_sheet_previews_and_applies", async ({ page }) => {
  await openScreen(page, "sb");
  // The Sandboxes page has no Import button: it is in the toolbar's New sandbox menu.
  await expect(page.locator("nsb-sandboxes").getByRole("button", { name: "Import sandbox.yml" })).toHaveCount(0);
  await page.getByRole("button", { name: "More ways to create a sandbox" }).click();
  await page.getByRole("menuitem", { name: "Import sandbox.yml" }).click();
  const sheet = page.getByRole("dialog", { name: "Import sandbox.yml" });
  await expect(sheet).toBeVisible();
  await expect(sheet).toContainText("examples/sandboxes/sandbox.yml · 4 sandboxes");
  // Key names only, conflicts with existing sandboxes, and what Apply does.
  await expect(sheet).toContainText("ANTHROPIC_API_KEY");
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("skip · unchanged");
  await expect(sheet.locator(".entry").filter({ hasText: "pg-test" })).toContainText("recreate");
  // pg-test (a recreate) is not pre-selected, so no single CLI line matches yet.
  await expect(sheet.locator(".cmdline")).toContainText("No single nanosb apply line");
  await sheet.getByLabel("Apply pg-test").check();
  await expect(sheet.locator(".cmdline")).toContainText("$ nanosb apply -f /Users/me/devdone-labs/nanosandbox/examples/sandboxes/sandbox.yml");

  // --force turns the unchanged entry into a recreate.
  await sheet.getByRole("checkbox", { name: /Recreate unchanged sandboxes too/ }).check();
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("recreate — stops the running sandbox");
  // …which is unticked until the user ticks it.
  await expect(sheet.getByLabel("Apply web-preview")).not.toBeChecked();
  await sheet.getByLabel("Apply web-preview").check();
  await expect(sheet.locator(".cmdline")).toContainText("--force");
  await sheet.getByRole("checkbox", { name: /Recreate unchanged sandboxes too/ }).uncheck();
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("skip · unchanged");

  // A recreate stops the running sandbox: it is never pre-selected.
  await expect(sheet.locator(".entry").filter({ hasText: "pg-test" })).toContainText("recreate — stops the running sandbox");
  await sheet.getByLabel("Apply pg-test").uncheck();
  await expect(sheet.getByRole("button", { name: "Apply 3 sandboxes" })).toBeVisible();
  await sheet.getByLabel("Apply pg-test").check();
  await sheet.getByRole("button", { name: "Apply 4 sandboxes" }).click();
  await expect(sheet.getByRole("button", { name: "Done" })).toBeVisible();
  await expect(sheet.locator(".entry").filter({ hasText: "claude-fullstack" })).toContainText("created");
  await expect(sheet.locator(".entry").filter({ hasText: "web-preview" })).toContainText("skipped · unchanged");
  await expect(sheet.locator(".entry").filter({ hasText: "pg-test" })).toContainText("sandbox failed to start");
  await expect(sheet).toContainText("2 created · 1 skipped · 1 failed");
  // A sandbox.yml skill in no catalog never fails the import: its row and one notification name it.
  await expect(sheet.locator(".entry").filter({ hasText: "claude-fullstack" }).locator(".warn")).toHaveText("Skills not added: Unknown skill: web-research");

  // The notification comes when the sheet closes, so nothing covers Done.
  await expect(page.locator("nsb-toaster nsb-toast")).toHaveCount(0);
  await sheet.getByRole("button", { name: "Done" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.locator("nsb-toaster nsb-toast").filter({ hasText: "1 skill was not added" })).toContainText("claude-fullstack: Unknown skill: web-research");
  // The created sandboxes have Workspace panes; the failed one has none.
  await page.getByRole("button", { name: /Workspace/ }).first().click();
  // The pane is labelled with the id after the agent prefix (`claude-fullstack` → `fullstack`).
  await expect(page.locator('nsb-pane[aria-label*="fullstack"]')).toHaveCount(1);
  await expect(page.locator('nsb-pane[aria-label*="net-mounts"]')).toHaveCount(1);
  await expect(page.locator('nsb-pane[aria-label*="pg-test"]')).toHaveCount(0);
});

test("palette_opens_the_import_sheet", async ({ page }) => {
  await openScreen(page, "sb");
  await page.getByRole("button", { name: "Account and settings" }).click();
  await page.getByRole("menuitem", { name: /Command palette/ }).click();
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.getByRole("textbox").fill("import");
  await palette.getByRole("option", { name: /Import sandbox\.yml/ }).click();
  await expect(palette).toBeHidden();
  const sheet = page.getByRole("dialog", { name: "Import sandbox.yml" });
  await expect(sheet).toBeVisible();
  await expect(sheet).toContainText("examples/sandboxes/sandbox.yml · 4 sandboxes");
});

test("escape_closes_the_import_sheet", async ({ page }) => {
  await openScreen(page, "import");
  const sheet = page.getByRole("dialog", { name: "Import sandbox.yml" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});
