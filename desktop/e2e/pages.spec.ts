import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";
import { hintOf, literally } from "./support/keys";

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
    /webshop\s*⎇ dev/,
    /docs-site\s*—/,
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
