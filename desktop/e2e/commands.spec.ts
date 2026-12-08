import { expect, test } from "@playwright/test";

type Page = import("@playwright/test").Page;

const footer = (page: Page) => page.locator("nsb-workspace").getByRole("textbox", { name: "Command" });

/** Open the `ws` mock screen; it pre-fills "/zoom" (sketch parity) once loaded. */
async function openWorkspace(page: Page): Promise<void> {
  await page.goto("/?mock=ws");
  await expect(footer(page)).toHaveValue("/zoom");
}

/** Type a slash command into the Workspace footer and run it. */
async function run(page: Page, line: string): Promise<void> {
  const input = footer(page);
  await input.fill(line);
  await input.press("Enter");
}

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
  const dialog = page.getByRole("alertdialog", { name: "Discard claude's changes?" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("list", { name: "Affected" })).toContainText("reset --hard 4e1c2a9");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();

  await run(page, "/discard");
  await page.getByRole("alertdialog", { name: "Discard claude's changes?" }).getByRole("button", { name: "Discard" }).click();
  await expect(page.locator("nsb-workspace .out")).toContainText("Discarded agent changes (in-guest reset to 4e1c2a9).");
});

test("slash_gc_asks_before_removing_only_the_apps_sandboxes", async ({ page }) => {
  await openWorkspace(page);
  await run(page, "/gc --dry-run");
  const out = page.locator("nsb-workspace .out");
  await expect(out.getByRole("row", { name: /opencode-91aa4e/ })).toBeVisible();
  await expect(out).toContainText("2 other stopped sandboxes not created by this app are left alone (use `nanosb gc`).");

  await run(page, "/gc");
  const dialog = page.getByRole("alertdialog", { name: "Remove 1 stopped sandbox?" });
  await expect(dialog.getByRole("list", { name: "Affected" })).toContainText("~/.nanosandbox/sandboxes/opencode-91aa4e");
  await dialog.getByRole("button", { name: "Remove" }).click();
  await expect(dialog).toBeHidden();
  await expect(out.getByRole("row", { name: /opencode-91aa4e/ })).toContainText("Removed.");
});

test("slash_disk_shows_a_table", async ({ page }) => {
  await openWorkspace(page);
  await run(page, "/disk");
  const out = page.locator("nsb-workspace .out");
  await expect(out.getByRole("columnheader", { name: "Size" })).toBeVisible();
  await expect(out.getByRole("row", { name: /sandboxes/ })).toContainText("1.9 GiB");
});
