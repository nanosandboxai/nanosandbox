// The unified toolbar (Variant A of design/sketches/toolbar-variants.html) in
// a browser, on the test-only IPC stub: window controls, the bar's
// double-click, the project menu's keyboard, the split New sandbox menu and
// the notifications bell.
import { expect, test, type Page } from "@playwright/test";
import { openScreen, posixPage } from "./support/app";
import { hintOf, literally } from "./support/keys";

function windowCalls(page: Page): Promise<string[]> {
  return page.evaluate(() => window.__NSB_WINDOW_CALLS__ ?? []);
}

test("window_controls_and_double_click_drive_the_window", async ({ page }) => {
  // The macOS / Linux controls (windows-titlebar.spec.ts has Windows' own).
  await posixPage(page);
  await openScreen(page, "ws");
  const controls = page.locator("nsb-window-controls");
  await expect(controls.getByRole("button")).toHaveCount(3);
  await controls.getByRole("button", { name: "Minimise window" }).click();
  await controls.getByRole("button", { name: "Zoom window" }).click();
  await controls.getByRole("button", { name: "Zoom window" }).click({ modifiers: ["Alt"] });
  await controls.getByRole("button", { name: "Close window" }).click();
  await expect.poll(() => windowCalls(page)).toEqual(["minimize", "window_zoom", "is_fullscreen", "set_fullscreen:true", "close"]);
  // Hovering the group colours the dots (close: #ff5f57).
  await controls.hover();
  await expect(controls.getByRole("button", { name: "Close window" })).toHaveCSS("background-color", "rgb(255, 95, 87)");
  // A double-click on empty bar space zooms (the system's setting); one on the search box does not.
  await page.locator("nsb-titlebar .drag").first().dblclick();
  await page.locator("nsb-titlebar .search").dblclick();
  await expect.poll(async () => (await windowCalls(page)).filter((c) => c === "window_zoom:bar").length).toBe(1);
});

test("project_menu_keyboard_and_split_menu_import", async ({ page }) => {
  await openScreen(page, "ws");
  const bar = page.locator("nsb-titlebar");
  await bar.locator(".proj").click();
  const menu = bar.getByRole("menu", { name: "Projects" });
  await expect(menu.getByLabel("Filter projects")).toBeFocused();
  await page.keyboard.type("webs");
  await expect(menu.getByRole("menuitem")).toHaveCount(3);
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(bar.locator(".proj")).toBeFocused();

  await bar.getByRole("button", { name: "More ways to create a sandbox" }).click();
  const split = bar.getByRole("menu", { name: "New sandbox" });
  await expect(split.getByRole("menuitem")).toHaveText([new RegExp(`New sandbox\\s*${literally(await hintOf(page, "N"))}`), "Import sandbox.yml"]);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog", { name: "Import sandbox.yml" })).toBeVisible();
});

test("bell_opens_the_notifications", async ({ page }) => {
  await openScreen(page, "ws");
  const bell = page.locator("nsb-notifications");
  await bell.getByRole("button", { name: "Notifications" }).click();
  await expect(bell.getByRole("dialog", { name: "Notifications" })).toContainText("No notifications yet.");
  await page.keyboard.press("Escape");
  await expect(bell.getByRole("dialog")).toBeHidden();
});
