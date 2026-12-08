import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("secrets_lists_names_and_sets_one", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await expect(view.getByRole("heading", { name: "Secrets" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("4 secrets · 4 running sandboxes · in memory");
  await expect(view).toContainText("Secrets live in a running sandbox's memory and are lost when it stops.");
  await expect(view.getByRole("row", { name: /POSTGRES_PASSWORD/ })).toContainText("pg-test");

  await view.getByRole("button", { name: "＋ Set secret" }).click();
  await view.getByLabel("Sandbox").selectOption("web-preview");
  await view.getByLabel("Secret name").fill("API_TOKEN");
  const value = view.getByLabel("Secret value");
  await expect(value).toHaveAttribute("type", "password");
  await value.fill("t0ken");
  await view.getByRole("button", { name: "Set", exact: true }).click();
  await expect(view.getByRole("row", { name: /API_TOKEN/ })).toContainText("web-preview");
  await expect(view).not.toContainText("t0ken");

  await view.getByRole("button", { name: "Remove API_TOKEN from web-preview" }).click();
  await expect(view.getByRole("alertdialog", { name: "Remove API_TOKEN from web-preview?" })).toBeVisible();
});

test("settings_shows_runtime_paths_and_keymap", async ({ page }) => {
  await openScreen(page, "settings");
  const view = page.locator("nsb-settings");
  await expect(view.getByRole("heading", { name: "Settings" })).toBeVisible();
  const runtime = view.getByRole("region", { name: "Runtime" });
  await expect(runtime).toContainText("Started by the app (bundled)");
  await expect(runtime).toContainText("/Users/me/.nanosandbox/helper.sock");
  await expect(runtime.getByRole("button")).toHaveCount(0);
  await expect(view.getByRole("region", { name: "Paths" })).toContainText("/Users/me/.nanosandbox/desktop");
  await expect(view.getByRole("region", { name: "Keyboard" })).toContainText("New sandbox");
  await view.getByRole("button", { name: "Light" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
});

test("project_switcher_filters_the_workspace", async ({ page }) => {
  await openScreen(page, "ws");
  const bar = page.locator("nsb-titlebar");
  const pill = bar.locator(".proj");
  await expect(pill).toHaveText(/◇ nanosandbox · main ▾/);
  await expect(page.locator("nsb-ws-bar")).toContainText("4 panels · 1 hidden");

  await pill.click();
  const menu = bar.getByRole("menu", { name: "Projects" });
  await expect(menu.getByRole("menuitem")).toHaveText(["All projects", /^\s*nanosandbox~/, /^\s*cloud~/, /^\s*nanosandbox-shim~/, "Open folder…"]);
  await menu.getByRole("menuitem", { name: "Open folder…" }).click();
  await expect(pill).toHaveText(/◇ new-project ▾/);
  await expect(page.locator("nsb-workspace")).toContainText("No panes in new-project.");

  await pill.click();
  await bar.getByRole("menuitem", { name: "All projects" }).click();
  await expect(pill).toHaveText(/◇ All projects ▾/);
  await expect(page.locator("nsb-ws-bar")).toContainText("4 panels · 1 hidden");
});

test("workspace_drawer_uploads_with_progress", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.getByRole("button", { name: "Upload…" }).click();
  await expect(page.locator("nsb-workspace .out")).toContainText("Uploaded 4.0 KB into claude-a3f9c1:/home/developer/.uploads");
});
