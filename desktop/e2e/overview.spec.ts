import { expect, test } from "@playwright/test";
import { capture, openScreen } from "./support/app";

// The Overview page: what needs the user, what the agents do, the latest.
test("the_overview_says_what_needs_you_and_leads_there", async ({ page }) => {
  await openScreen(page, "sb");
  const menu = page.locator("nsb-rail");
  await menu.getByRole("button", { name: "Overview", exact: true }).click();
  const view = page.locator("nsb-overview");
  await expect(view.getByRole("heading", { name: "Overview" })).toBeVisible();
  await expect(view.getByRole("region", { name: "What your agents are doing" })).toContainText("claude-a3f9c1");
  await capture(page, "overview-app");

  // A number leads to its page, and a sandbox to its details.
  await view.locator("button.total").filter({ hasText: "Projects" }).click();
  await expect(page.getByRole("table", { name: "Projects" })).toBeVisible();
  await menu.getByRole("button", { name: "Overview", exact: true }).click();
  await view.getByRole("button", { name: "claude-a3f9c1", exact: true }).click();
  await expect(page.locator("nsb-sandboxes")).toBeVisible();
});

test("the_overview_fits_a_narrow_window", async ({ page }) => {
  await page.setViewportSize({ width: 820, height: 640 });
  await openScreen(page, "sb");
  await page.locator("nsb-rail").getByRole("button", { name: "Overview", exact: true }).click();
  const view = page.locator("nsb-overview");
  await expect(view.getByRole("heading", { name: "Overview" })).toBeVisible();
  expect(await view.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(0);
  await capture(page, "overview-narrow-app");
});
