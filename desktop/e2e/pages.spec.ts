import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";
import { hintOf, literally } from "./support/keys";

test("project_switcher_filters_the_workspace", async ({ page }) => {
  await openScreen(page, "ws");
  const bar = page.locator("nsb-titlebar");
  const pill = bar.locator(".proj");
  await expect(pill).toHaveText(/nanosandbox\s*⎇ main/);
  await expect(page.locator("nsb-ws-bar")).toContainText("Show hidden (1)");

  await pill.click();
  const menu = bar.getByRole("menu", { name: "Projects" });
  await expect(menu.getByRole("menuitem")).toHaveText([
    /All projects\s*6 sandboxes/,
    /nanosandbox\s*⎇ main · 4/,
    /cloud\s*⎇ dev/,
    /nanosandbox-shim\s*—/,
    new RegExp(`Open folder\\s*${literally(await hintOf(page, "O"))}`)
  ]);
  await menu.getByRole("menuitem", { name: /Open folder/ }).click();
  await expect(pill).toHaveText(/^\s*new-project\s*$/);
  await expect(page.locator("nsb-workspace")).toContainText("No panes in new-project.");

  await pill.click();
  await bar.getByRole("menuitem", { name: /All projects/ }).click();
  await expect(pill).toHaveText(/^\s*All projects\s*$/);
  await expect(page.locator("nsb-ws-bar")).toContainText("Show hidden (1)");
});

test("workspace_drawer_uploads_with_progress", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.getByRole("button", { name: "Upload", exact: true }).click();
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("Uploaded 4.0 KB into claude-a3f9c1:/home/developer/.uploads");
});
