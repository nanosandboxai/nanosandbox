import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

// The editor drawer (sketch 3s / 3t / 3u): CodeMirror in the app's colours,
// Save with the hash the file was opened with, the conflict dialog, the
// agent's changes, and the ask before closing with unsaved edits.

async function openReport(page: Page) {
  await openScreen(page, "ws");
  await page.locator("nsb-workspace nsb-ws-drawer").getByRole("button", { name: /^report\.md/ }).click();
  const view = page.locator("nsb-workspace nsb-editor-view");
  await expect(view.locator(".cm-content")).toContainText("# Quarterly report");
  return view;
}

/** Type `text` at the end of the file. */
async function typeAtEnd(page: Page, view: ReturnType<Page["locator"]>, text: string) {
  await view.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.type(text);
}

test("an_output_opens_edits_and_saves_with_its_hash", async ({ page }) => {
  const view = await openReport(page);
  // Dressed in the app's tokens, not a stock theme.
  const colours = await view.evaluate((el) => {
    const editor = el.shadowRoot!.querySelector(".cm-editor")!;
    const probe = document.createElement("div");
    probe.style.background = "var(--bg-term)";
    probe.style.color = "var(--term-fg)";
    el.shadowRoot!.append(probe);
    const want = getComputedStyle(probe);
    const got = getComputedStyle(editor);
    const font = getComputedStyle(el.shadowRoot!.querySelector(".cm-content")!).fontFamily;
    const out = { bg: [got.backgroundColor, want.backgroundColor], fg: [got.color, want.color], font };
    probe.remove();
    return out;
  });
  expect(colours.bg[0]).toBe(colours.bg[1]);
  expect(colours.fg[0]).toBe(colours.fg[1]);
  expect(colours.font).toContain("JetBrains Mono");
  // A plain output: no Changes | Whole file.
  await expect(view.getByRole("radio", { name: "Changes" })).toHaveCount(0);
  await typeAtEnd(page, view, "Written by me.");
  await expect(view.getByRole("img", { name: "Unsaved changes" })).toBeVisible();
  await page.keyboard.press("ControlOrMeta+s");
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_SAVES__ ?? [])).toEqual([
    { path: "report.md", text: expect.stringContaining("January.\nWritten by me."), sha256: "sha-report.md-0", force: false }
  ]);
  await expect(page.locator("nsb-app-toaster")).toContainText("Saved report.md");
  await expect(view.getByRole("img", { name: "Unsaved changes" })).toHaveCount(0);
  // The next save sends the new hash.
  await page.keyboard.type(" Again.");
  await view.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_SAVES__?.at(-1)?.sha256)).toBe("sha-report.md-1");
});

test("the_agents_change_reloads_a_clean_file_and_asks_with_edits", async ({ page }) => {
  const view = await openReport(page);
  // Nothing unsaved: the new version is shown.
  await page.evaluate(() => window.__NSB_AGENT_WRITES__?.("report.md", "# Quarterly report\n\nRewritten by the agent.\n"));
  await expect(view.locator(".cm-content")).toContainText("Rewritten by the agent.");
  await expect(view.locator(".edbn")).toHaveCount(0);
  // With edits: the banner; Keep mine, then Save finds the file changed.
  await typeAtEnd(page, view, "Mine.");
  await page.evaluate(() => window.__NSB_AGENT_WRITES__?.("report.md", "# Quarterly report\n\nAgent again.\n"));
  const banner = view.locator(".edbn");
  await expect(banner).toContainText("Changed by the agent");
  await expect(view.locator(".cm-content")).toContainText("Mine.");
  await banner.getByRole("button", { name: "Keep mine" }).click();
  await expect(banner).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+s");
  const dialog = view.locator("nsb-dialog.conflict");
  await expect(dialog.getByRole("heading", { name: "report.md changed since you opened it" })).toBeVisible();
  await dialog.getByRole("button", { name: "Overwrite" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_SAVES__?.map((s) => s.force))).toEqual([false, true]);
  await expect(page.locator("nsb-app-toaster")).toContainText("Saved report.md");
  // The dialog gone, the focus is back in the text.
  await expect(dialog.getByRole("heading")).toBeHidden();
  await expect(view.locator(".cm-content")).toBeFocused();
  // Reload in the dialog takes the agent's version and drops the edits.
  await page.keyboard.type(" More.");
  await page.evaluate(() => window.__NSB_AGENT_WRITES__?.("report.md", "# Theirs\n"));
  await expect(banner).toBeVisible();
  await page.keyboard.press("ControlOrMeta+s");
  await dialog.getByRole("button", { name: "Reload" }).click();
  await expect(view.locator(".cm-content")).toHaveText("# Theirs");
  await expect(view.getByRole("img", { name: "Unsaved changes" })).toHaveCount(0);
});

