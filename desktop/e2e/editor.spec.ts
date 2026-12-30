import { expect, test, type Page } from "@playwright/test";
import { capture, openScreen } from "./support/app";
import { pressAction } from "./support/keys";

// The editor drawer (sketch 3s / 3t / 3u): CodeMirror in the app's colours,
// Save with the hash the file was opened with, the conflict dialog, the
// agent's changes, and the ask before closing with unsaved edits.

/** Open report.md (a Markdown file: it opens in Preview) and switch to Edit. */
async function openReport(page: Page) {
  const view = await openReportPreview(page);
  await view.getByRole("radio", { name: "Edit" }).click();
  await expect(view.locator(".cm-content")).toBeVisible();
  await expect(view.locator(".cm-content")).toContainText("# Quarterly report");
  return view;
}

/** Open report.md as it first shows: the Preview (sketch 3v). */
async function openReportPreview(page: Page) {
  await openScreen(page, "ws");
  await page.locator("nsb-workspace nsb-ws-drawer").getByRole("button", { name: /^report\.md/ }).click();
  const view = page.locator("nsb-workspace nsb-editor-view");
  await expect(view.getByRole("document", { name: "Preview of report.md" }).getByRole("heading", { name: "Quarterly report" })).toBeVisible();
  return view;
}

/** Type `text` at the end of the file. */
async function typeAtEnd(page: Page, view: ReturnType<Page["locator"]>, text: string) {
  await view.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.type(text);
}

test("a_markdown_file_opens_as_a_page_and_edit_edits_it", async ({ page }) => {
  const view = await openReportPreview(page);
  const doc = view.getByRole("document", { name: "Preview of report.md" });
  // A page in the app's fonts: no line numbers, no editor.
  await expect(view.locator(".cm-content")).toBeHidden();
  const font = await doc.evaluate((el) => getComputedStyle(el).fontFamily);
  expect(font).not.toContain("JetBrains Mono");
  await expect(view.getByRole("radio", { name: "Preview" })).toBeChecked();
  // Edit, type, back to Preview with ⌘E: the edited text, still unsaved.
  await view.getByRole("radio", { name: "Edit" }).click();
  await typeAtEnd(page, view, "\n\n## Added by me");
  await page.keyboard.press("ControlOrMeta+e");
  await expect(doc.getByRole("heading", { name: "Added by me" })).toBeVisible();
  await expect(view.getByRole("img", { name: "Unsaved changes" })).toBeVisible();
  await expect(doc).toBeFocused();
  // ⌘S saves from the Preview too; ⌘E goes back to the editor.
  await page.keyboard.press("ControlOrMeta+s");
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_SAVES__?.length)).toBe(1);
  await expect(view.getByRole("img", { name: "Unsaved changes" })).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+e");
  await expect(view.locator(".cm-content")).toBeFocused();
});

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
  await page.locator("nsb-workspace nsb-ws-drawer").getByRole("button", { name: "summary.csv", exact: true }).click();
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
  const kill = () => pressAction(page, "kill");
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

