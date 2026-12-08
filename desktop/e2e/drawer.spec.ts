import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("drawer_tabs_show_logs_files_snapshots_and_env", async ({ page }) => {
  await openScreen(page, "sb");
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("heading", { name: "claude-a3f9c1" })).toBeVisible();
  // Overview: Recent logs are real lines (the runtime's last four).
  await expect(drawer.locator(".logs")).toContainText("metrics cpu=12% mem=812M");

  await drawer.getByRole("tab", { name: "Logs" }).click();
  await expect(drawer.getByRole("log")).toContainText("state starting → running");
  await expect(drawer).toContainText("Following · 12 lines");

  await drawer.getByRole("tab", { name: "Files" }).click();
  await drawer.getByRole("row", { name: /workspace\// }).click();
  await drawer.getByRole("row", { name: /README\.md/ }).click();
  await expect(drawer.locator(".logs.preview")).toContainText("# Nanosandbox");

  await drawer.getByRole("tab", { name: "Snapshots" }).click();
  await expect(drawer).toContainText("a3f9c1-20261…");

  await drawer.getByRole("tab", { name: "Env" }).click();
  await expect(drawer).toContainText("GITHUB_TOKEN");
  await expect(drawer.getByLabel("Secret value")).toHaveAttribute("type", "password");
});

test("kill_asks_for_confirmation", async ({ page }) => {
  await openScreen(page, "sb");
  const drawer = page.locator("nsb-sandbox-drawer");
  await drawer.getByRole("button", { name: "Kill", exact: true }).click();
  await expect(page.getByRole("alertdialog", { name: "Kill claude-a3f9c1?" })).toBeVisible();
});

test("volumes_lists_and_confirms_remove", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await expect(view.getByRole("heading", { name: "Volumes" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("3 · 2.1 GB");
  await expect(view.getByRole("row", { name: /pg-data/ })).toContainText("1.8 GB / 10 GB");
  await view.getByRole("button", { name: "Remove scratch" }).click();
  await expect(view.getByRole("alertdialog", { name: "Remove volume scratch?" })).toBeVisible();
});
