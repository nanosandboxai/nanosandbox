import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("submit_shows_loading_pane", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  // The sheet starts in the most recent project and previews the /add line.
  // `~` is expanded: the shared parser needs an absolute --project.
  await expect(sheet.locator(".cmdline")).toContainText("$ /add claude --model claude-opus-4 --project /Users/me/devdone-labs/nanosandbox");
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

test("a_value_with_spaces_shows_a_note_instead_of_a_broken_line", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await sheet.getByLabel("Branch").fill("my branch");
  await sheet.getByLabel("Branch").press("Tab");
  const note = sheet.getByRole("note");
  await expect(note).toContainText("Can't be expressed as a single /add line: branch contains spaces");
  await expect(note.getByRole("button", { name: /copy/ })).toBeDisabled();
  await expect(sheet.locator("code")).toHaveCount(0);
});

test("cmd_n_opens_and_escape_closes_the_sheet", async ({ page }) => {
  await openScreen(page, "first");
  // The shell is mounted (fonts load first).
  await expect(page.getByRole("button", { name: "New sandbox", exact: true })).toBeVisible();
  await page.keyboard.press("Meta+n");
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});
