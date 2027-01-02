import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("drawer_tabs_show_logs_files_snapshots_and_the_sections", async ({ page }) => {
  await openScreen(page, "sb", "overview");
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("heading", { name: "claude-a3f9c1" })).toBeVisible();
  // Overview: Recent logs are real lines (the runtime's last 20).
  await expect(drawer.locator("nsb-sandbox-overview .logs")).toContainText("metrics cpu=12% mem=812M");
  await expect(drawer.locator("nsb-sandbox-overview .logs")).toContainText("state starting → running");

  await drawer.getByRole("tab", { name: "Logs" }).click();
  await expect(drawer.getByRole("log")).toContainText("state starting → running");
  await expect(drawer).toContainText("Following · 12 lines");

  await drawer.getByRole("tab", { name: "Files" }).click();
  await drawer.getByRole("row", { name: /workspace\// }).click();
  await drawer.getByRole("row", { name: /README\.md/ }).click();
  await expect(drawer.locator(".logs.preview")).toContainText("# Nanosandbox");

  await drawer.getByRole("tab", { name: "Snapshots" }).click();
  await expect(drawer).toContainText("a3f9c1-20261…");

  // Overview has the sections of the Workspace's panel; a secret is a name, never a value.
  await drawer.getByRole("tab", { name: "Overview" }).click();
  const overview = drawer.locator("nsb-sandbox-overview");
  await expect(overview.locator("[data-section]")).toHaveCount(9);
  await expect(overview.locator("[data-section=secrets] .nm").first()).toHaveText("GITHUB_TOKEN");
  await expect(overview.locator("[data-section=variables]")).toContainText("NODE_ENV");
  // The claude pane is open in the Workspace: its changed files are named here too.
  await expect(overview.locator("[data-section=changes] .nm").first()).toBeVisible();
  await overview.getByRole("button", { name: "Choose variables" }).click();
  await expect(overview.locator("nsb-sheet.env nsb-entry-picker")).toBeVisible();
});

// Kill is not in the drawer (sketch 2c′): the table row keeps it.
test("kill_asks_for_confirmation", async ({ page }) => {
  await openScreen(page, "sb");
  await expect(page.locator("nsb-sandbox-drawer").getByRole("button", { name: /^Kill/ })).toHaveCount(0);
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Kill claude-a3f9c1" }).click();
  await expect(page.getByRole("alertdialog", { name: "Kill claude-a3f9c1?" })).toBeVisible();
});

test("volumes_lists_and_confirms_remove", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await expect(view.getByRole("heading", { name: "Volumes" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("5 volumes, 6.1 GB");
  await expect(view.getByRole("row", { name: /pg-data/ })).toContainText("1.8 GB / 10 GB");
  await view.getByRole("button", { name: "Delete scratch" }).click();
  await expect(view.getByRole("alertdialog", { name: "Delete volume scratch?" })).toBeVisible();
});

// The helper refuses to remove a volume a running sandbox mounts: the
// refusal shows in the Remove dialog, which stays open.
test("volumes_remove_of_a_mounted_volume_is_refused_in_the_dialog", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await view.getByRole("button", { name: "Delete pg-data" }).click();
  const dialog = view.locator("nsb-dialog.confirm");
  await dialog.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("mounted by running sandbox(es): pg-test");
  await expect(view.getByRole("alertdialog", { name: "Delete volume pg-data?" })).toBeVisible();
});

// No sandbox runs: create a volume through the dialog, see it listed, remove it.
test("volumes_create_and_remove_with_no_running_sandbox", async ({ page }) => {
  await openScreen(page, "vol-idle");
  const view = page.locator("nsb-volumes");
  await expect(view.locator(".sub")).toHaveText("5 volumes, 6.1 GB");
  await view.locator(".pagehead").getByRole("button", { name: "New volume" }).click();
  const dialog = view.locator("nsb-dialog.create:not(.copy)");
  await expect(view.getByRole("dialog", { name: "New volume" })).toBeVisible();
  const name = dialog.getByRole("textbox").first();
  await name.fill("scratch");
  await expect(dialog).toContainText("A volume named scratch already exists");
  await name.fill("build-cache");
  await dialog.getByRole("radio", { name: "My folder" }).click();
  await dialog.getByRole("button", { name: "Choose folder" }).click();
  await expect(dialog.getByRole("textbox").nth(1)).toHaveValue("/Users/me/code/new-project");
  await dialog.getByRole("button", { name: "Create", exact: true }).click();
  await expect(view.getByRole("dialog", { name: "New volume" })).toBeHidden();
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("Volume build-cache created");
  await expect(view.getByRole("row", { name: /build-cache/ })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("6 volumes, 6.1 GB");

  await view.getByRole("button", { name: "Delete build-cache" }).click();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete", exact: true }).click();
  await expect(view.getByRole("row", { name: /build-cache/ })).toHaveCount(0);
  await expect(view.locator(".sub")).toHaveText("5 volumes, 6.1 GB");
});

test("volumes_empty_state_offers_create_volume", async ({ page }) => {
  await openScreen(page, "vol-empty");
  const view = page.locator("nsb-volumes");
  await expect(view.getByRole("heading", { name: "No volumes yet" })).toBeVisible();
  await expect(view.locator(".sub")).toHaveText("0 volumes, 0 MB");
  await expect(view.locator("nsb-banner")).toHaveCount(0);
  await view.locator(".blank").getByRole("button", { name: "New volume" }).click();
  await expect(view.getByRole("dialog", { name: "New volume" })).toBeVisible();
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
  await expect(view.locator(".sub")).toHaveText("5 volumes, 6.1 GB");
  await expect(view.getByRole("row", { name: /scratch/ })).toBeVisible();
  await expect(view).not.toContainText("running sandbox");
});

// At the default 1180 × 720 window with the drawer open, the Sandboxes table
// fits beside the drawer: no sideways scroll, every row action in view.
test("row_actions_stay_visible_with_the_drawer_open", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "sb", "overview");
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
  // Every cell's content fits: names and agents stay whole (no ellipsis), nothing spills.
  const cut = await page.locator("nsb-sandboxes").evaluate((el) =>
    [...el.shadowRoot!.querySelectorAll<HTMLElement>("tbody td:not(.acts):not(.pk)")]
      .filter((td) => td.scrollWidth > td.clientWidth + 0.5 || [...td.querySelectorAll<HTMLElement>("b, .mono")].some((n) => n.scrollWidth > n.clientWidth + 0.5))
      .map((td) => td.textContent?.trim())
  );
  // What a cut cell measured, and the faces the page has, to tell a layout
  // change from a font that did not load or renders wider on this host.
  const why = await page.locator("nsb-sandboxes").evaluate((el) => {
    const cells = [...el.shadowRoot!.querySelectorAll<HTMLElement>("tbody td:not(.acts):not(.pk)")]
      .filter((td) => td.scrollWidth > td.clientWidth + 0.5)
      .map((td) => {
        const range = document.createRange();
        range.selectNodeContents(td);
        const css = getComputedStyle(td.firstElementChild ?? td);
        return `${td.textContent?.trim()}: text ${range.getBoundingClientRect().width.toFixed(2)} px in a ${td.clientWidth} px cell, ${css.fontWeight} ${css.fontSize} ${css.fontFamily}`;
      });
    const faces = [...document.fonts].map((f) => `${f.family} ${f.weight} ${f.status}`);
    return [...cells, `fonts: ${faces.join(", ")}`].join("\n");
  });
  expect(cut, why).toEqual([]);
  expect(fit.buttons).toBeGreaterThan(6);
  expect(fit.hidden).toEqual([]);
});

// The panel has no count chips: the picker opens from Variables (Enter
// works), Snapshots from the More menu.
test("panel_variables_open_with_the_keyboard", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await expect(drawer.locator(".counts")).toHaveCount(0);
  await expect(drawer.locator(".bar").getByRole("button", { name: "Shell" })).toHaveCount(0);
  const env = drawer.getByRole("button", { name: "Choose variables" });
  await env.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog", { name: "Secrets & variables" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "Secrets & variables" })).toBeHidden();
  await env.focus();
  await page.keyboard.press("Space");
  await expect(page.getByRole("dialog", { name: "Secrets & variables" })).toBeVisible();
});