test("closing_with_unsaved_edits_asks_and_esc_closes_when_clean", async ({ page }) => {
  const view = await openReport(page);
  await typeAtEnd(page, view, "Draft.");
  // Esc does not drop the edits.
  await page.keyboard.press("Escape");
  await expect(view).toHaveCount(1);
  await view.getByRole("button", { name: "Close" }).click();
  const ask = view.locator("nsb-dialog.leave");
  await expect(ask.getByRole("heading", { name: "Save the changes to report.md?" })).toBeVisible();
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(view).toHaveCount(1);
  await expect(view.locator(".cm-content")).toContainText("Draft.");
  // Opening another file asks too; Discard drops the edits and opens it.
  await page.locator("nsb-workspace nsb-ws-drawer").getByRole("button", { name: /summary\.csv/ }).click();
  await ask.getByRole("button", { name: "Discard" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_OPENS__?.at(-1)?.path)).toBe("out/summary.csv");
  await expect(view.locator(".where")).toContainText("summary.csv");
  expect(await page.evaluate(() => window.__NSB_FILE_SAVES__ ?? [])).toEqual([]);
  // Clean: Esc in the editor closes it.
  await view.locator(".cm-content").click();
  await page.keyboard.press("Escape");
  await expect(view).toHaveCount(0);
});

test("a_repository_file_shows_its_changes_or_the_whole_file", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  await drawer.locator(".brow .bmain").click();
  await drawer.locator("nsb-branch-changes button.file", { hasText: "client.rs" }).click();
  const view = page.locator("nsb-workspace nsb-editor-view");
  await expect(view.locator(".where")).toContainText("client.rs");
  await expect(view.getByRole("radio", { name: "Changes" })).toBeChecked();
  // The diff: the removed line in its own block, the added ones tinted.
  await expect(view.locator(".cm-deletedChunk", { hasText: "UnixStream::connect(&self.sock)" })).toHaveCount(1);
  await expect(view.locator(".cm-changedLine").first()).toContainText("retry(3");
  await expect(view.locator(".edtool")).toContainText("2 changes");
  await expect(view.locator(".edtool .add")).toHaveText("+5");
  await expect(view.locator(".edtool .del")).toHaveText("−1");
  // Whole file: the text alone, no diff.
  await view.getByRole("radio", { name: "Whole file" }).click();
  await expect(view.locator(".cm-deletedChunk")).toHaveCount(0);
  await expect(view.locator(".edtool")).toHaveCount(0);
  await expect(view.locator(".cm-content")).toContainText("A client of a sandbox's supervisor");
  // Remembered for the next file.
  expect(await page.evaluate(() => localStorage.getItem("editor.changes"))).toBe("false");
  // An earlier branch's file is read-only: no Save, and why.
  await drawer.locator("nsb-branch-changes button.file", { hasText: "nanosb/77c2e0" }).click();
  await drawer.locator("nsb-branch-changes button.file", { hasText: "old_retry.rs" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_OPENS__?.at(-1))).toEqual({ path: "crates/host/src/old_retry.rs", reference: expect.any(String) });
  await expect(view.locator(".why")).toHaveText("It is on an earlier branch.");
  await expect(view.getByRole("button", { name: "Save" })).toHaveCount(0);
});

test("killing_the_pane_asks_about_unsaved_edits_first", async ({ page }) => {
  const view = await openReport(page);
  await typeAtEnd(page, view, "Draft.");
  // The focused pane's Kill (the pane's own menu is under the drawer).
  const kill = () => page.keyboard.press("ControlOrMeta+Shift+KeyK");
  const ask = view.locator("nsb-dialog.leave");
  const confirm = page.getByRole("alertdialog", { name: /^Kill / });
  // Cancel: no kill asked, the edits stay.
  await kill();
  await expect(ask.getByRole("heading", { name: "Save the changes to report.md?" })).toBeVisible();
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(confirm).toHaveCount(0);
  await expect(view.locator(".cm-content")).toContainText("Draft.");
  // Save: saved, then the kill's own confirm.
  await kill();
  await ask.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_SAVES__?.length)).toBe(1);
  await expect(confirm).toBeVisible();
});