test("removing_the_sandbox_asks_about_unsaved_edits_first", async ({ page }) => {
  const view = await openReport(page);
  await typeAtEnd(page, view, "Draft.");
  const sandboxes = page.locator("nsb-sandboxes");
  const confirm = sandboxes.locator("nsb-dialog.confirm");
  const drawer = sandboxes.locator("nsb-sandbox-drawer");
  const heading = page.getByRole("heading", { name: "Save the changes to report.md?" });
  await page.locator("nsb-rail").getByRole("button", { name: "Sandboxes" }).click();
  await sandboxes.locator('tr[data-name="claude-a3f9c1"]').click();
  const remove = async () => {
    await drawer.getByRole("button", { name: /^More actions/ }).click();
    await page.getByRole("menuitem", { name: "Delete" }).click();
  };
  // Asked where the remove was asked for; Cancel: no remove, the edits stay.
  await remove();
  await expect(heading).toBeVisible();
  for (const name of ["Cancel", "Discard", "Save"]) await expect(page.getByRole("button", { name, exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(heading).toHaveCount(0);
  await expect(confirm.getByRole("button", { name: "Stop and delete" })).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_REMOVED__ ?? [])).toEqual([]);
  // Discard: the remove's own confirm, then the remove, and no "discarded" warning after.
  await remove();
  await page.getByRole("button", { name: "Discard" }).click();
  await confirm.getByRole("button", { name: "Stop and delete" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_REMOVED__)).toEqual(["claude-a3f9c1"]);
  expect(await page.evaluate(() => window.__NSB_FILE_SAVES__ ?? [])).toEqual([]);
  await expect(page.locator("nsb-app-toaster")).not.toContainText("were discarded");
  // Discarded in the drawer too: the text is the file's again.
  await page.locator("nsb-rail").getByRole("button", { name: "Workspace" }).click();
  await expect(view.locator(".cm-content")).not.toContainText("Draft.");
});

test("a_save_that_stops_a_remove_shows_why_where_the_file_is", async ({ page }) => {
  const view = await openReport(page);
  await typeAtEnd(page, view, "Draft.");
  // The agent changes the file meanwhile: a save with the old hash conflicts.
  await page.evaluate(() => window.__NSB_AGENT_WRITES__?.("report.md", "# Quarterly report\n\nAgent again.\n"));
  await expect(view.locator(".edbn")).toContainText("Changed by the agent");
  const sandboxes = page.locator("nsb-sandboxes");
  await page.locator("nsb-rail").getByRole("button", { name: "Sandboxes" }).click();
  await sandboxes.locator('tr[data-name="claude-a3f9c1"]').click();
  await sandboxes.locator("nsb-sandbox-drawer").getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Delete" }).click();
  await page.getByRole("button", { name: "Save", exact: true }).click();
  // The remove stops; the Workspace shows the drawer's own Reload / Overwrite.
  const dialog = view.locator("nsb-dialog.conflict");
  await expect(dialog.getByRole("heading", { name: "report.md changed since you opened it" })).toBeVisible();
  await expect(view).toBeVisible();
  await expect(sandboxes.locator("nsb-dialog.confirm").getByRole("button", { name: "Stop and delete" })).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_REMOVED__ ?? [])).toEqual([]);
  await expect(view.locator(".cm-content")).toContainText("Draft.");
});

test("a_bulk_delete_asks_only_when_it_holds_the_files_sandbox", async ({ page }) => {
  const view = await openReport(page);
  await typeAtEnd(page, view, "Draft.");
  const sandboxes = page.locator("nsb-sandboxes");
  const heading = page.getByRole("heading", { name: "Save the changes to report.md?" });
  await page.locator("nsb-rail").getByRole("button", { name: "Sandboxes" }).click();
  const bar = sandboxes.getByRole("group", { name: "Selection" });
  // Another sandbox: its confirm at once.
  await sandboxes.getByRole("checkbox", { name: "Select web-preview" }).click();
  await bar.getByRole("button", { name: "Delete" }).click();
  await expect(sandboxes.locator("nsb-dialog.confirm").getByRole("heading", { name: /^Delete / })).toBeVisible();
  await expect(heading).toHaveCount(0);
  await sandboxes.locator("nsb-dialog.confirm").getByRole("button", { name: "Cancel" }).click();
  // With claude-a3f9c1: asked first; Cancel deletes nothing.
  await sandboxes.getByRole("checkbox", { name: "Select claude-a3f9c1" }).click();
  await bar.getByRole("button", { name: "Delete" }).click();
  await expect(heading).toBeVisible();
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(sandboxes.locator("nsb-dialog.confirm").getByRole("heading", { name: /^Delete / })).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_REMOVED__ ?? [])).toEqual([]);
});

test("the_drawer_is_read_only_while_the_app_removes_its_sandbox", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_SLOW_REMOVE__ = 3000));
  const view = await openReport(page);
  const sandboxes = page.locator("nsb-sandboxes");
  await page.locator("nsb-rail").getByRole("button", { name: "Sandboxes" }).click();
  await sandboxes.locator('tr[data-name="claude-a3f9c1"]').click();
  await sandboxes.locator("nsb-sandbox-drawer").getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Delete" }).click();
  await sandboxes.locator("nsb-dialog.confirm").getByRole("button", { name: "Stop and delete" }).click();
  await expect(sandboxes.locator('tr[data-name="claude-a3f9c1"] .st')).toHaveText("Deleting");
  // (The Workspace is behind the remove's busy dialog: its drawer is read
  // as it is.)
  await expect(view.locator(".why")).toHaveText("This sandbox is being deleted.");
  await expect(view.locator(".head nsb-button", { hasText: "Save" })).toHaveCount(0);
  await expect(view.locator(".cm-content")).toHaveAttribute("aria-readonly", "true");
});

