// The desktop owns the runtime's lifecycle (runtime_sup.rs): a helper that
// dies comes back by itself with a calm "Runtime restarted"; one that keeps
// failing raises a banner with the helper's last log line, Restart runtime
// and Repair installation — never "restart the app".
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const statusbar = (page: Page) => page.locator("nsb-statusbar");
const toasts = (page: Page) => page.locator("nsb-toaster nsb-toast");
const chip = (page: Page) => statusbar(page).locator("nsb-button.rt");

test("a_dying_helper_comes_back_with_a_toast", async ({ page }) => {
  await openScreen(page, "sb");
  await expect(statusbar(page)).toContainText("runtime 0.3.0");
  await page.evaluate(() => window.__NSB_RUNTIME__?.die());
  await expect(chip(page)).toHaveText("Restarting");
  // Restarting is no error: no banner.
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
  await page.evaluate(() => window.__NSB_RUNTIME__?.recover());
  await expect(toasts(page).first()).toContainText("Runtime restarted");
  await expect(statusbar(page)).toContainText("runtime 0.3.0");
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
});

test("repeated_failures_show_a_banner_with_restart_and_repair", async ({ page }) => {
  await openScreen(page, "sb");
  await page.evaluate(() => window.__NSB_RUNTIME__?.setRunning(4));
  await page.evaluate(() => window.__NSB_RUNTIME__?.fail());
  const banner = page.locator("nsb-shell .banner");
  await expect(banner).toContainText("Runtime needs attention: Runtime helper exited: the hypervisor is busy.");
  await expect(banner).not.toContainText(/restart the app/i);
  await expect(chip(page)).toHaveText("Needs attention");
  await banner.getByText("Details").click();
  await expect(banner.locator("pre")).toContainText("Helper log: Error: hv_vm_create failed (Hypervisor.framework busy)");
  await expect(banner.getByRole("button", { name: "Repair installation" })).toBeVisible();
  await banner.getByRole("button", { name: "Restart runtime" }).click();
  // Sandboxes run on this screen: Restart asks first (they keep running).
  const dialog = page.locator("nsb-shell nsb-dialog.runtime-confirm");
  await expect(dialog).toContainText("They keep running; their terminals and log views reconnect");
  await dialog.getByRole("button", { name: "Restart runtime" }).click();
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
  await expect(toasts(page).first()).toContainText("Runtime restarted");
  expect(await page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["runtime_restart"]);
});

test("repair_installation_restores_and_restarts", async ({ page }) => {
  await openScreen(page, "sb");
  await page.evaluate(() => window.__NSB_RUNTIME__?.fail());
  const banner = page.locator("nsb-shell .banner");
  await banner.getByRole("button", { name: "Repair installation" }).click();
  // Repair asks first.
  const dialog = page.locator("nsb-shell nsb-dialog.runtime-confirm");
  await expect(dialog.getByRole("dialog")).toBeVisible();
  await expect(dialog).toContainText("Puts back the runtime files bundled with this app");
  await dialog.getByRole("button", { name: "Repair installation" }).click();
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["runtime_repair"]);
});

test("the_status_chip_opens_runtime_and_storage_with_the_controls", async ({ page }) => {
  await openScreen(page, "sb");
  await expect(chip(page)).toHaveText("Running");
  await chip(page).click();
  const storage = page.locator("nsb-settings-storage");
  const runtime = storage.getByRole("region", { name: "Runtime" });
  await expect(runtime.locator('nsb-row[data-setting="State"]')).toContainText("Running");
  await expect(runtime.locator('nsb-row[data-setting="Source"]')).toContainText("Started by the app (bundled)");
  await expect(runtime.locator('nsb-row[data-setting="Last restart"]')).toContainText("Not since the app started");
  // With sandboxes running, Restart runtime asks first; then the toast.
  await page.evaluate(() => window.__NSB_RUNTIME__?.setRunning(2));
  await runtime.getByRole("button", { name: "Restart runtime" }).click();
  const dialog = storage.locator("nsb-dialog.runtime-confirm");
  await expect(dialog).toContainText("2 sandboxes are running. They keep running");
  await dialog.getByRole("button", { name: "Restart runtime" }).click();
  await expect(toasts(page).first()).toContainText("Runtime restarted");
  await expect(runtime.locator('nsb-row[data-setting="Last restart"]')).toContainText("just now");
  await runtime.getByRole("button", { name: "Open helper log" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["runtime_restart", "runtime_log_open"]);
});

test("an_older_helper_offers_restart_runtime_r2", async ({ page }) => {
  await openScreen(page, "sb");
  await expect(chip(page)).toHaveText("Running");
  await page.evaluate(() => window.__NSB_RUNTIME__?.setClients(1));
  await page.evaluate(() => window.__NSB_RUNTIME__?.outdated("0.2.9"));
  const banner = page.locator("nsb-shell .banner.warn");
  await expect(banner).toContainText("An older runtime (v0.2.9) is running. Restart it to use v0.3.0 — running sandboxes keep running.");
  await expect(banner).not.toContainText("update Nanosandbox");
  await banner.getByRole("button", { name: "Restart runtime" }).click();
  // Another client is connected: it asks first.
  const dialog = page.locator("nsb-shell nsb-dialog.runtime-confirm");
  await expect(dialog).toContainText("Open terminal sessions through the runtime will disconnect.");
  await dialog.getByRole("button", { name: "Restart runtime" }).click();
  await expect(page.locator("nsb-shell .banner")).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["runtime_restart"]);
});

