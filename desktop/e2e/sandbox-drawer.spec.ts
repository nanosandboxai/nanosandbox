// The Sandboxes drawer at its 420 px minimum (sketch 2c–2c‴), in Chromium
// and WebKit: the one-line header that never moves its buttons for a long
// name, the primary button per state, a stopped sandbox's Last run and file
// log lines, the ••• menu and its keys, and the saved width.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";
import { withMod } from "./support/keys";

/** Open the Sandboxes screen with the drawer at `width` px (the stub's saved width). */
/** It slides in: measure and drag it where it stays. */
async function settled(page: Page): Promise<void> {
  await page.locator("nsb-sandbox-drawer").evaluate((el) => Promise.all(el.getAnimations().map((a) => a.finished)));
}

async function openAt(page: Page, width = 420): Promise<void> {
  await page.setViewportSize({ width: 1180, height: 720 });
  // Only on the first load: a reload keeps what the splitter saved.
  await page.addInitScript((w: number) => {
    if (!window.sessionStorage.getItem("nsb-stub.sandboxes_drawer_width")) window.sessionStorage.setItem("nsb-stub.sandboxes_drawer_width", String(w));
  }, width);
  await openScreen(page, "sb", "overview");
  await expect(page.locator("nsb-sandbox-drawer").getByRole("heading", { name: "claude-a3f9c1" })).toBeVisible();
  await settled(page);
}

/** Close the open panel (it lies over the table), then open the one of `name`. */
async function select(page: Page, name: string): Promise<void> {
  await page.locator("nsb-sandbox-drawer").getByRole("button", { name: "Close" }).click();
  await page.locator("nsb-sandboxes").getByRole("row", { name: new RegExp(name) }).click();
  await expect(page.locator("nsb-sandbox-drawer h3")).toHaveText(name);
}

/** The header's line-1 boxes: the name, every action, ••• and ×. */
function headerBoxes(page: Page) {
  return page.locator("nsb-sandbox-drawer").evaluate((el) => {
    const root = el.shadowRoot!;
    const box = (n: Element) => {
      const r = n.getBoundingClientRect();
      return { left: Math.round(r.left), right: Math.round(r.right), width: Math.round(r.width), top: Math.round(r.top), height: Math.round(r.height) };
    };
    const h3 = root.querySelector<HTMLElement>("h3")!;
    return {
      drawer: Math.round(el.getBoundingClientRect().width),
      edge: Math.round(el.getBoundingClientRect().right),
      name: { ...box(h3), scroll: h3.scrollWidth, client: h3.clientWidth, lines: Math.round(h3.getBoundingClientRect().height / parseFloat(getComputedStyle(h3).lineHeight || "20")) },
      buttons: [...root.querySelectorAll(".acts > *, .l1 > .x")].map(box)
    };
  });
}

test("long_name_truncates_and_buttons_keep_place_at_420", async ({ page }) => {
  await openAt(page);
  const before = await headerBoxes(page);
  expect(before.drawer).toBe(420);
  // The same sandbox with a long name (the sketch's 2c‴ cell).
  const long = "opencode-91aa4e-feature-branch-with-a-long-name";
  await page.locator("nsb-shell").evaluate((el, name) => {
    const shell = el as HTMLElement & { sandboxes: { name: string }[] };
    shell.sandboxes = shell.sandboxes.map((r) => (r.name === "claude-a3f9c1" ? { ...r, name } : r));
  }, long);
  await page.locator("nsb-sandboxes").evaluate((el, name) => ((el as HTMLElement & { selected: string | null }).selected = name), long);
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.locator("h3")).toHaveAttribute("title", "opencode-91aa4e-feature-branch-with-a-long-name");
  await settled(page);
  const after = await headerBoxes(page);
  // Cut with an ellipsis on one line; Open terminal, Restart, Stop, ••• and × keep their size and place.
  expect(after.name.scroll).toBeGreaterThan(after.name.client);
  expect(after.name.height).toBe(before.name.height);
  expect(after.buttons).toEqual(before.buttons);
  expect(after.buttons.every((b) => b.right <= before.edge)).toBe(true);
  // Every button sits on the name's line.
  const mid = after.name.top + after.name.height / 2;
  for (const b of after.buttons) expect(Math.abs(b.top + b.height / 2 - mid)).toBeLessThanOrEqual(2);
});