/** Send the core's event `name` (the window's close, or ⌘Q's ask). */
async function coreEvent(page: Page, name: string) {
  await page.evaluate((event) => {
    const t = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    return t.invoke("plugin:event|emit", { event, payload: null });
  }, name);
}
const windowCalls = (page: Page) => page.evaluate(() => (window.__NSB_WINDOW_CALLS__ ?? []).filter((c) => c === "destroy" || c === "app_quit"));

test("closing_the_window_with_unsaved_edits_asks_first", async ({ page }) => {
  const view = await openReport(page);
  await typeAtEnd(page, view, "Draft.");
  const ask = view.locator("nsb-dialog.leave");
  // Cancel keeps the window and the edits.
  await coreEvent(page, "tauri://close-requested");
  await expect(ask.getByRole("heading", { name: "Save the changes to report.md?" })).toBeVisible();
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(view.locator(".cm-content")).toContainText("Draft.");
  expect(await windowCalls(page)).toEqual([]);
  // Discard closes it, unsaved.
  await coreEvent(page, "tauri://close-requested");
  await ask.getByRole("button", { name: "Discard" }).click();
  await expect.poll(() => windowCalls(page)).toEqual(["destroy"]);
  expect(await page.evaluate(() => window.__NSB_FILE_SAVES__ ?? [])).toEqual([]);
});

test("quit_with_unsaved_edits_saves_or_stays", async ({ page }) => {
  const view = await openReport(page);
  // The core knows of unsaved edits (⌘Q asks then), and of none again.
  await typeAtEnd(page, view, "Draft.");
  await expect.poll(() => page.evaluate(() => window.__NSB_EDITS_UNSAVED__)).toBe(true);
  const ask = view.locator("nsb-dialog.leave");
  await coreEvent(page, "app://quit-asked");
  await ask.getByRole("button", { name: "Cancel" }).click();
  expect(await windowCalls(page)).toEqual([]);
  // Save: saved, then quit.
  await coreEvent(page, "app://quit-asked");
  await ask.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => windowCalls(page)).toEqual(["app_quit"]);
  expect(await page.evaluate(() => window.__NSB_FILE_SAVES__?.length)).toBe(1);
  await expect.poll(() => page.evaluate(() => window.__NSB_EDITS_UNSAVED__)).toBe(false);
  // Nothing unsaved: a close goes at once.
  await coreEvent(page, "tauri://close-requested");
  await expect.poll(() => windowCalls(page)).toEqual(["app_quit", "destroy"]);
});

/** The Changes screen's client.rs in the editor, in Changes mode. */
async function openClientRs(page: Page) {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  await drawer.locator(".brow .bmain").first().click();
  await drawer.locator("nsb-branch-changes button.file", { hasText: "client.rs" }).click();
  const view = page.locator("nsb-workspace nsb-editor-view");
  await expect(view.locator(".cm-deletedChunk", { hasText: "UnixStream::connect(&self.sock)" })).toHaveCount(1);
  return view;
}

test("undo_a_block_then_save_sends_the_text_without_it", async ({ page }) => {
  const view = await openClientRs(page);
  await expect(view.locator(".edtool")).toContainText("2 changes");
  const undo = view.locator(".cm-deletedChunk", { hasText: "UnixStream::connect(&self.sock)" }).getByRole("button", { name: "Undo this change" });
  await expect(undo).toHaveText("Undo");
  await expect(undo.locator("svg")).toHaveCount(1);
  // Our button, in the app's colours: not the merge view's red one.
  const look = await undo.evaluate((b) => {
    const probe = document.createElement("span");
    probe.style.background = "var(--bg-elevated)";
    b.parentElement!.append(probe);
    const want = getComputedStyle(probe).backgroundColor;
    probe.remove();
    return [getComputedStyle(b).backgroundColor, want];
  });
  expect(look[0]).toBe(look[1]);
  await undo.click();
  // Only the buffer changed: one block left, unsaved, nothing written yet.
  await expect(view.locator(".edtool")).toContainText("1 change");
  await expect(view.getByRole("img", { name: "Unsaved changes" })).toBeVisible();
  expect(await page.evaluate(() => window.__NSB_FILE_SAVES__ ?? [])).toEqual([]);
  await view.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_SAVES__?.length)).toBe(1);
  const saved = await page.evaluate(() => window.__NSB_FILE_SAVES__![0].text);
  expect(saved).toContain("        UnixStream::connect(&self.sock)\n");
  expect(saved).not.toContain("retry(3,");
  expect(saved).toContain("fn again(e: &io::Error)");
});

