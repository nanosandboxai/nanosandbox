import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";
import { pressAction } from "./support/keys";

test("slash_k_lists_kill", async ({ page }) => {
  await openScreen(page, "ws");
  // The panes have attached (pty_open goes back to Attaching terminal first, as the core does).
  const claude = page.locator('nsb-pane[aria-label^="claude"]');
  await expect(claude.locator(".xterm")).toBeVisible();
  await expect(claude.locator(".ph .chip.state")).toHaveCount(0);
  await page.getByRole("button", { name: "Account and settings" }).click();
  await page.getByRole("menuitem", { name: /Command palette/ }).click();
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await expect(palette).toBeVisible();
  await palette.getByRole("textbox").fill("/k");
  const options = palette.getByRole("option");
  await expect(options.first()).toContainText("/kill [n|name] [--keep-clone]");
  await expect(options.first()).toContainText("Kill sandbox & remove panel");
  await expect(palette).toContainText("Arguments for /kill");
  await expect(palette.getByRole("option", { name: /claude · a3f9c1/ })).toContainText("panel 0 · running");
});

test("cmd_k_opens_and_a_view_jump_closes_it", async ({ page }) => {
  await openScreen(page, "ws");
  // The shell is mounted (fonts load first).
  await expect(page.getByRole("button", { name: "Launch agent", exact: true })).toBeVisible();
  await pressAction(page, "palette");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.getByRole("textbox").fill("sandb");
  await palette.getByRole("option", { name: /Sandboxes/ }).first().click();
  await expect(palette).toBeHidden();
  await expect(page.locator("nsb-sandboxes")).toBeVisible();
});

test("add_with_a_name_in_use_is_refused_and_says_so", async ({ page }) => {
  await openScreen(page, "ws");
  await expect(page.getByRole("button", { name: "Launch agent", exact: true })).toBeVisible();
  await pressAction(page, "palette");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  const field = palette.getByRole("textbox");
  await field.fill("/add claude --name claude-a3f9c1");
  await field.press("Enter");
  await expect(page.locator("nsb-app-toaster")).toContainText("A sandbox named claude-a3f9c1 already exists");
  // No second pane for that name.
  await expect(page.locator('nsb-pane[aria-label^="claude"]')).toHaveCount(1);
});
