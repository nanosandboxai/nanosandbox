// The Skills page (sketch 5i-5l) on the IPC stub (stub-skills.ts): Add
// skills from the catalog and a folder in one call, a partial failure,
// bulk delete, deleting a skill sandboxes use (Delete and restart, or
// Delete), and Add catalog with its URL rule.
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";
import { STUB_FOLDER } from "./support/stub-pages";

const rows = (view: Locator) => view.locator('table[aria-label="Skills"] > tbody > tr');
const row = (view: Locator, name: string) => rows(view).filter({ has: view.page().locator(`td.name[title="${name}"]`) });
/** The toasts (the stack moves into an open sheet or dialog, so it is found by its own tag). */
const toasts = (page: Page) => page.locator("nsb-toaster nsb-toast");

/** Open Add skills and tick brainstorming, docx (Public) and the imported sql-style. */
async function tickThree(view: Locator): Promise<Locator> {
  await view.getByRole("button", { name: "Add skills" }).click();
  const sheet = view.locator("nsb-skill-add-sheet");
  await expect(sheet.getByRole("heading", { name: "Add skills" })).toBeVisible();
  const item = (key: string) => sheet.locator(`.item[data-key="${key}"] nsb-checkbox`);
  // Already in the store: no tick.
  await expect(sheet.locator('.item[data-key="catalog:acme/code-review"]')).toContainText("Installed");
  await expect(item("catalog:acme/code-review")).toHaveAttribute("disabled", "");
  await item("catalog:acme/brainstorming").click();
  await item("catalog:public/docx").click();
  await sheet.getByRole("tab", { name: /Import/ }).click();
  await expect(sheet).toContainText("Only SKILL.md is imported.");
  // The Import buttons sit on the tabs' line.
  await expect(sheet.locator('nsb-tabs > nsb-button.choose-file[slot="actions"]')).toHaveCount(1);
  await sheet.getByRole("button", { name: "Choose folder" }).click();
  await expect(sheet.locator(`.item[data-key="file:${STUB_FOLDER}/broken/SKILL.md"]`)).toContainText("SKILL.md has no frontmatter");
  await expect(item(`file:${STUB_FOLDER}/broken/SKILL.md`)).toHaveAttribute("disabled", "");
  await item(`file:${STUB_FOLDER}/sql-style/SKILL.md`).click();
  // The catalog ticks are kept across tabs.
  await sheet.getByRole("tab", { name: /Catalog/ }).click();
  await expect(item("catalog:public/docx")).toHaveAttribute("checked", "");
  return sheet;
}

test("adds_two_catalog_skills_and_one_import_in_one_go", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await expect(view.getByRole("heading", { name: "Skills" })).toBeVisible();
  await expect(rows(view)).toHaveCount(4);
  await expect(row(view, "code-review")).toContainText("Acme");
  await expect(row(view, "release-notes")).toContainText("Custom");
  await expect(row(view, "sql-conventions")).toContainText("Imported");
  await expect(row(view, "k8s-debug")).toContainText("Source removed");
  const sheet = await tickThree(view);
  const add = sheet.locator("nsb-button.add");
  await expect(add).toHaveText("Add 3 skills");
  await add.click();
  await expect(sheet.getByRole("heading", { name: "Add skills" })).toBeHidden();
  await expect(rows(view)).toHaveCount(7);
  await expect(row(view, "docx")).toContainText("Public");
  await expect(row(view, "sql-style")).toContainText("Imported");
  await expect(toasts(page)).toHaveCount(1);
  await expect(toasts(page)).toContainText("Added 3 skills");
});

test("a_failed_skill_is_named_and_the_sheet_stays_open", async ({ page }) => {
  await openScreen(page, "skills");
  await page.evaluate(() => (window.__NSB_SKILL_ADD_FAIL__ = "docx"));
  const view = page.locator("nsb-skills");
  const sheet = await tickThree(view);
  await sheet.locator("nsb-button.add").click();
  await expect(rows(view)).toHaveCount(6);
  await expect(toasts(page)).toHaveCount(1);
  await expect(toasts(page)).toContainText("could not add docx");
  await expect(toasts(page)).toContainText("Could not download docx");
  // Still open, the failed one still ticked.
  await expect(sheet.getByRole("heading", { name: "Add skills" })).toBeVisible();
  await expect(sheet.locator("nsb-button.add")).toHaveText("Add skill");
  await expect(sheet.locator('.item[data-key="catalog:public/docx"] nsb-checkbox')).toHaveAttribute("checked", "");
});

