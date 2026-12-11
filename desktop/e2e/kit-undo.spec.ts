// Native undo in kit fields after the kit filtered an insert (a refused key,
// a filtered paste or insert), in Chromium: the kit inserts what is left
// through execCommand("insertText"), so ⌘Z / Ctrl+Z steps back. WebKit
// (the macOS WebView) runs the same path; happy-dom has no execCommand and
// takes the direct fallback (ui/tests/field-kinds.test.ts).
import { expect, test, type Page } from "@playwright/test";

async function field(page: Page) {
  await page.goto("/e2e/fixtures/kit-form.html");
  await expect(page.locator("body")).toHaveAttribute("data-ready", "true");
  const input = page.getByRole("textbox", { name: "cpus" });
  await input.click();
  return input;
}

test("undo_after_a_filtered_insert", async ({ page }) => {
  const input = await field(page);
  await page.keyboard.type("12");
  await expect(input).toHaveValue("12");
  // A multi-character insert with letters: the digits go in, the note says why.
  await page.keyboard.insertText("3a4");
  await expect(input).toHaveValue("1234");
  await expect(page.locator("#cpus")).toContainText("Some characters were left out");
  await page.keyboard.press("ControlOrMeta+z");
  await expect(input).toHaveValue("12");
});

test("undo_after_a_filtered_paste", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const input = await field(page);
  await page.keyboard.type("7");
  await page.evaluate(() => navigator.clipboard.writeText("8 GB"));
  await page.keyboard.press("ControlOrMeta+v");
  await expect(input).toHaveValue("78");
  await page.keyboard.press("ControlOrMeta+z");
  await expect(input).toHaveValue("7");
});

test("a_filtered_insert_never_takes_the_focus_back", async ({ page }) => {
  const input = await field(page);
  // The filtered rest goes in one task later; the field lost the focus meanwhile.
  await page.evaluate(() => {
    document.execCommand("insertText", false, "3a4");
    const active = document.activeElement;
    if (active instanceof HTMLElement) active.blur();
  });
  await expect(input).toHaveValue("34");
  await expect(input).not.toBeFocused();
});

test("undo_still_works_after_a_refused_key", async ({ page }) => {
  const input = await field(page);
  await page.keyboard.type("42");
  await page.keyboard.type("x");
  await expect(input).toHaveValue("42");
  await page.keyboard.press("ControlOrMeta+z");
  await expect(input).not.toHaveValue("42");
});
