import { expect, test } from "@playwright/test";

test("submit_shows_loading_pane", async ({ page }) => {
  await page.goto("/?mock=first");
  await page.getByRole("button", { name: "＋ New agent" }).first().click();
  const sheet = page.getByRole("dialog", { name: "New agent sandbox" });
  await expect(sheet).toBeVisible();
  // The sheet starts in the most recent project and previews the /add line.
  await expect(sheet.locator(".cmdline")).toContainText("$ /add claude --model claude-opus-4 --project ~/devdone-labs/nanosandbox");
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(sheet.locator(".cmdline")).toContainText("/add codex --model gpt-5");

  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  // The new pane shows its create steps while the agent boots.
  const pane = page.locator("nsb-pane").filter({ hasText: "codex" });
  await expect(pane).toHaveCount(1);
  await expect(pane).toContainText("Cloning project");
  await expect(pane).toContainText("Booting microVM");
});

test("cmd_n_opens_and_escape_closes_the_sheet", async ({ page }) => {
  await page.goto("/?mock=first");
  // The shell is mounted (fonts load first).
  await expect(page.getByRole("button", { name: "＋ New agent" }).first()).toBeVisible();
  await page.keyboard.press("Meta+n");
  const sheet = page.getByRole("dialog", { name: "New agent sandbox" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});
