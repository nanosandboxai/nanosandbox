// Native undo in kit fields after the kit filtered an insert (a refused key,
// a filtered paste or insert): the kit inserts what is left through
// execCommand("insertText"), so ⌘Z / Ctrl+Z steps back. Runs in Chromium and
// WebKit (the macOS WebView); happy-dom has no execCommand and takes the
// direct fallback (ui/tests/field-kinds.test.ts).
//
// Playwright's WebKit keeps every edit of a test in one undo group (its
// synthetic keys never close one: even typing split by an arrow key undoes
// at once), so there the undo tests check that the kit's insert is on the
// undo stack (⌘Z takes it out, ⌘⇧Z brings it back), not where a step ends.
import { expect, test, type Locator, type Page } from "@playwright/test";

async function field(page: Page) {
  await page.goto("/e2e/fixtures/kit-form.html");
  await expect(page.locator("body")).toHaveAttribute("data-ready", "true");
  const input = page.getByRole("textbox", { name: "cpus" });
  await input.click();
  return input;
}

/** ⌘Z steps back to `before` (Chromium); in WebKit it takes `after` out and ⌘⇧Z redoes it. */
async function undoesTo(page: Page, input: Locator, before: string, after: string, webkit: boolean): Promise<void> {
  await page.keyboard.press("ControlOrMeta+z");
  if (!webkit) return expect(input).toHaveValue(before);
  await expect(input).not.toHaveValue(after);
  await page.keyboard.press("ControlOrMeta+Shift+z");
  await expect(input).toHaveValue(after);
}

/** Put `text` on the clipboard the user's way: select it in a field, ⌘C. */
async function copy(page: Page, text: string): Promise<void> {
  const note = page.getByRole("textbox", { name: "note" });
  await note.fill(text);
  await note.selectText();
  await page.keyboard.press("ControlOrMeta+c");
}

test("undo_after_a_filtered_insert", async ({ page, browserName }) => {
  const input = await field(page);
  await page.keyboard.type("12");
  await expect(input).toHaveValue("12");
  // A multi-character insert with letters: the digits go in, the note says why.
  await page.keyboard.insertText("3a4");
  await expect(input).toHaveValue("1234");
  await expect(page.locator("#cpus")).toContainText("Some characters were left out");
  await undoesTo(page, input, "12", "1234", browserName === "webkit");
});

test("undo_after_a_filtered_paste", async ({ page, browserName }) => {
  await page.goto("/e2e/fixtures/kit-form.html");
  await expect(page.locator("body")).toHaveAttribute("data-ready", "true");
  await copy(page, "8 GB");
  const input = page.getByRole("textbox", { name: "cpus" });
  await input.click();
  await page.keyboard.type("7");
  await page.keyboard.press("ControlOrMeta+v");
  await expect(input).toHaveValue("78");
  await expect(page.locator("#cpus")).toContainText("Some characters were left out");
  await undoesTo(page, input, "7", "78", browserName === "webkit");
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

// A decimal takes a pasted `,` as its separator (2,5 → 2.5) and keeps one.
test("a_decimal_takes_a_pasted_comma_as_the_separator", async ({ page }) => {
  await page.goto("/e2e/fixtures/kit-form.html");
  await expect(page.locator("body")).toHaveAttribute("data-ready", "true");
  await copy(page, "2,5");
  const input = page.getByRole("textbox", { name: "memory" });
  await input.click();
  await page.keyboard.press("ControlOrMeta+v");
  await expect(input).toHaveValue("2.5");
  // A second separator, typed or pasted, is refused.
  await page.keyboard.type(",");
  await expect(input).toHaveValue("2.5");
  await page.keyboard.press("ControlOrMeta+v");
  await expect(input).toHaveValue("2.525");
  await expect(page.locator("#memory")).toContainText("Some characters were left out (digits and one . only)");
});

// A drop goes in at the drop point, not the old caret: the engine moves the
// selection there before `beforeinput` (insertFromDrop; a text control has
// no target ranges), so the filtered rest lands where the text was dropped.
// A real mouse drag (Playwright's dragTo) from a draggable "5x6" source.
test("a_filtered_drop_lands_at_the_drop_point", async ({ page }) => {
  const input = await field(page);
  await page.keyboard.type("1111111111");
  const box = await input.boundingBox();
  if (!box) throw new Error("no field box");
  // Just after the first digit (the caret is at the end): the boundary
  // between the first two digits, measured in the field's own font (its
  // fallback monospace differs by OS, so no fixed offset lands there).
  const x = await input.evaluate((el) => {
    const css = getComputedStyle(el);
    const ctx = document.createElement("canvas").getContext("2d");
    if (!ctx) throw new Error("no canvas");
    ctx.font = css.font;
    return parseFloat(css.borderLeftWidth) + parseFloat(css.paddingLeft) + ctx.measureText("1").width;
  });
  await page.locator("#drag").dragTo(input, { targetPosition: { x, y: box.height / 2 } });
  await expect(input).toHaveValue("156111111111");
  await expect(page.locator("#cpus")).toContainText("Some characters were left out");
});