test("seven_tabs_with_counts_fit_on_one_line_at_420", async ({ page }) => {
  // As the sketch: claude-a3f9c1 also uses sentry, which needs Connect (the MCP tab's dot).
  await page.addInitScript(() => (window.__NSB_MCP_SANDBOX_PICKS__ = { picked: ["0000000000000d02"], excluded: [] }));
  await openAt(page);
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("tab")).toHaveCount(7);
  await expect(drawer.getByRole("tab", { name: /MCP/ }).locator(".dot")).toHaveAttribute("aria-label", "1 server needs Connect");
  const fit = await drawer.evaluate((d) => {
    const list = d.shadowRoot!.querySelector("nsb-tabs")!.shadowRoot!.querySelector<HTMLElement>('[role="tablist"]')!;
    return { scroll: list.scrollWidth, client: list.clientWidth };
  });
  expect(fit.scroll).toBeLessThanOrEqual(fit.client);
});

test("header_primary_follows_state_at_420", async ({ page }) => {
  await openAt(page);
  const drawer = page.locator("nsb-sandbox-drawer");
  const acts = drawer.locator(".acts");
  await expect(acts.locator("nsb-button.primary")).toHaveText("Open terminal");
  await expect(acts.getByRole("button", { name: "Restart claude-a3f9c1" })).toBeVisible();
  await expect(acts.getByRole("button", { name: "Stop claude-a3f9c1" })).toBeVisible();
  await expect(drawer.locator(".stl")).toContainText("Running");
  await expect(drawer.locator(".stl")).toContainText("up 14 min");
  // Kill stays on the table row and the palette, not in the drawer.
  await expect(drawer.getByRole("button", { name: /^Kill/ })).toHaveCount(0);

  await select(page, "goose-c41d08");
  // Open terminal while it starts (the pane waits for the boot), then Stop.
  await expect(acts.locator("nsb-button.primary")).toHaveText("Open terminal");
  // The boot phase from state.json (sandbox_boot_phase).
  await expect(drawer.locator(".stl")).toContainText("Starting microVM");
  await expect(acts.locator("nsb-button.second")).toHaveText("Stop");

  await select(page, "opencode-91aa4e");
  await expect(acts.locator("nsb-button.primary")).toHaveText("Start");
  await expect(acts.locator("nsb-icon-button.ia")).toHaveCount(0);
});

test("stopped_shows_last_run_and_file_logs_at_420", async ({ page }) => {
  await openAt(page);
  await select(page, "opencode-91aa4e");
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.locator(".stl")).toContainText("Stopped");
  await expect(drawer.locator(".stl")).toContainText("exit 0");
  const overview = drawer.locator("nsb-sandbox-overview");
  await expect(overview.getByRole("region", { name: "Last run" })).toContainText("1 h 12 min");
  await expect(overview.locator(".mx")).toHaveCount(0);
  const logs = overview.locator(".logs");
  await expect(logs).toContainText("state running → stopped (exit 0)");
  // The file's line without a time has no time column.
  await expect(logs).toContainText(/^supervisor log opened/);
  await expect(logs).not.toContainText(/1970|--:--/);
  await overview.getByRole("button", { name: "Open Logs tab" }).click();
  await expect(drawer.getByRole("tab", { name: "Logs" })).toHaveAttribute("aria-selected", "true");
});

test("log_read_failure_is_muted_with_try_again_at_420", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_LOG_READ_FAILS__ = 1));
  await openAt(page);
  const overview = page.locator("nsb-sandbox-drawer nsb-sandbox-overview");
  const box = overview.locator(".logs.none");
  await expect(box).toContainText("Couldn't read the log.");
  await expect(box).toHaveAttribute("title", /Permission denied/);
  await expect(overview.getByRole("alert")).toHaveCount(0);
  await expect(page.locator("nsb-app-toaster nsb-toast")).toHaveCount(0);
  await box.getByRole("button", { name: "Try again" }).click();
  await expect(overview.locator(".logs")).toContainText("state starting → running");
});

