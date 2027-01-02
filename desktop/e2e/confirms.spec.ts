// Every destructive confirm is the kit's danger dialog (nsb-dialog
// tone="danger", an alertdialog): the same wording as before, Cancel first
// (focused when it opens), Esc and Cancel close without acting, the solid
// confirm acts. Slotted content (the body, the buttons) is not inside the
// kit's <dialog>, so it is read from the host.
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The alertdialog `name`, and its kit host under `scope`. */
function confirm(page: Page, scope: Locator, name: string) {
  return { dialog: page.getByRole("alertdialog", { name }), host: scope.locator(`nsb-dialog.confirm[heading="${name}"]`) };
}

/** Esc closes it, Cancel closes it, Cancel has the focus when it opens. */
async function cancels(page: Page, open: () => Promise<void>, c: ReturnType<typeof confirm>): Promise<void> {
  await open();
  await expect(c.dialog).toBeVisible();
  await expect(c.host.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(c.dialog).toBeHidden();
  await open();
  await c.host.getByRole("button", { name: "Cancel" }).click();
  await expect(c.dialog).toBeHidden();
}

test("sandboxes_kill_and_prune_confirm_in_the_kit_dialog", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  const kill = confirm(page, view, "Kill claude-a3f9c1?");
  const askKill = () => view.getByRole("button", { name: "Kill claude-a3f9c1" }).click();
  await cancels(page, askKill, kill);
  await askKill();
  await expect(kill.host).toContainText("The sandbox is stopped immediately without a graceful shutdown.");
  await expect(kill.host).toHaveAttribute("tone", "danger");
  // Keyboard: Tab from Cancel to Kill, Enter confirms.
  await page.keyboard.press("Tab");
  await expect(kill.host.getByRole("button", { name: "Kill" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(kill.dialog).toBeHidden();

  await expect(view.getByRole("row", { name: /claude-a3f9c1/ })).toContainText("exited 137");
  const prune = confirm(page, view, "Delete 2 stopped sandboxes?");
  const askPrune = () => view.getByRole("button", { name: "Delete stopped" }).click();
  await cancels(page, askPrune, prune);
  await askPrune();
  await expect(prune.host).toContainText("This cannot be undone.");
  await prune.host.getByRole("button", { name: "Delete" }).click();
  await expect(prune.dialog).toBeHidden();
});

test("sandboxes_remove_confirms_in_the_kit_dialog", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  const c = confirm(page, view, "Delete opencode-91aa4e?");
  const ask = () => view.getByRole("button", { name: "Delete opencode-91aa4e" }).click();
  await cancels(page, ask, c);
  await expect(view.getByRole("row", { name: /opencode-91aa4e/ })).toHaveCount(1);
  await ask();
  // Sketch 2c″'s wording; a stopped sandbox is not "stopped first".
  await expect(c.host).toContainText("It is deleted with its state.");
  await expect(c.host).toContainText("This cannot be undone.");
  await expect(c.host).not.toContainText("It is stopped first.");
  await expect(c.host).toHaveAttribute("tone", "danger");
  await c.host.getByRole("button", { name: "Delete" }).click();
  await expect(c.dialog).toBeHidden();
  // The stub dropped the row on `sandbox_action remove`: a reload shows it gone.
  await page.evaluate(() => document.querySelector("nsb-shell")?.loadSandboxes());
  await expect(view.getByRole("row", { name: /opencode-91aa4e/ })).toHaveCount(0);
});

test("secrets_delete_confirms_in_the_kit_dialog", async ({ page }) => {
  await openScreen(page, "secrets");
  const view = page.locator("nsb-secrets");
  const row = view.getByRole("button", { name: "Delete work-openai" });
  const c = confirm(page, view, "Delete work-openai?");
  await cancels(page, () => row.click(), c);
  await row.click();
  await expect(c.host).toHaveAttribute("tone", "danger");
  await c.host.getByRole("button", { name: "Delete" }).click();
  await expect(c.dialog).toBeHidden();
});

test("workspace_kill_confirms_in_the_kit_dialog", async ({ page }) => {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const drawer = ws.locator("nsb-ws-drawer");
  const ask = async () => {
    await drawer.getByRole("button", { name: /^More actions for / }).click();
    await page.getByRole("menuitem", { name: "Kill" }).click();
  };
  const c = confirm(page, ws, "Kill claude?");
  await cancels(page, ask, c);
  await ask();
  await expect(c.host).toContainText("Work in its project clone is committed and fetched back to the project");
  await c.host.getByRole("button", { name: "Kill" }).click();
  await expect(c.dialog).toBeHidden();
  // The kill card (killedNotice): "Killed" with the sandbox as its subject.
  const toast = page.locator("nsb-toaster nsb-toast");
  await expect(toast).toContainText("Killed");
  await expect(toast).toContainText("claude-a3f9c1");
});

test("a_kill_that_cannot_save_offers_to_keep_the_clone", async ({ page }) => {
  await openScreen(page, "ws");
  await page.evaluate(() => (window.__NSB_UNSAVED__ = "the project repo cannot be opened. Its pane and its clone (/c/5f1c/a3f9c1e0) were kept."));
  const ws = page.locator("nsb-workspace");
  const panes = ws.locator("nsb-pane");
  await expect(panes.first()).toBeVisible();
  const before = await panes.count();
  await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
  await page.getByRole("menuitem", { name: "Kill" }).click();
  await ws.locator("nsb-dialog.confirm").getByRole("button", { name: "Kill" }).click();
  const keep = confirm(page, ws, "Close claude without saving its work?");
  await expect(keep.dialog).toBeVisible();
  await expect(keep.host).toContainText("/c/5f1c/a3f9c1e0");
  await expect(panes).toHaveCount(before);
  await keep.host.getByRole("button", { name: "Close pane" }).click();
  await expect(keep.dialog).toBeHidden();
  await expect(panes).toHaveCount(before - 1);
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("nanosb cleanup --clone /c/5f1c/a3f9c1e0");
});

// The user's case: Start pressed on a stopped row; the core's Restart answers
// only once the sandbox runs, so while it boots the row reads Starting with
// the action still in flight. The state decides, not the click: Open terminal
// and Kill are on, and Open terminal opens the pane, which follows the boot.
test("open_terminal_stays_on_while_a_start_is_in_flight", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_BOOT_WHILE_HELD__ = true;
  });
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await page.evaluate(() => (window.__NSB_HOLD_ACTIONS__ = true));
  await view.getByRole("button", { name: "Restart opencode-91aa4e" }).click();
  const row = view.locator("tr", { hasText: "opencode-91aa4e" });
  await expect(row.locator(".st")).toContainText("Starting");
  const open = row.getByRole("button", { name: "Open terminal opencode-91aa4e" });
  await expect(open).toBeEnabled();
  await expect(row.getByRole("button", { name: "Kill opencode-91aa4e" })).toBeEnabled();
  await open.click();
  const pane = page.getByRole("region", { name: /^opencode/ });
  await expect(pane.locator(".st.now")).toContainText("Checking resources");
  await page.evaluate(() => (window.__NSB_HOLD_ACTIONS__ = false));
});