// A helper with volumes but from before shared ones: the others still work, and
// the page says what is missing.
test("volumes_without_shared_volumes_say_so", async ({ page }) => {
  await openScreen(page, "vol-unshared");
  const view = page.locator("nsb-volumes");
  await expect(view.getByRole("status")).toContainText("has no shared volumes");
  await expect(view.locator("tbody tr")).toHaveCount(3);
});

test("shared_volume_versions_save_and_restore", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  const home = view.getByRole("row", { name: /^Select nanosandbox/ });
  await expect(home).toContainText("Home of nanosandbox");
  await expect(home).toContainText("claude-a3f9c1 writes to it");
  await expect(home).toContainText("2h ago");

  // In use: a version can be saved, none restored.
  await view.getByRole("button", { name: "More for nanosandbox" }).click();
  await page.getByRole("menuitem", { name: "Versions" }).click();
  // (Slotted content is found from the host.)
  await expect(view.getByRole("dialog", { name: "Versions of nanosandbox" })).toBeVisible();
  const sheet = view.locator("nsb-sheet");
  await expect(sheet).toContainText("Stop it to restore a version.");
  await expect(sheet.getByRole("button", { name: /^Restore the version/ })).toHaveCount(3);
  await expect(sheet.getByRole("button", { name: /^Restore the version/ }).first()).toBeDisabled();
  await sheet.getByRole("button", { name: "Save a version" }).click();
  await expect(sheet.locator(".version")).toHaveCount(4);
  await expect(sheet.locator(".version").first()).toContainText("Just now");
  await page.keyboard.press("Escape");
  await expect(view.getByRole("dialog", { name: "Versions of nanosandbox" })).toBeHidden();

  // Free: Restore asks, and the present content is a version then.
  await view.getByRole("button", { name: "More for datasets" }).click();
  await page.getByRole("menuitem", { name: "Versions" }).click();
  await expect(view.getByRole("dialog", { name: "Versions of datasets" })).toBeVisible();
  await sheet.getByRole("button", { name: /^Restore the version/ }).click();
  await expect(view.getByRole("alertdialog", { name: "Restore datasets?" })).toBeVisible();
  const ask = view.locator("nsb-dialog.confirm");
  await expect(ask).toContainText("What it holds now is saved as a version first");
  await ask.getByRole("button", { name: "Restore", exact: true }).click();
  await expect(view.getByRole("alertdialog", { name: "Restore datasets?" })).toBeHidden();
  await expect(sheet.locator(".version")).toHaveCount(2);
});

