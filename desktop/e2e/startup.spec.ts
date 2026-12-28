// The startup screen (sketch 6b–6d; launch.rs in the core): a first launch
// shows the runtime's install and checks in the open and goes to the
// workspace when they pass; a failed check says why, gives the exact
// command, and Check again re-runs the steps. A normal launch never shows it.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const screen = (page: Page) => page.locator("nsb-shell nsb-startup");

async function scenario(page: Page, which: "first" | "update" | "fail"): Promise<void> {
  await page.addInitScript((s) => {
    window.__NSB_STARTUP__ = s;
  }, which);
}

test("a_normal_launch_never_shows_the_startup_screen", async ({ page }) => {
  await openScreen(page, "sb");
  await expect(page.locator("nsb-statusbar")).toContainText("runtime 0.3.0");
  await page.waitForTimeout(1300);
  await expect(screen(page)).toHaveCount(0);
});

test("a_first_launch_shows_the_install_then_the_workspace", async ({ page }) => {
  await scenario(page, "first");
  await openScreen(page, "first");
  await expect(screen(page).getByRole("heading")).toHaveText("Setting up Nanosandbox");
  await expect(screen(page)).toContainText("Runtime 0.3.0 · first launch");
  const install = screen(page).locator('nsb-step[data-step="install"]');
  await expect(install).toHaveAttribute("status", "running");
  await expect(install).toContainText(/Copying files · \d+ MB of 92 MB/);
  // Only Show details while it runs.
  await expect(screen(page).getByRole("button", { name: "Check again" })).toHaveCount(0);
  await screen(page).getByRole("button", { name: "Show details" }).click();
  await expect(screen(page).getByRole("log")).toContainText("Check this computer: macOS 15.2");
  // Let the install finish: every step passes, then the screen gives way to
  // the workspace ("Ready" in between is covered by tests/nsb-startup.test.ts).
  await page.evaluate(() => {
    window.__NSB_STARTUP_GO__ = true;
  });
  await expect(screen(page)).toHaveCount(0, { timeout: 10_000 });
  await expect(page.locator("nsb-workspace")).toBeVisible();
});

test("an_update_names_both_versions_and_the_sandboxes_that_keep_running", async ({ page }) => {
  await scenario(page, "update");
  await openScreen(page, "first");
  await expect(screen(page).getByRole("heading")).toHaveText("Updating Nanosandbox");
  await expect(screen(page)).toContainText("Runtime 0.2.9 → 0.3.0 · 2 sandboxes keep running");
  for (const id of ["host", "install", "files"]) {
    await expect(screen(page).locator(`nsb-step[data-step="${id}"]`)).toHaveAttribute("status", "done");
  }
  await expect(screen(page).locator('nsb-step[data-step="install"]')).toContainText("Copied 92 MB to ~/.nanosandbox/desktop/runtime/0.3.0");
  const start = screen(page).locator('nsb-step[data-step="start"]');
  await expect(start).toHaveAttribute("status", "running");
  await expect(start).toContainText("Starting the runtime…");
  await expect(screen(page).locator('nsb-step[data-step="data"]')).not.toHaveAttribute("status", "done");
  await page.evaluate(() => {
    window.__NSB_STARTUP_GO__ = true;
  });
  await expect(screen(page)).toHaveCount(0, { timeout: 10_000 });
  await expect(page.locator("nsb-workspace")).toBeVisible();
});

test("a_failed_check_names_the_fix_and_check_again_reruns_it", async ({ page }) => {
  await scenario(page, "fail");
  await openScreen(page, "first");
  await expect(screen(page).getByRole("heading")).toHaveText("Nanosandbox can't start yet");
  await expect(screen(page)).toContainText("Runtime 0.3.0 · Linux 6.8.0 · x86_64");
  const host = screen(page).locator('nsb-step[data-step="host"]');
  await expect(host).toHaveAttribute("status", "failed");
  await expect(host).toContainText("You cannot read and write /dev/kvm");
  await expect(host.locator(".cmd code")).toHaveText("sudo usermod -aG kvm $USER");
  await expect(host.getByRole("button", { name: "Copy" })).toBeVisible();
  for (const id of ["install", "files", "start", "data"]) {
    const s = screen(page).locator(`nsb-step[data-step="${id}"]`);
    await expect(s).toHaveAttribute("status", "skipped");
    await expect(s).toContainText("Waiting for the step above");
  }
  await expect(screen(page).getByRole("button", { name: "Quit" })).toBeVisible();
  // No runtime files are broken: no Repair.
  await expect(screen(page).getByRole("button", { name: "Repair installation" })).toHaveCount(0);
  await screen(page).getByRole("button", { name: "Check again" }).click();
  expect(await page.evaluate(() => window.__NSB_RUNTIME_CALLS__)).toEqual(["startup_retry"]);
  await expect(screen(page)).toHaveCount(0, { timeout: 10_000 });
});
