import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

type Page = import("@playwright/test").Page;

const palette = (page: Page) => page.getByRole("dialog", { name: "Command palette" });

/** Open the stub's `ws` screen (Tabs, claude active). */
async function openWorkspace(page: Page): Promise<void> {
  await openScreen(page, "ws");
  await expect(page.locator("nsb-workspace").getByRole("tab", { selected: true })).toContainText("claude");
}

/** Move the keyboard out of the terminal: a click on the Workspace bar's empty edge (no control there). */
async function leaveTerminal(page: Page): Promise<void> {
  await page.locator("nsb-ws-bar").click({ position: { x: 4, y: 4 } });
}

/** Run a slash command the desktop way: `/` (outside a terminal) opens the palette pre-filled; type the rest, ↵. */
async function run(page: Page, line: string): Promise<void> {
  await leaveTerminal(page);
  await page.keyboard.press("/");
  const input = palette(page).getByRole("textbox");
  await expect(input).toHaveValue("/");
  await input.fill(line);
  await input.press("Enter");
  await expect(palette(page)).toBeHidden();
}

test("slash_opens_the_palette_outside_a_terminal_only", async ({ page }) => {
  await openWorkspace(page);
  // The Workspace has no command line.
  await expect(page.locator("nsb-workspace").getByRole("textbox", { name: "Command" })).toHaveCount(0);
  // In the terminal `/` is typed into the shell…
  await page.locator("nsb-pane:visible nsb-terminal").click();
  await page.keyboard.press("/");
  await expect(palette(page)).toBeHidden();
  // …outside it, it opens the palette with `/`.
  await leaveTerminal(page);
  await page.keyboard.press("/");
  await expect(palette(page).getByRole("textbox")).toHaveValue("/");
  // The caret sits after the `/` (the kit field is focused like a native input, nothing selected).
  await page.keyboard.type("k");
  await expect(palette(page).getByRole("textbox")).toHaveValue("/k");
});

test("slash_logs_opens_the_sandbox_logs_tab", async ({ page }) => {
  await openWorkspace(page);
  await run(page, "/logs 20");
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("heading", { name: "claude-a3f9c1" })).toBeVisible();
  await expect(drawer.getByRole("tab", { name: "Logs" })).toHaveAttribute("aria-selected", "true");
  await expect(drawer.getByRole("log")).toContainText("state starting → running");
});

test("slash_discard_asks_before_discarding", async ({ page }) => {
  await openWorkspace(page);
  await run(page, "/discard");
  await expect(page.getByRole("alertdialog", { name: "Discard claude's changes?" })).toBeVisible();
  // The kit's danger dialog; slotted content is read from the host.
  const dialog = page.locator("nsb-cmd-confirm nsb-dialog");
  await expect(dialog.getByRole("list", { name: "Affected" })).toContainText("reset --hard 4e1c2a9");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("alertdialog", { name: "Discard claude's changes?" })).toBeHidden();
  // Esc cancels too.
  await run(page, "/discard");
  await expect(page.getByRole("alertdialog", { name: "Discard claude's changes?" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("alertdialog", { name: "Discard claude's changes?" })).toBeHidden();

  await run(page, "/discard");
  await dialog.getByRole("button", { name: "Discard" }).click();
  await expect(page.locator("nsb-workspace .out")).toContainText("Discarded agent changes (in-guest reset to 4e1c2a9).");
});

test("slash_gc_asks_before_removing_only_the_apps_sandboxes", async ({ page }) => {
  await openWorkspace(page);
  await run(page, "/gc --dry-run");
  const out = page.locator("nsb-workspace .out");
  await expect(out.getByRole("row", { name: /opencode-91aa4e/ })).toBeVisible();
  await expect(out).toContainText("2 other stopped sandboxes not created by this app are left alone (use `nanosb gc`).");

  await run(page, "/gc");
  await expect(page.getByRole("alertdialog", { name: "Remove 1 stopped sandbox?" })).toBeVisible();
  const dialog = page.locator("nsb-cmd-confirm nsb-dialog");
  await expect(dialog.getByRole("list", { name: "Affected" })).toContainText("~/.nanosandbox/sandboxes/opencode-91aa4e");
  await dialog.getByRole("button", { name: "Remove" }).click();
  await expect(page.getByRole("alertdialog", { name: "Remove 1 stopped sandbox?" })).toBeHidden();
  await expect(out.getByRole("row", { name: /opencode-91aa4e/ })).toContainText("Removed.");
});

test("slash_disk_shows_a_table", async ({ page }) => {
  await openWorkspace(page);
  await run(page, "/disk");
  const out = page.locator("nsb-workspace .out");
  await expect(out.getByRole("columnheader", { name: "Size" })).toBeVisible();
  await expect(out.getByRole("row", { name: /sandboxes/ })).toContainText("1.9 GiB");
});
