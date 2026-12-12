import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("drawer_tabs_show_logs_files_snapshots_and_env", async ({ page }) => {
  await openScreen(page, "sb");
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("heading", { name: "claude-a3f9c1" })).toBeVisible();
  // Overview: Recent logs are real lines (the runtime's last four).
  await expect(drawer.locator(".logs")).toContainText("metrics cpu=12% mem=812M");

  await drawer.getByRole("tab", { name: "Logs" }).click();
  await expect(drawer.getByRole("log")).toContainText("state starting → running");
  await expect(drawer).toContainText("Following · 12 lines");

  await drawer.getByRole("tab", { name: "Files" }).click();
  await drawer.getByRole("row", { name: /workspace\// }).click();
  await drawer.getByRole("row", { name: /README\.md/ }).click();
  await expect(drawer.locator(".logs.preview")).toContainText("# Nanosandbox");

  await drawer.getByRole("tab", { name: "Snapshots" }).click();
  await expect(drawer).toContainText("a3f9c1-20261…");

  // Env: what the sandbox uses (the `/env` list), a secret masked, read-only.
  await drawer.getByRole("tab", { name: "Env" }).click();
  const env = drawer.locator("nsb-drawer-env");
  await expect(env.locator("tbody tr")).toHaveCount(3);
  await expect(env.locator("tbody tr").first()).toContainText(/GITHUB_TOKEN\s*GITHUB_TOKEN\s*••••••••/);
  await expect(env).toContainText("development");
  await expect(env.getByRole("textbox")).toHaveCount(0);
});

test("kill_asks_for_confirmation", async ({ page }) => {
  await openScreen(page, "sb");
  const drawer = page.locator("nsb-sandbox-drawer");
  await drawer.getByRole("button", { name: "Kill", exact: true }).click();
  await expect(page.getByRole("alertdialog", { name: "Kill claude-a3f9c1?" })).toBeVisible();
});

test("volumes_lists_and_confirms_remove", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await expect(view.getByRole("heading", { name: "Volumes" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("3 volumes · 2.1 GB");
  await expect(view.getByRole("row", { name: /pg-data/ })).toContainText("1.8 GB / 10 GB");
  await view.getByRole("button", { name: "Remove scratch" }).click();
  await expect(view.getByRole("alertdialog", { name: "Remove volume scratch?" })).toBeVisible();
});

// The helper refuses to remove a volume a running sandbox mounts: the
// refusal shows in the Remove dialog, which stays open.
test("volumes_remove_of_a_mounted_volume_is_refused_in_the_dialog", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await view.getByRole("button", { name: "Remove pg-data" }).click();
  const dialog = view.locator("nsb-dialog.confirm");
  await dialog.getByRole("button", { name: "Remove", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("mounted by running sandbox(es): pg-test");
  await expect(view.getByRole("alertdialog", { name: "Remove volume pg-data?" })).toBeVisible();
});

// No sandbox runs: create a volume through the dialog, see it listed, remove it.
test("volumes_create_and_remove_with_no_running_sandbox", async ({ page }) => {
  await openScreen(page, "vol-idle");
  const view = page.locator("nsb-volumes");
  await expect(view.locator(".sub")).toHaveText("3 volumes · 2.1 GB");
  await view.locator(".pagehead").getByRole("button", { name: "Create volume" }).click();
  const dialog = view.locator("nsb-dialog.create");
  await expect(view.getByRole("dialog", { name: "Create volume" })).toBeVisible();
  const name = dialog.getByRole("textbox").first();
  await name.fill("scratch");
  await expect(dialog).toContainText("A volume named scratch already exists");
  await name.fill("build-cache");
  await dialog.getByRole("radio", { name: "Existing folder" }).click();
  await dialog.getByRole("button", { name: "Choose folder" }).click();
  await expect(dialog.getByRole("textbox").nth(1)).toHaveValue("/Users/me/code/new-project");
  await dialog.getByRole("button", { name: "Create", exact: true }).click();
  await expect(view.getByRole("dialog", { name: "Create volume" })).toBeHidden();
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("Volume build-cache created");
  await expect(view.getByRole("row", { name: /build-cache/ })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("4 volumes · 2.1 GB");

  await view.getByRole("button", { name: "Remove build-cache" }).click();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Remove", exact: true }).click();
  await expect(view.getByRole("row", { name: /build-cache/ })).toHaveCount(0);
  await expect(view.locator(".sub")).toHaveText("3 volumes · 2.1 GB");
});

test("volumes_empty_state_offers_create_volume", async ({ page }) => {
  await openScreen(page, "vol-empty");
  const view = page.locator("nsb-volumes");
  await expect(view.getByRole("heading", { name: "No volumes yet" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("0 volumes · 0 MB");
  await expect(view.locator("nsb-banner")).toHaveCount(0);
  await view.locator(".blank").getByRole("button", { name: "Create volume" }).click();
  await expect(view.getByRole("dialog", { name: "Create volume" })).toBeVisible();
});

// A reused helper from before `host_volumes`: a warning banner (not an
// error) with Retry, and no count or empty state.
test("volumes_older_helper_shows_a_warning_banner", async ({ page }) => {
  await openScreen(page, "vol-old");
  const view = page.locator("nsb-volumes");
  const banner = view.locator("nsb-banner");
  await expect(banner).toHaveAttribute("tone", "warning");
  await expect(banner).toContainText("Restart the runtime helper to update it.");
  await expect(banner.getByRole("button", { name: "Retry" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveCount(0);
  await expect(view).not.toContainText("No volumes yet");
});

// The helper serves volumes without a sandbox: with every sandbox stopped the
// list still loads, and no "start a sandbox" notice appears.
test("volumes_list_with_no_running_sandbox", async ({ page }) => {
  await openScreen(page, "vol-idle");
  const view = page.locator("nsb-volumes");
  await expect(view.locator(".sub")).toHaveText("3 volumes · 2.1 GB");
  await expect(view.getByRole("row", { name: /scratch/ })).toBeVisible();
  await expect(view).not.toContainText("running sandbox");
});

// At the default 1180 × 720 window with the drawer open, the Sandboxes table
// fits beside the drawer: no sideways scroll, every row action in view.
test("row_actions_stay_visible_with_the_drawer_open", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "sb");
  await expect(page.locator("nsb-sandbox-drawer").getByRole("heading", { name: "claude-a3f9c1" })).toBeVisible();
  const fit = await page.locator("nsb-sandboxes").evaluate((el) => {
    const root = el.shadowRoot;
    const wrap = root?.querySelector<HTMLElement>(".tablewrap");
    if (!root || !wrap) throw new Error("no table");
    const edge = wrap.getBoundingClientRect().right;
    const buttons = [...root.querySelectorAll<HTMLElement>("tbody td.acts button")];
    return {
      scrolls: wrap.scrollWidth > wrap.clientWidth,
      buttons: buttons.length,
      hidden: buttons.filter((b) => b.getBoundingClientRect().right > edge + 0.5).map((b) => b.getAttribute("aria-label"))
    };
  });
  expect(fit.scrolls).toBe(false);
  expect(fit.buttons).toBeGreaterThan(6);
  expect(fit.hidden).toEqual([]);
});

// The panel's counts are the kit's interactive chip: one tab stop each, and
// Enter or Space opens its sheet (no hand-rolled button around the chip).
test("panel_count_chips_open_their_sheets_from_the_keyboard", async ({ page }) => {
  await openScreen(page, "ws");
  const counts = page.locator("nsb-ws-drawer .counts");
  await expect(counts.locator("nsb-chip[interactive]")).toHaveCount(3);
  const mcp = counts.getByRole("button", { name: /^MCP/ });
  await expect(mcp).toHaveAttribute("aria-haspopup", "dialog");
  await mcp.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog", { name: "MCP servers" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "MCP servers" })).toBeHidden();
  await counts.getByRole("button", { name: /^Env/ }).focus();
  await page.keyboard.press("Space");
  await expect(page.getByRole("dialog", { name: "Environment" })).toBeVisible();
});
