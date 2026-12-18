// The Windows title bar (sketch 1g) in a browser on the test-only IPC stub,
// with the platform forced to Windows: caption buttons at the bar's right
// end, in order, Close red on hover; double-click on the bar zooms.
import { expect, test } from "@playwright/test";
import { forceWindows, openScreen } from "./support/app";

test("windows_caption_buttons_sit_at_the_right_end_in_order", async ({ page }) => {
  await forceWindows(page);
  await openScreen(page, "ws");
  const bar = page.locator("nsb-titlebar");
  const controls = bar.locator("nsb-window-controls");
  await expect(controls).toHaveCount(1);
  const buttons = controls.getByRole("button");
  await expect(buttons).toHaveCount(3);
  await expect(buttons.nth(0)).toHaveAttribute("aria-label", "Minimize window");
  await expect(buttons.nth(1)).toHaveAttribute("aria-label", "Maximize window");
  await expect(buttons.nth(2)).toHaveAttribute("aria-label", "Close window");
  // Right end of the bar; 46 px wide each; nothing left of the command bar.
  const barBox = (await bar.boundingBox())!;
  const closeBox = (await buttons.nth(2).boundingBox())!;
  expect(Math.round(closeBox.x + closeBox.width)).toBe(Math.round(barBox.x + barBox.width));
  expect(Math.round(closeBox.width)).toBe(46);
  const minBox = (await buttons.nth(0).boundingBox())!;
  expect(minBox.x).toBeLessThan(closeBox.x);
  await expect(bar.locator(".sep")).toHaveCount(0);
  // Close hovers #c42b1c.
  await buttons.nth(2).hover();
  await expect(buttons.nth(2)).toHaveCSS("background-color", "rgb(196, 43, 28)");
  await expect(buttons.nth(2)).toHaveCSS("color", "rgb(255, 255, 255)");
});

test("windows_buttons_drive_the_window", async ({ page }) => {
  await forceWindows(page);
  await openScreen(page, "ws");
  const controls = page.locator("nsb-window-controls");
  await controls.getByRole("button", { name: "Minimize window" }).click();
  await controls.getByRole("button", { name: "Maximize window" }).click();
  await controls.getByRole("button", { name: "Close window" }).click();
  await expect
    .poll(() => page.evaluate(() => (window.__NSB_WINDOW_CALLS__ ?? []).filter((c) => c !== "is_maximized")))
    .toEqual(["minimize", "window_zoom", "close"]);
});
