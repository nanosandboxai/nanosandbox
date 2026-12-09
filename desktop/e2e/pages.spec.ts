import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("secrets_lists_names_and_sets_one", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  await expect(view.getByRole("heading", { name: "Secrets" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("4 secrets · 4 running sandboxes · in memory");
  await expect(view).toContainText("Secrets live in a running sandbox's memory and are lost when it stops.");
  await expect(view.getByRole("row", { name: /POSTGRES_PASSWORD/ })).toContainText("pg-test");

  await view.getByRole("button", { name: "Set secret" }).click();
  await view.getByRole("combobox", { name: "Sandbox" }).click();
  await view.getByRole("option", { name: "web-preview" }).click();
  await view.getByLabel("Secret name").fill("API_TOKEN");
  const value = view.getByLabel("Secret value");
  await expect(value).toHaveAttribute("type", "password");
  await value.fill("t0ken");
  // Enter in a kit field sends the form, as it did with the native inputs.
  await value.press("Enter");
  await expect(view.getByRole("row", { name: /API_TOKEN/ })).toContainText("web-preview");
  await expect(view).not.toContainText("t0ken");

  await view.getByRole("button", { name: "Remove API_TOKEN from web-preview" }).click();
  await expect(view.getByRole("alertdialog", { name: "Remove API_TOKEN from web-preview?" })).toBeVisible();
});

test("project_switcher_filters_the_workspace", async ({ page }) => {
  await openScreen(page, "ws");
  const bar = page.locator("nsb-titlebar");
  const pill = bar.locator(".proj");
  await expect(pill).toHaveText(/nanosandbox\s*⎇ main/);
  await expect(page.locator("nsb-ws-bar")).toContainText("4 panels · 1 hidden");

  await pill.click();
  const menu = bar.getByRole("menu", { name: "Projects" });
  await expect(menu.getByRole("menuitem")).toHaveText([
    /All projects\s*6 sandboxes/,
    /nanosandbox\s*⎇ main · 4/,
    /cloud\s*⎇ dev/,
    /nanosandbox-shim\s*—/,
    /Open folder\s*⌘O/
  ]);
  await menu.getByRole("menuitem", { name: /Open folder/ }).click();
  await expect(pill).toHaveText(/^\s*new-project\s*$/);
  await expect(page.locator("nsb-workspace")).toContainText("No panes in new-project.");

  await pill.click();
  await bar.getByRole("menuitem", { name: /All projects/ }).click();
  await expect(pill).toHaveText(/^\s*All projects\s*$/);
  await expect(page.locator("nsb-ws-bar")).toContainText("4 panels · 1 hidden");
});

test("workspace_drawer_uploads_with_progress", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.getByRole("button", { name: "Upload", exact: true }).click();
  await expect(page.locator("nsb-app-toaster nsb-toast")).toContainText("Uploaded 4.0 KB into claude-a3f9c1:/home/developer/.uploads");
});