test("menu_keys_and_items_at_420", async ({ page }) => {
  await openAt(page);
  const drawer = page.locator("nsb-sandbox-drawer");
  // ⌘. (Ctrl+Shift+. off macOS) opens ••• from anywhere in the drawer.
  await drawer.locator("h3").click();
  await drawer.getByRole("tab", { name: "Overview" }).focus();
  await page.keyboard.press(await withMod(page, "Period"));
  const menu = page.getByRole("menu", { name: "Actions for claude-a3f9c1" });
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("menuitem")).toHaveText(["Snapshot", "Fork", "Recreate", "Copy name", "Reveal folder", "Remove"]);
  // Esc closes the menu first, the drawer on a second Esc.
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(drawer.locator("h3")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("nsb-sandbox-drawer")).toHaveCount(0);
  await expect(page.locator("nsb-sandboxes").getByRole("row", { name: /claude-a3f9c1/ })).toBeFocused();
});

test("remove_asks_with_the_safe_flow_wording", async ({ page }) => {
  await openAt(page);
  const drawer = page.locator("nsb-sandbox-drawer");
  await drawer.getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Remove" }).click();
  const dialog = page.getByRole("alertdialog", { name: "Remove claude-a3f9c1?" });
  await expect(dialog).toBeVisible();
  await expect(page.locator("nsb-sandboxes nsb-dialog.confirm")).toContainText("It is stopped first.");
  await expect(page.locator("nsb-sandboxes nsb-dialog.confirm").getByRole("button", { name: "Stop and remove" })).toBeVisible();
  await expect(page.locator("nsb-sandboxes nsb-dialog.confirm").getByRole("button", { name: "Cancel" })).toBeFocused();
});

test("width_drag_is_saved_and_restored", async ({ page }) => {
  await openAt(page, 440);
  const split = page.getByRole("separator", { name: "Resize details" });
  const box = (await split.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 - 80, box.y + box.height / 2, { steps: 5 });
  await page.mouse.up();
  await expect.poll(() => page.evaluate(() => window.__NSB_SB_DRAWER_WIDTHS__ ?? [])).toEqual([520]);
  // After a restart (reload) the drawer opens at the saved width.
  await page.reload();
  await expect(page.locator("nsb-sandbox-drawer").getByRole("heading", { name: "claude-a3f9c1" })).toBeVisible();
  await expect.poll(() => page.locator("nsb-sandbox-drawer").evaluate((el) => Math.round(el.getBoundingClientRect().width))).toBe(520);
});

// A sandbox that works on its own disk (Windows, 2c⁗″ / 2c⁗‴), all saved: neither
// Recreate nor Remove goes on before the user has read what no save brings.
test("own_disk_recreate_and_remove_ask_first", async ({ page }) => {
  await openScreen(page, "sb");
  const name = "opencode-91aa4e";
  await page.evaluate((n) => (window.__NSB_DISK_SAVED__ = n), name);
  const view = page.locator("nsb-sandboxes");
  const recreate = async () => {
    await page.getByRole("button", { name: /^More actions/ }).click();
    await page.getByRole("menuitem", { name: "Recreate" }).click();
  };
  await view.getByRole("row", { name: /opencode-91aa4e/ }).click();
  await recreate();
  const dialog = page.getByRole("alertdialog", { name: `Recreate ${name}?` });
  const confirm = view.locator("nsb-dialog.confirm");
  await expect(dialog).toBeVisible();
  await expect(confirm).toContainText("git ignores");
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_RECREATED__ ?? [])).toEqual([]);
  await recreate();
  await expect(confirm).toContainText("git ignores");
  const shown = await confirm.innerText();
  await page.getByRole("button", { name: "Recreate anyway" }).click();
  // Given up is what the dialog said, in those words: nothing that came up since.
  await expect.poll(() => page.evaluate(() => window.__NSB_RECREATED__)).toEqual([{ name, discard: expect.stringContaining("git ignores") }]);
  const [sent] = await page.evaluate(() => window.__NSB_RECREATED__ as { discard: string }[]);
  expect(shown).toContain(sent.discard);

  await view.evaluate((el: HTMLElementTagNameMap["nsb-sandboxes"], n) => el.requestAction(n, "remove"), name);
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Remove", exact: true }).click();
  await expect(page.getByRole("alertdialog", { name: `Remove ${name} and its disk?` })).toBeVisible();
  await expect(confirm).toContainText("refs/nanosb/a1b2c3d4");
  await expect(view.getByRole("row", { name: /opencode-91aa4e/ })).toBeVisible();
  await page.getByRole("button", { name: "Remove anyway" }).click();
  await expect(view.getByRole("row", { name: /opencode-91aa4e/ })).toHaveCount(0);
});