test("sandbox_row_restart_shows_a_spinner_until_it_settles", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await page.evaluate(() => (window.__NSB_HOLD_ACTIONS__ = true));
  await view.getByRole("button", { name: "Restart opencode-91aa4e" }).click();
  const busy = view.getByRole("button", { name: "Restarting opencode-91aa4e" });
  await expect(busy).toBeDisabled();
  await expect(busy).toHaveAttribute("aria-busy", "true");
  await expect(busy.locator("nsb-progress")).toHaveCount(1);
  await expect(view.getByRole("button", { name: "Delete opencode-91aa4e" })).toBeDisabled();
  // A starting row shows a spinner with its status; Open terminal (the pane
  // waits for the boot) and Kill stay available, in that order.
  const goose = view.locator("tr", { hasText: "goose-c41d08" });
  await expect(goose.locator(".st nsb-progress")).toHaveCount(1);
  await expect(goose.locator(".rowact button")).toHaveCount(2);
  await expect(goose.locator(".rowact button").first()).toHaveAccessibleName("Open terminal goose-c41d08");
  await expect(goose.getByRole("button", { name: "Open terminal goose-c41d08" })).toBeEnabled();
  await expect(goose.getByRole("button", { name: "Kill goose-c41d08" })).toBeEnabled();
  await page.evaluate(() => (window.__NSB_HOLD_ACTIONS__ = false));
  // Answered: it starts, then runs; the row's state has taken over from the click.
  const row = view.locator("tr", { hasText: "opencode-91aa4e" });
  await expect(busy).toHaveCount(0);
  await expect(row.locator(".st")).toHaveText("running");
  await expect(row.getByRole("button", { name: "Pause opencode-91aa4e" })).toBeEnabled();
});
