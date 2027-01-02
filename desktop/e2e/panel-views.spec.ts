// The views in the bar of a panel (Agent, Shell, Files, Logs) and the title
// icons of the side panel, on the test-only IPC stub.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

async function open(page: Page, width = 1400) {
  await page.setViewportSize({ width, height: 820 });
  await openScreen(page, "ws");
  const pane = page.locator('nsb-pane[data-id="1"]');
  await expect(pane.getByRole("button", { name: "Agent", exact: true, pressed: true })).toBeVisible();
  return pane;
}

test("a_panel_shows_its_shell_files_and_logs", async ({ page }) => {
  const pane = await open(page);
  const view = (name: string) => pane.getByRole("button", { name, exact: true });
  // Icons at every width: the names are for a screen reader and in the tooltips.
  const views = pane.getByRole("group", { name: "View" }).getByRole("button");
  await expect(views).toHaveText(["", "", "", ""]);
  expect(await views.evaluateAll((all) => all.map((b) => [b.getAttribute("aria-label"), b.getAttribute("title")]))).toEqual(["Agent", "Shell", "Files", "Logs"].map((v) => [v, v]));
  const agent = pane.locator("nsb-terminal:not(.shell)");
  await view("Shell").click();
  await expect(pane.locator("nsb-terminal.shell")).toBeVisible();
  await expect(agent).toBeHidden();
  // The keys go to the shell.
  await expect(pane.locator("nsb-terminal.shell textarea")).toBeFocused();
  await view("Files").click();
  await expect(pane.locator("nsb-drawer-files")).toContainText("workspace/");
  // The shell keeps its session meanwhile.
  await expect(pane.locator("nsb-terminal.shell")).toHaveCount(1);
  await view("Logs").click();
  await expect(pane.getByRole("log", { name: /^Logs of/ })).toBeVisible();
  await view("Agent").click();
  await expect(agent).toBeVisible();
  await expect(agent.locator("textarea")).toBeFocused();
});

test("a_sandbox_of_this_computer_has_a_laptop_in_its_tab_its_bar_and_its_details", async ({ page }) => {
  const pane = await open(page);
  const tab = page.locator("nsb-ws-tabs").getByRole("tab").first();
  await expect(tab.getByRole("img", { name: /^This (Mac|computer)$/ })).toBeVisible();
  await expect(tab).toHaveAttribute("title", /^claude-a3f9c1 on this (Mac|computer)$/);
  // The keyboard's tooltip is the tab's: the icon is no stop of its own.
  await tab.focus();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Shift+Tab");
  await expect(page.locator("nsb-title-tooltips").getByRole("tooltip")).toContainText(/on this (Mac|computer)/);
  const details = page.locator("nsb-ws-drawer nsb-panel-details");
  await details.getByRole("button", { name: /^Details/ }).click();
  await expect(details.locator("dt").first()).toHaveText("Runs in");
  await expect(details.locator("dd").first().getByRole("img", { name: /^This (Mac|computer)$/ })).toBeVisible();
  await expect(details.locator("dd").first()).toHaveText("");
  await page.locator("nsb-workspace").getByRole("button", { name: "Grid", exact: true }).click();
  await expect(pane.locator(".ph").getByRole("img", { name: /^This (Mac|computer)$/ })).toBeVisible();
});

test("a_narrow_panel_keeps_the_views_inside_its_bar", async ({ page }) => {
  await open(page, 1180);
  await page.locator("nsb-workspace").getByRole("button", { name: "Grid", exact: true }).click();
  for (const pane of await page.locator("nsb-pane:visible").all()) {
    const [bar, more] = [await pane.locator(".ph").boundingBox(), await pane.getByRole("button", { name: "More", exact: true }).boundingBox()];
    expect(more!.x + more!.width).toBeLessThanOrEqual(bar!.x + bar!.width);
  }
});

test("a_very_narrow_panel_keeps_its_name_and_has_the_views_in_its_menu", async ({ page }) => {
  await open(page, 1060);
  await page.locator("nsb-workspace").getByRole("button", { name: "Grid", exact: true }).click();
  const pane = page.locator('nsb-pane[data-id="1"]');
  await expect(pane.locator(".views")).toBeHidden();
  for (const p of await page.locator("nsb-pane:visible").all()) {
    // The whole name, and the last button inside the bar.
    expect(await p.locator(".ph .n").evaluate((n) => n.scrollWidth <= n.clientWidth)).toBe(true);
    const [bar, more] = [await p.locator(".ph").boundingBox(), await p.getByRole("button", { name: "More", exact: true }).boundingBox()];
    expect(more!.x + more!.width).toBeLessThanOrEqual(bar!.x + bar!.width);
  }
  const more = pane.getByRole("button", { name: "More", exact: true });
  await more.click();
  await expect(pane.getByRole("menuitemradio")).toHaveText(["Agent", "Shell", "Files", "Logs"]);
  await expect(pane.getByRole("menuitemradio", { name: "Agent" })).toBeChecked();
  await pane.getByRole("menuitemradio", { name: "Files" }).click();
  await expect(pane.locator(".menu")).toHaveCount(0);
  await expect(pane.locator("nsb-drawer-files")).toContainText("workspace/");
  await more.click();
  await expect(pane.getByRole("menuitemradio", { name: "Files" })).toBeChecked();
});

test("a_stopped_sandbox_offers_start_in_the_shell_view", async ({ page }) => {
  const pane = await open(page);
  await pane.getByRole("button", { name: "Shell", exact: true }).click();
  const panel = page.locator("nsb-ws-drawer");
  await panel.getByRole("button", { name: /^Stop / }).click();
  await panel.locator("nsb-dialog.confirm").getByRole("button", { name: "Stop", exact: true }).click();
  await expect(pane.getByRole("button", { name: "Start", exact: true })).toBeVisible();
  await expect(pane.locator("nsb-terminal.shell")).toHaveCount(0);
  // The side panel has Start and Delete then.
  await expect(panel.locator(".acts").getByRole("button")).toHaveCount(2);
  await panel.getByRole("button", { name: /^Start / }).click();
  await expect(pane.locator("nsb-terminal.shell")).toBeVisible();
});

test("pause_and_delete_from_the_title_of_the_side_panel", async ({ page }) => {
  const pane = await open(page);
  const panel = page.locator("nsb-ws-drawer");
  const name = "claude-a3f9c1";
  await panel.getByRole("button", { name: `Pause ${name}` }).click();
  await expect(pane.locator(".paused .head")).toHaveText("Paused");
  await panel.getByRole("button", { name: `Resume ${name}` }).click();
  await expect(pane.locator(".paused")).toHaveCount(0);
  await panel.getByRole("button", { name: `Delete ${name}` }).click();
  await expect(panel.getByRole("alertdialog", { name: `Delete ${name}?` })).toBeVisible();
  const dialog = panel.locator(`nsb-dialog.confirm[heading="Delete ${name}?"]`);
  await expect(dialog).toContainText("It is stopped first.");
  await dialog.getByRole("button", { name: "Stop and delete" }).click();
  await expect(dialog).not.toHaveAttribute("open");
  expect(await page.evaluate(() => window.__NSB_REMOVED__)).toEqual([name]);
});

test("details_say_what_the_sandbox_is_made_of", async ({ page }) => {
  await open(page);
  const details = page.locator("nsb-ws-drawer nsb-panel-details");
  await details.getByRole("button", { name: /^Details/ }).click();
  await expect(details.locator("dl")).toContainText("Custom (2 vCPU, 2 GB)");
  await expect(details.locator("dl")).toContainText("claude-a3f9c1");
});
