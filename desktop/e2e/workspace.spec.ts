import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The sandbox of the pane whose xterm has the keyboard focus, or null. */
function focusedPane(page: Page): Promise<string | null> {
  return page.evaluate(() => {
    let el: Element | null = document.activeElement;
    let pane: string | null = null;
    while (el) {
      if (el.tagName === "NSB-PANE") pane = (el as HTMLElement & { pane: { sandbox: string } | null }).pane?.sandbox ?? null;
      const inner: Element | null = el.shadowRoot?.activeElement ?? null;
      if (!inner) break;
      el = inner;
    }
    return el?.classList.contains("xterm-helper-textarea") ? pane : null;
  });
}

test("tabs_default_and_switch_to_grid", async ({ page }) => {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  // Tabs is the default: one tab per visible pane (web-preview is hidden), claude active.
  const strip = ws.getByRole("tablist", { name: "Panes" });
  await expect(strip.getByRole("tab")).toHaveText([/claude\s*a3f9c1/, /codex\s*7be210/, /goose\s*c41d08/, /opencode\s*91aa4e/]);
  await expect(strip.getByRole("tab", { selected: true })).toContainText("claude");
  await expect(ws.getByRole("button", { name: "Tabs", pressed: true })).toBeVisible();
  // One pane is shown, full size; the others stay mounted.
  const panes = ws.locator("nsb-pane");
  await expect(panes).toHaveCount(5);
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(1);

  // Clicking a tab shows its pane (and the drawer follows it).
  await strip.getByRole("tab", { name: /codex/ }).click();
  await expect(strip.getByRole("tab", { selected: true })).toContainText("codex");
  await expect(ws.locator("nsb-pane:visible")).toContainText("codex");
  await expect(ws.locator("nsb-ws-drawer")).toContainText("codex · 7be210");

  // Ctrl+Tab goes to the next tab, Ctrl+Shift+Tab back — and the keyboard
  // lands in the shown tab's terminal, so typing (even "/") goes to its shell.
  await page.keyboard.press("Control+Tab");
  await expect(strip.getByRole("tab", { selected: true })).toContainText("goose");
  await expect.poll(() => focusedPane(page)).toBe("goose-c41d08");
  await page.keyboard.press("Control+Shift+Tab");
  await expect(strip.getByRole("tab", { selected: true })).toContainText("codex");
  await expect.poll(() => focusedPane(page)).toBe("codex-7be210");
  await page.keyboard.type("/ls");
  await expect(page.getByRole("dialog", { name: "Command palette" })).toHaveCount(0);

  // Grid: every visible pane tiles, no tab strip.
  await ws.getByRole("button", { name: "Grid", exact: true }).click();
  await expect(strip).toBeHidden();
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(4);
  await expect(ws.getByRole("button", { name: "Grid", pressed: true })).toBeVisible();

  // Layout → Tabs comes back to the tab strip.
  await ws.getByRole("button", { name: "Layout", exact: true }).click();
  await ws.getByRole("menuitemradio", { name: /Tabs/ }).click();
  await expect(strip).toBeVisible();
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(1);
});

test("grid_screen_tiles_the_panes", async ({ page }) => {
  await openScreen(page, "ws-grid");
  const ws = page.locator("nsb-workspace");
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(4);
  await expect(ws.getByRole("tablist", { name: "Panes" })).toHaveCount(0);
});