test("shared_volume_create_copy_and_remove", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await view.locator(".pagehead").getByRole("button", { name: "New volume" }).click();
  const create = view.locator("nsb-dialog.create:not(.copy)");
  await expect(create.getByRole("radio", { name: "Shared" })).toHaveAttribute("aria-checked", "true");
  await create.getByLabel("Name").fill("models");
  await create.getByRole("spinbutton").fill("0");
  await create.getByRole("spinbutton").press("Tab");
  await expect(create.getByRole("button", { name: "Create", exact: true })).toBeDisabled();
  await create.getByRole("spinbutton").fill("8");
  await create.getByRole("button", { name: "Create", exact: true }).click();
  await expect(view.getByRole("row", { name: /^Select models/ })).toContainText("0 MB / 8 GB");

  await view.getByRole("button", { name: "More for models" }).click();
  await page.getByRole("menuitem", { name: "Copy" }).click();
  const copy = view.locator("nsb-dialog.copy");
  await expect(copy.getByLabel("Name")).toHaveValue("models-copy");
  await copy.getByRole("button", { name: "Copy", exact: true }).click();
  await expect(view.getByRole("dialog", { name: "Copy models" })).toBeHidden();
  await expect(view.locator("tbody tr")).toHaveCount(7);

  await view.getByRole("button", { name: "Delete models-copy" }).click();
  const remove = view.locator("nsb-dialog.confirm");
  await expect(remove).toContainText("all its saved versions are deleted");
  await remove.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(view.locator("tbody tr")).toHaveCount(6);
});