test("bulk_delete_removes_the_ticked_skills_with_one_notification", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SKILL_USAGE__ = { "release-notes": ["sb-a", "sb-b"], "k8s-debug": ["sb-b"] };
  });
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await row(view, "release-notes").getByRole("checkbox").click();
  await row(view, "k8s-debug").getByRole("checkbox").click();
  await expect(view.locator(".selbar")).toContainText("2 selected");
  await view.locator(".selbar").getByRole("button", { name: "Delete" }).click();
  const confirm = view.getByRole("alertdialog", { name: "Delete 2 skills?" });
  await expect(confirm).toBeVisible();
  // Each sandbox named once.
  await expect(view.locator("nsb-dialog.confirm[open]")).toContainText("Used by sb-a and sb-b.");
  // Delete (restart later): the store's delete only.
  await view.locator("nsb-dialog.confirm[open]").getByRole("button", { name: "Delete", exact: true }).click();
  await expect(rows(view)).toHaveCount(2);
  await expect(toasts(page)).toContainText("2 skills removed");
});

/** Delete release-notes, which claude-a3f9c1 uses (a default), from its row. */
async function deleteUsed(page: Page, flags: Record<string, unknown> = {}): Promise<Locator> {
  await page.addInitScript((f: Record<string, unknown>) => Object.assign(window, { __NSB_SKILL_USAGE__: { "release-notes": ["claude-a3f9c1"] } }, f), flags);
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await row(view, "release-notes").getByRole("button", { name: "Delete release-notes" }).click();
  const confirm = view.locator("nsb-dialog.confirm[open]");
  await expect(view.getByRole("alertdialog", { name: "Delete release-notes?" })).toBeVisible();
  await expect(confirm).toContainText("Used by claude-a3f9c1.");
  await expect(confirm).toContainText("running ones restart to drop it");
  return confirm;
}

test("delete_used_skill_asks_and_restarts_running_sandboxes", async ({ page }) => {
  const confirm = await deleteUsed(page);
  await confirm.getByRole("button", { name: "Delete and restart" }).click();
  await expect(toasts(page)).toContainText("release-notes deleted");
  await expect(toasts(page)).toContainText("Restarted claude-a3f9c1.");
  // Applied as the panel's Apply, then restarted as its Restart now.
  expect(await page.evaluate(() => (window.__NSB_SKILL_APPLIES__ ?? []).map((a) => a.sandbox))).toEqual(["claude-a3f9c1"]);
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
});

test("delete_and_restart_only_applies_a_stopped_sandbox", async ({ page }) => {
  const confirm = await deleteUsed(page, { __NSB_SKILL_APPLY_STOPPED__: true });
  await confirm.getByRole("button", { name: "Delete and restart" }).click();
  await expect(toasts(page)).toContainText("Applied to claude-a3f9c1 (stopped: loads on next start).");
  expect(await page.evaluate(() => (window.__NSB_SKILL_APPLIES__ ?? []).length)).toBe(1);
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
});

test("delete_then_restart_later_marks_sandboxes_pending", async ({ page }) => {
  const confirm = await deleteUsed(page);
  await confirm.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(toasts(page)).toContainText("release-notes deleted");
  expect(await page.evaluate(() => window.__NSB_SKILL_APPLIES__ ?? [])).toEqual([]);
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
});

test("the_default_switch_saves_at_once", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await expect(view.locator(".pagehead .sub")).toHaveText("4 skills · 2 default");
  await view.getByRole("switch", { name: "Default for k8s-debug" }).click();
  await expect(view.locator(".pagehead .sub")).toHaveText("4 skills · 3 default");
});

test("add_catalog_checks_the_url_and_reports_its_skills", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await view.getByRole("button", { name: "Catalogs" }).click();
  const sheet = view.locator("nsb-skill-catalogs");
  await expect(sheet.getByRole("heading", { name: "Catalogs" })).toBeVisible();
  await expect(sheet.locator('.item[data-id="acme"]')).toContainText("2 skills");
  // Every catalog can be removed, the built-in Public too.
  await expect(sheet.locator('.item[data-id="public"] nsb-button.remove')).toHaveCount(1);
  await sheet.getByRole("button", { name: "Add catalog" }).click();
  const dialog = sheet.getByRole("dialog", { name: "Add catalog" });
  await expect(dialog).toBeVisible();
  const save = sheet.locator("nsb-dialog.add nsb-button.save");
  await sheet.getByLabel("Name", { exact: true }).fill("Team skills");
  // http:// to a host that is not this computer: refused by the field.
  const url = sheet.getByLabel("URL", { exact: true });
  await url.fill("http://example.com");
  await url.blur();
  await expect(sheet.locator("nsb-text-field.url")).toContainText("Use an https:// address (http:// only for localhost)");
  await expect(save).toHaveAttribute("disabled", "");
  await url.fill("https://skills.example.com/index.json");
  await expect(save).not.toHaveAttribute("disabled", "");
  await save.click();
  await expect(dialog).toBeHidden();
  await expect(toasts(page)).toContainText("Catalog Team skills added — 2 skills");
  await expect(sheet.locator('.item[data-id="team"]')).toContainText("https://skills.example.com/index.json");
  await expect(sheet.locator('.item[data-id="team"] nsb-button.remove')).toHaveCount(1);
});

