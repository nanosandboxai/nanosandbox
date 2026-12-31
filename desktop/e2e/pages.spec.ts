import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("project_switcher_filters_the_workspace", async ({ page }) => {
  await openScreen(page, "ws");
  const bar = page.locator("nsb-ws-bar");
  const pill = bar.locator(".proj");
  await expect(pill).toHaveText(/nanosandbox\s*⎇ main/);
  await expect(page.locator("nsb-ws-bar")).toContainText("Show hidden (1)");

  await pill.click();
  const menu = bar.getByRole("menu", { name: "Projects" });
  await expect(menu.getByRole("menuitem")).toHaveText([
    /All projects\s*6 sandboxes/,
    /nanosandbox\s*⎇ main · 4/,
    /Web shop\s*—/,
    /docs-site\s*—/,
    /old-demo\s*—/,
    "Open folder"
  ]);
  await menu.getByRole("menuitem", { name: /Open folder/ }).click();
  await expect(pill).toHaveText(/^\s*new-project\s*$/);
  await expect(page.locator("nsb-workspace")).toContainText("No panes in new-project.");

  await pill.click();
  await bar.getByRole("menuitem", { name: /All projects/ }).click();
  await expect(pill).toHaveText(/^\s*All projects\s*$/);
  await expect(page.locator("nsb-ws-bar")).toContainText("Show hidden (1)");
});
