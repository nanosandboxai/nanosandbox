// The desktop owns the runtime's lifecycle (runtime_sup.rs): a helper that
// dies comes back by itself with a calm "Runtime restarted"; one that keeps
// failing raises a banner with the helper's last log line, Restart runtime
// and Repair installation — never "restart the app".
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const statusbar = (page: Page) => page.locator("nsb-statusbar");
const toasts = (page: Page) => page.locator("nsb-toaster nsb-toast");

test("a_dying_helper_comes_back_with_a_toast", async ({ page }) => {
  await openScreen(page, "sb");
  await expect(statusbar(page)).toContainText("runtime 0.3.0");
  await page.evaluate(() => window.__NSB_RUNTIME__?.die());
  await expect(statusbar(page)).toContainText("Restarting the runtime…");
  // Restarting is no error: no banner.
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
  await page.evaluate(() => window.__NSB_RUNTIME__?.recover());
  await expect(toasts(page).first()).toContainText("Runtime restarted");
  await expect(statusbar(page)).toContainText("runtime 0.3.0");
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
});

test("repeated_failures_show_a_banner_with_restart_and_repair", async ({ page }) => {
  await openScreen(page, "sb");
  await page.evaluate(() => window.__NSB_RUNTIME__?.fail());
  const banner = page.locator("nsb-shell .banner");
  await expect(banner).toContainText("Runtime needs attention: Runtime helper exited: the hypervisor is busy.");
  await expect(banner).not.toContainText(/restart the app/i);
  await expect(statusbar(page)).toContainText("Runtime needs attention");
  await banner.getByText("Details").click();
  await expect(banner.locator("pre")).toContainText("Helper log: Error: hv_vm_create failed (Hypervisor.framework busy)");
  await expect(banner.getByRole("button", { name: "Repair installation" })).toBeVisible();
  await banner.getByRole("button", { name: "Restart runtime" }).click();
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
  await expect(toasts(page).first()).toContainText("Runtime restarted");
  expect(await page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["runtime_restart"]);
});

test("repair_installation_restores_and_restarts", async ({ page }) => {
  await openScreen(page, "sb");
  await page.evaluate(() => window.__NSB_RUNTIME__?.fail());
  const banner = page.locator("nsb-shell .banner");
  await banner.getByRole("button", { name: "Repair installation" }).click();
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["runtime_repair"]);
});
