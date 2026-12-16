// In-app updates (sketch 7d / 7e; updater.rs in the core, updates.ts in the
// WebView): Settings → About → Updates per state, the one-time "is ready"
// notification with Restart to update, Check now, the switches, and the
// .deb notice with the install command.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

type Scenario = "ready" | "downloading" | "available" | "failed" | "off";

async function about(page: Page, scenario?: Scenario) {
  await page.addInitScript((s) => {
    if (s) window.__NSB_UPDATE__ = s as Scenario;
    window.localStorage.setItem("nsb.settings.section", "about");
  }, scenario ?? null);
  await openScreen(page, "settings");
  const card = page.locator("nsb-settings nsb-settings-about").getByRole("region", { name: "Updates" });
  await expect(card).toBeVisible();
  return card;
}

const status = (card: ReturnType<Page["locator"]>) => card.locator('nsb-row[data-setting="Update status"]');

test("up_to_date_shows_when_it_checked_and_check_now", async ({ page }) => {
  const card = await about(page);
  await expect(status(card)).toHaveAttribute("label", "Nanosandbox is up to date");
  await expect(status(card)).toContainText("Checked 2m ago");
  await expect(card.locator('nsb-row[data-setting="Check for updates automatically"] nsb-switch')).toHaveJSProperty("checked", true);
  await expect(card.locator('nsb-row[data-setting="Install when I quit"] nsb-switch')).toHaveJSProperty("checked", false);
  // Check now sits on the status row, so there is no Last checked row.
  await expect(card.locator('nsb-row[data-setting="Last checked"]')).toHaveCount(0);
  await status(card).getByRole("button", { name: "Check now" }).click();
  await expect(status(card)).toHaveAttribute("label", "Checking for updates…");
  await expect(status(card)).toHaveAttribute("label", "Nanosandbox is up to date");
  await expect(status(card)).toContainText("Checked just now");
  expect(await page.evaluate(() => window.__NSB_UPDATE_CALLS__)).toEqual(["update_check"]);
});

test("a_ready_update_is_announced_once_and_restart_to_update_installs_it", async ({ page }) => {
  const card = await about(page, "ready");
  await expect(status(card)).toHaveAttribute("label", "Nanosandbox 0.4.1 is ready");
  await expect(status(card)).toContainText("Running sandboxes keep running.");
  await expect(status(card).getByRole("link", { name: "What’s new" })).toBeVisible();
  await expect(card.locator('nsb-row[data-setting="Last checked"]').getByRole("button", { name: "Check now" })).toBeVisible();
  // The notification: once, with the action.
  const toaster = page.locator("nsb-app-toaster");
  await expect(toaster).toContainText("Nanosandbox 0.4.1 is ready");
  await expect(toaster.locator("nsb-toast")).toHaveCount(1);
  await toaster.getByRole("button", { name: "Restart to update" }).click();
  expect(await page.evaluate(() => window.__NSB_UPDATE_CALLS__)).toEqual(["update_restart"]);
  await status(card).getByRole("button", { name: "Restart to update" }).click();
  expect(await page.evaluate(() => window.__NSB_UPDATE_CALLS__)).toEqual(["update_restart", "update_restart"]);
});

test("the_switches_save_to_settings", async ({ page }) => {
  const card = await about(page, "ready");
  const quit = card.locator('nsb-row[data-setting="Install when I quit"] nsb-switch');
  await quit.click();
  await expect(quit).toHaveJSProperty("checked", true);
  const auto = card.locator('nsb-row[data-setting="Check for updates automatically"] nsb-switch');
  await auto.click();
  await expect(auto).toHaveJSProperty("checked", false);
  // Read them back through the (stubbed) IPC bridge.
  const back = await page.evaluate(async () => {
    const t = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string) => Promise<{ settings: { updates: unknown } }> } }).__TAURI_INTERNALS__;
    return (await t.invoke("settings_get")).settings.updates;
  });
  expect(back).toMatchObject({ auto_check: false, install_on_quit: true });
});

test("downloading_shows_its_progress", async ({ page }) => {
  const card = await about(page, "downloading");
  await expect(status(card)).toHaveAttribute("label", "Downloading 0.4.1…");
  await expect(status(card)).toContainText("38 MB of 96 MB");
  await expect(status(card).locator("nsb-progress")).toHaveJSProperty("value", 38 * 1024 * 1024);
});

test("a_deb_install_gets_the_command_not_a_restart", async ({ page }) => {
  const card = await about(page, "available");
  await expect(status(card)).toHaveAttribute("label", "Nanosandbox 0.4.1 is available");
  await expect(card.locator(".cmd code")).toContainText("install-desktop.sh | NANOSB_DESKTOP_FORMAT=deb bash");
  await expect(card.getByRole("button", { name: "Restart to update" })).toHaveCount(0);
  await expect(card.locator('nsb-row[data-setting="Install when I quit"]')).toHaveCount(0);
  await expect(page.locator("nsb-app-toaster")).toContainText("Nanosandbox 0.4.1 is available");
});

test("a_failed_check_says_why_and_offers_check_now", async ({ page }) => {
  const card = await about(page, "failed");
  await expect(status(card)).toHaveAttribute("label", "Could not check for updates");
  await expect(status(card)).toContainText("Could not reach the update server");
  await expect(status(card).getByRole("button", { name: "Check now" })).toBeVisible();
});

test("updates_off_hides_the_switches", async ({ page }) => {
  const card = await about(page, "off");
  await expect(status(card)).toHaveAttribute("label", "Updates are off");
  await expect(status(card)).toContainText("without the update key");
  await expect(card.locator("nsb-switch")).toHaveCount(0);
  await expect(card.getByRole("button", { name: "Check now" })).toHaveCount(0);
});

test("find_a_setting_finds_the_update_rows", async ({ page }) => {
  await about(page);
  const view = page.locator("nsb-settings");
  await view.getByRole("searchbox", { name: "Find a setting" }).fill("install when");
  await expect(view.locator("mark").first()).toHaveText("Install when");
});