test("repair_says_when_it_replaces_a_newer_installed_runtime", async ({ page }) => {
  await openScreen(page, "sb");
  await page.evaluate(() => window.__NSB_RUNTIME__?.setInstalled("0.5.0"));
  await page.evaluate(() => window.__NSB_RUNTIME__?.fail());
  await page.locator("nsb-shell .banner").getByRole("button", { name: "Repair installation" }).click();
  const dialog = page.locator("nsb-shell nsb-dialog.runtime-confirm");
  await expect(dialog).toContainText("This replaces runtime v0.5.0 with the app's v0.3.0.");
});

test("restart_with_an_unknown_client_count_asks_first_and_a_double_click_restarts_once", async ({ page }) => {
  await openScreen(page, "sb");
  await expect(chip(page)).toHaveText("Running");
  // Linux: the other clients cannot be counted.
  await page.evaluate(() => window.__NSB_RUNTIME__?.setClients(null));
  await chip(page).click();
  const storage = page.locator("nsb-settings-storage");
  const runtime = storage.getByRole("region", { name: "Runtime" });
  // Two clicks before runtime_info answers: one confirm, one restart.
  await runtime.locator("nsb-button", { hasText: "Restart runtime" }).evaluate((b: HTMLElement) => {
    b.click();
    b.click();
  });
  const dialog = storage.locator("nsb-dialog.runtime-confirm");
  await expect(dialog).toContainText("Other tools connected to the runtime may be disconnected.");
  await dialog.getByRole("button", { name: "Restart runtime" }).click();
  await expect(toasts(page).first()).toContainText("Runtime restarted");
  expect(await page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["runtime_restart"]);
});

test("missing_runtime_files_show_a_banner_and_new_sandbox_waits", async ({ page }) => {
  const reason = "The runtime files are incomplete: exec-agent is missing from /Users/me/.nanosandbox-dev/guest-bin.";
  const fix = "Copy it from an installed runtime (~/.nanosandbox) or run scripts/install.sh.";
  await page.addInitScript(
    ([r, f]) => {
      window.__NSB_RUNTIME_FILES__ = { problems: [{ file: "exec-agent", reason: r, interactive_only: true, warning: false }], fix: f, can_repair: false };
    },
    [reason, fix]
  );
  await openScreen(page, "first");
  // The helper runs (no runtime error); sandboxes can't start.
  const banner = page.locator("nsb-shell .banner");
  await expect(banner).toContainText(`Sandboxes cannot start: ${reason}`);
  await expect(banner).not.toContainText(/could not be reached|needs attention/i);
  await banner.getByText("Details").click();
  await expect(banner.locator("pre")).toContainText(fix);
  await expect(banner.getByRole("button", { name: "Open runtime settings" })).toBeVisible();

  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  const create = sheet.getByRole("button", { name: /Create & open terminal/ });
  await expect(create).toBeDisabled();
  await expect(sheet.locator(".error.files")).toHaveText(`${reason} ${fix}`);
  await expect(page.locator("nsb-pane")).toHaveCount(0);

  // Open runtime settings: Settings → Runtime & storage.
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
  await banner.getByRole("button", { name: "Open runtime settings" }).click();
  await expect(page.locator("nsb-settings")).toContainText("Runtime");
});