test("a_catalog_that_cannot_be_fetched_is_not_saved", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await view.getByRole("button", { name: "Catalogs" }).click();
  const sheet = view.locator("nsb-skill-catalogs");
  await sheet.getByRole("button", { name: "Add catalog" }).click();
  await sheet.getByLabel("Name", { exact: true }).fill("Broken");
  await sheet.getByLabel("URL", { exact: true }).fill("https://unreachable.example/skills.json");
  await sheet.locator("nsb-dialog.add nsb-button.save").click();
  await expect(sheet.locator("nsb-text-field.url")).toContainText("connection refused");
  await expect(sheet.getByRole("dialog", { name: "Add catalog" })).toBeVisible();
  await expect(sheet.locator(".item")).toHaveCount(2);
});

test("update_shows_the_new_skill_md_and_replaces_on_confirm", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await row(view, "code-review").locator("nsb-chip.update").click();
  const dialog = view.getByRole("dialog", { name: "Update code-review?" });
  await expect(dialog).toBeVisible();
  await expect(view.locator("nsb-dialog.update pre.body")).toContainText("Version 2: also checks the tests.");
  await view.locator("nsb-dialog.update nsb-button.confirm-update").click();
  await expect(dialog).toBeHidden();
  await expect(toasts(page)).toContainText("code-review updated");
});

test("the_built_in_public_catalog_can_be_removed", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await view.getByRole("button", { name: "Catalogs" }).click();
  const sheet = view.locator("nsb-skill-catalogs");
  // Add catalog sits on the heading's line, not under the list.
  await expect(sheet.locator('nsb-button.add-catalog[slot="actions"]')).toHaveCount(1);
  await sheet.getByRole("button", { name: "Remove Public" }).click();
  const confirm = sheet.getByRole("alertdialog", { name: "Remove Public?" });
  await expect(confirm).toBeVisible();
  await expect(sheet.locator("nsb-dialog.confirm[open]")).toContainText("add a catalog with its URL: https://openskills.space/api/skills");
  await sheet.locator("nsb-dialog.confirm nsb-button", { hasText: "Remove" }).click();
  await expect(toasts(page)).toContainText("Catalog Public removed");
  await expect(sheet.locator('.item[data-id="public"]')).toHaveCount(0);
  await expect(sheet.locator(".item")).toHaveCount(1);
});

// The Name field has the focus and is empty: leaving it shows its message, which moves the
// button. A click at the button's edge is a click all the same.
test("a_click_that_leaves_an_empty_field_is_not_lost", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await view.getByRole("button", { name: "New skill" }).click();
  const dialog = view.locator("nsb-skill-dialog");
  const name = dialog.getByLabel("Name", { exact: true });
  await expect(name).toBeFocused();
  const button = dialog.getByRole("button", { name: "From a file" });
  // (Once the dialog stands still.)
  await button.click({ trial: true });
  await expect.poll(() => dialog.locator("dialog").evaluate((d) => d.getAnimations({ subtree: true }).length)).toBe(0);
  const box = (await button.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height - 2);
  await page.mouse.down();
  await expect(name).not.toBeFocused();
  // Two frames: whatever the blur changes is drawn.
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await page.mouse.up();
  await expect(name).toHaveValue("notes");
});

test("new_skill_fills_its_fields_from_a_skill_file", async ({ page }) => {
  await openScreen(page, "skills");
  const view = page.locator("nsb-skills");
  await view.getByRole("button", { name: "New skill" }).click();
  const dialog = view.locator("nsb-skill-dialog");
  await expect(dialog.getByRole("dialog", { name: "New skill" })).toBeVisible();
  await dialog.getByRole("button", { name: "From a file" }).click();
  await expect(dialog.getByLabel("Name", { exact: true })).toHaveValue("notes");
  await expect(dialog.getByLabel("Description", { exact: true })).toHaveValue("Notes from a file");
  await dialog.locator("nsb-button.save").click();
  await expect(toasts(page)).toContainText("notes added");
  await expect(row(view, "notes")).toHaveCount(1);
});
