// Kit overlays trap Tab: a dialog's or sheet's focus never leaves it, in
// either direction, through shadow roots and slotted content. Runs in
// Chromium and WebKit (the macOS WebView), whose Tab order into shadow
// trees differs; the kit moves the focus itself (ui/src/internal/overlay.ts).
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The focused element (looking into shadow roots) is inside `host`. */
function focusInside(host: Locator): Promise<boolean> {
  return host.evaluate((h) => {
    let a: Element | null = document.activeElement;
    while (a?.shadowRoot?.activeElement) a = a.shadowRoot.activeElement;
    for (let n: Node | null = a; n; n = n instanceof ShadowRoot ? n.host : n.parentNode) if (n === h) return true;
    return false;
  });
}

async function staysInside(page: Page, host: Locator, key: "Tab" | "Shift+Tab", presses: number): Promise<void> {
  for (let i = 0; i < presses; i++) {
    await page.keyboard.press(key);
    expect(await focusInside(host), `${key} #${i + 1}`).toBe(true);
  }
}

test("a_confirm_dialog_wraps_tab_both_ways", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await view.getByRole("button", { name: "Kill claude-a3f9c1" }).click();
  const host = view.locator('nsb-dialog.confirm[heading="Kill claude-a3f9c1?"]');
  const cancel = host.getByRole("button", { name: "Cancel" });
  const kill = host.getByRole("button", { name: "Kill" });
  await expect(cancel).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(kill).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(cancel).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(kill).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("alertdialog")).toBeHidden();
});

test("a_sheet_and_a_dialog_nested_in_it_keep_the_focus_inside", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.locator(".bar").getByRole("button", { name: /^Variables/ }).click();
  await expect(page.getByRole("dialog", { name: "Secrets & variables" })).toBeVisible();
  const sheet = drawer.locator("nsb-sheet[open]");
  await expect.poll(() => focusInside(sheet)).toBe(true);
  // More presses than the sheet has stops: the focus wraps, never leaves.
  await staysInside(page, sheet, "Tab", 30);
  await staysInside(page, sheet, "Shift+Tab", 30);
  // A dialog opened from the sheet traps on its own, in its fields' shadow roots too.
  await drawer.locator("nsb-entry-picker").getByRole("button", { name: "New variable" }).click();
  const form = drawer.locator("nsb-entry-picker nsb-store-dialog nsb-dialog");
  await expect.poll(() => focusInside(form)).toBe(true);
  await staysInside(page, form, "Tab", 12);
  await staysInside(page, form, "Shift+Tab", 12);
  await page.keyboard.press("Escape");
  await expect(form).toHaveJSProperty("open", false);
  await expect.poll(() => focusInside(sheet)).toBe(true);
});
