import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("slash_k_lists_kill", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: /Search sandboxes, files, \/commands/ }).click();
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await expect(palette).toBeVisible();
  await palette.getByRole("textbox").fill("/k");
  const options = palette.getByRole("option");
  await expect(options.first()).toContainText("/kill [n|name]");
  await expect(options.first()).toContainText("Kill sandbox & remove panel");
  await expect(palette).toContainText("Arguments for /kill");
  await expect(palette.getByRole("option", { name: /claude · a3f9c1/ })).toContainText("panel 0 · running");
});

test("cmd_k_opens_and_a_view_jump_closes_it", async ({ page }) => {
  await openScreen(page, "ws");
  // The shell is mounted (fonts load first).
  await expect(page.getByRole("button", { name: "New sandbox", exact: true })).toBeVisible();
  await page.keyboard.press("Meta+k");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.getByRole("textbox").fill("sandb");
  await palette.getByRole("option", { name: /Sandboxes/ }).first().click();
  await expect(palette).toBeHidden();
  await expect(page.locator("nsb-sandboxes")).toBeVisible();
});
