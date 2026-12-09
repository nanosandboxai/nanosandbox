// Parity captures for desktop/design/parity that show the title bar
// (NSB_PARITY=1 npx playwright test e2e/parity.spec.ts). The Settings
// sections are captured by e2e/settings.spec.ts.
import { test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** Screenshot sketch screen `id` as the README describes: nav/note hidden, no frame. */
async function sketch(page: Page, id: string, file: string): Promise<void> {
  await page.addInitScript((s: string) => window.localStorage.setItem("nsb-sketch", s), id);
  await page.goto("/design/sketches/index.html");
  await page.addStyleTag({
    content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}.win{border:0!important;border-radius:0!important;box-shadow:none!important}"
  });
  await page.waitForTimeout(600);
  await page.locator(".screen.on .win").screenshot({ path: `design/parity/${file}` });
}

test.describe("parity", () => {
  test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");

  test("parity_ws_tabs_app", async ({ page }) => {
    await openScreen(page, "ws");
    await page.waitForTimeout(1200);
    await page.screenshot({ path: "design/parity/ws-tabs-app.png" });
  });

  test("parity_ws_tabs_sketch", async ({ page }) => {
    await sketch(page, "tabs", "ws-tabs-sketch.png");
  });

  test("parity_settings_sketch", async ({ page }) => {
    await sketch(page, "set", "settings-sketch.png");
  });
});