test("commit_sends_the_ticked_paths_and_message", async ({ page }) => {
  const view = await openClientRs(page);
  const bar = view.locator("nsb-commit-bar");
  await expect(bar.getByRole("checkbox", { name: "crates/host/src/supervisor/client.rs" })).toBeChecked();
  await expect(bar.getByRole("checkbox", { name: "docs/desktop.md" })).not.toBeChecked();
  // A staged rename: one row, where it was and where it went.
  await expect(bar.getByRole("checkbox", { name: "docs/old-retry.md → docs/retry.md" })).not.toBeChecked();
  const commit = bar.getByRole("button", { name: "Commit" });
  await expect(commit).toBeDisabled();
  await bar.getByRole("checkbox", { name: "docs/desktop.md" }).click();
  await bar.getByRole("textbox", { name: "Commit message" }).fill("Add a retry to the supervisor connect");
  await expect(commit).toBeEnabled();
  // The row's own split button beside it.
  await expect(bar.locator(".share").getByRole("button", { name: "Create PR" })).toBeVisible();
  const reads = await page.evaluate(() => window.__NSB_REPOS_READS__ ?? 0);
  await commit.click();
  await expect.poll(() => page.evaluate(() => window.__NSB_COMMITS__)).toEqual([
    { repo: "", paths: ["crates/host/src/supervisor/client.rs", "docs/desktop.md"], message: "Add a retry to the supervisor connect" }
  ]);
  await expect(page.locator("nsb-app-toaster")).toContainText("Committed 2 files to nanosb/a3f9c1");
  await expect.poll(() => page.evaluate(() => window.__NSB_REPOS_READS__ ?? 0)).toBeGreaterThan(reads);
  await expect(bar.getByRole("textbox", { name: "Commit message" })).toHaveValue("");
  // Create PR asks the panel, which opens its dialog.
  await bar.locator(".share").getByRole("button", { name: "Create PR" }).click();
  await expect(page.locator("nsb-ws-drawer nsb-pr-dialog nsb-dialog")).toContainText("Pushes nanosb/a3f9c1 to origin");
});

test("a_refused_commit_says_why_and_reads_the_list_again", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_COMMIT_FAILS__ = true));
  const view = await openClientRs(page);
  const bar = view.locator("nsb-commit-bar");
  await bar.getByRole("textbox", { name: "Commit message" }).fill("m");
  const reads = await page.evaluate(() => window.__NSB_REPOS_READS__ ?? 0);
  await bar.getByRole("button", { name: "Commit" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Could not commit");
  await expect.poll(() => page.evaluate(() => window.__NSB_REPOS_READS__ ?? 0)).toBeGreaterThan(reads);
  // Unsaved edits of the ticked file: Save first.
  await view.locator(".cm-content").click();
  await page.keyboard.type("x");
  await expect(bar.locator(".why")).toHaveText("Save first: this file has unsaved edits.");
  await expect(bar.getByRole("button", { name: "Commit" })).toBeDisabled();
});

test("a_folder_repository_shows_no_commit_bar", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_FOLDER_GIT__ = true));
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  await drawer.locator(".brow .bmain").first().click();
  await drawer.locator("nsb-branch-changes button.file", { hasText: "client.rs" }).click();
  const view = page.locator("nsb-workspace nsb-editor-view");
  await expect(view.locator(".cm-content")).toContainText("retry(3");
  await expect.poll(() => page.evaluate(() => window.__NSB_REPOS_READS__ ?? 0)).toBeGreaterThan(1);
  await expect(view.locator("nsb-commit-bar")).toHaveCount(0);
});

test("a_repository_file_shows_its_commits_and_what_one_did", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  await drawer.locator(".brow .bmain").click();
  await drawer.locator("nsb-branch-changes button.file", { hasText: "client.rs" }).click();
  const view = page.locator("nsb-workspace nsb-editor-view");
  await view.getByRole("button", { name: "History" }).click();
  const sheet = view.locator("nsb-file-history");
  await expect(sheet.getByRole("dialog", { name: "History of client.rs" })).toBeVisible();
  await expect(sheet.locator("button.commit")).toHaveCount(2);
  await capture(page, "file-history-app");
  await sheet.locator("button.commit").first().click();
  await expect(sheet.locator(".line.add")).toContainText("return open(url).catch");
  await capture(page, "file-history-commit-app");
  await page.keyboard.press("Escape");
  await expect(sheet.getByRole("dialog")).toHaveCount(0);
});

test("an_output_has_no_commits", async ({ page }) => {
  const view = await openReportPreview(page);
  await expect(view.getByRole("button", { name: "History" })).toHaveCount(0);
});
