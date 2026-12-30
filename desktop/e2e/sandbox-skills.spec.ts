// A sandbox's skills (sketch 3f, 3g): the sandbox panel's Skills section
// (only the sandbox's skills, each with a remove button; Add skills adds;
// changes are staged and the panel's shared changes bar has Apply and the
// one restart dialog), the Sandboxes drawer's Skills tab (its own bar) and the
// New sandbox sheet's Skills group, on the test-only IPC stub (stub-skills.ts).
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The ws screen's panel Skills section (the claude pane focused). */
async function panelSkills(page: Page, flags: Record<string, unknown> = {}) {
  await page.addInitScript((f: Record<string, unknown>) => Object.assign(window, f), flags);
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-skills");
  // The stub's sandbox has the two default skills.
  await expect(section.locator("nsb-skill-picker .it")).toHaveCount(2);
  return section;
}

type Loc = ReturnType<Page["locator"]>;
/** Row names as matchers (a row's name is followed by its chips). */
const names = (...n: string[]) => n.map((x) => new RegExp(`^${x}(?:default|Local|Remote|$)`));
const box = (section: Loc, name: string) => section.getByRole("checkbox", { name: `Use ${name}`, exact: true });
/** The panel row's remove button. */
const rm = (section: Loc, name: string) => section.getByRole("button", { name: `Remove ${name} from claude-a3f9c1`, exact: true });
/** The panel's rows by name. */
const listed = (section: Loc) => section.locator("nsb-skill-picker .it[data-id] .nm");
/** Add skills → the sheet (on Installed) → tick `names` → Add. */
async function addSkills(section: Loc, ...names: string[]): Promise<void> {
  await section.getByRole("button", { name: "Add skills" }).click();
  const sheet = section.locator("nsb-skill-add-sheet");
  await expect(sheet.getByRole("heading", { name: "Add skills" })).toBeVisible();
  for (const name of names) await sheet.getByRole("checkbox", { name: `Select ${name}`, exact: true }).click();
  await sheet.locator("nsb-button.add").click();
  await expect(sheet.getByRole("heading", { name: "Add skills" })).toBeHidden();
}
/** The panel's shared changes bar, its restart line and its restart dialog. */
const changes = (page: Page) => page.locator("nsb-workspace nsb-ws-drawer .changes.unapplied");
const restartLine = (page: Page) => page.locator("nsb-workspace nsb-ws-drawer .changes.restart-line");
const restartDialog = (page: Page) => page.locator("nsb-workspace nsb-ws-drawer nsb-dialog.restart");

test("apply_on_a_running_sandbox_asks_and_restart_now_restarts_it", async ({ page }) => {
  const section = await panelSkills(page);
  await expect(listed(section)).toHaveText(names("code-review", "release-notes"));
  await expect(changes(page)).toHaveCount(0);
  await addSkills(section, "sql-conventions");
  await rm(section, "code-review").click();
  await expect(listed(section)).toHaveText(names("release-notes", "sql-conventions"));
  await expect(changes(page)).toContainText("2 changes not applied");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 2 skill changes?" });
  await expect(dialog).toBeVisible();
  await expect(restartDialog(page)).toContainText("The agent restarts and continues your last conversation. Text typed in the terminal and not sent is lost.");
  const applies = await page.evaluate(() => window.__NSB_SKILL_APPLIES__ ?? []);
  expect(applies).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000c03"], excluded: ["0000000000000c01"] } }]);
  await restartDialog(page).getByRole("button", { name: "Restart now" }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
  await expect(page.locator("nsb-app-toaster")).toContainText("Restarting claude-a3f9c1");
  await expect(restartLine(page)).toHaveCount(0);
  await expect(changes(page)).toHaveCount(0);
});

test("later_leaves_restart_to_load_changes", async ({ page }) => {
  const section = await panelSkills(page);
  await addSkills(section, "sql-conventions");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 1 skill change?" });
  await expect(dialog).toBeVisible();
  await restartDialog(page).getByRole("button", { name: "Later" }).click();
  await expect(dialog).toBeHidden();
  await expect(restartLine(page)).toContainText("Restart to load changes");
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
  await restartLine(page).getByRole("button", { name: "Restart" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
  await expect(restartLine(page)).toHaveCount(0);
});

test("apply_on_a_stopped_sandbox_notifies_without_a_dialog", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_STOPPED__: true });
  await addSkills(section, "sql-conventions");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Skills saved — loads on next start");
  await expect(page.getByRole("dialog", { name: /^Restart claude-a3f9c1/ })).toHaveCount(0);
  await expect(changes(page)).toHaveCount(0);
  await expect(restartLine(page)).toHaveCount(0);
});

test("an_apply_error_offers_recreate", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_FAIL__: "Could not write state/.claude/skills/sql-conventions/SKILL.md: disk full" });
  await addSkills(section, "sql-conventions");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Could not apply the skills of claude-a3f9c1" });
  await expect(dialog).toBeVisible();
  await expect(section.locator("nsb-dialog.apply-error")).toContainText("disk full");
  // The ticks stay staged.
  await expect(changes(page)).toContainText("1 change not applied");
  await section.locator("nsb-dialog.apply-error").getByRole("button", { name: "Recreate" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("Recreating claude-a3f9c1");
  // The recreate gets the staged picks: they are saved first.
  expect(await page.evaluate(() => window.__NSB_SKILL_PICK_SAVES__ ?? [])).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000c03"], excluded: [] } }]);
});

test("an_apply_error_of_an_imported_sandbox_offers_no_recreate", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_FAIL__: "Could not write state/.agents/skills/sql-conventions/SKILL.md: disk full", __NSB_SKILLS_NO_RECREATE__: true });
  await addSkills(section, "sql-conventions");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Could not apply the skills of claude-a3f9c1" });
  await expect(dialog).toBeVisible();
  const errorDialog = section.locator("nsb-dialog.apply-error");
  await expect(errorDialog).toContainText("import its sandbox.yml again");
  await expect(errorDialog.getByRole("button", { name: "Recreate" })).toHaveCount(0);
  await errorDialog.getByRole("button", { name: "Close" }).click();
  await expect(dialog).toBeHidden();
  await expect(changes(page)).toContainText("1 change not applied");
  expect(await page.evaluate(() => window.__NSB_SKILL_PICK_SAVES__ ?? [])).toEqual([]);
});

test("an_agent_without_skill_files_says_so", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILLS_UNSUPPORTED__: true });
  await expect(section).toContainText("This agent can't use skills yet");
  await expect(rm(section, "code-review")).toBeDisabled();
  await expect(section.getByRole("button", { name: "Add skills" })).toBeDisabled();
});

test("the_sandboxes_drawer_has_a_skills_tab", async ({ page }) => {
  await openScreen(page, "sb", "overview");
  await page.locator("nsb-sandbox-drawer").getByRole("tab", { name: "Skills" }).click();
  const tab = page.locator("nsb-sandbox-drawer nsb-sandbox-skills");
  await expect(tab.locator("nsb-skill-picker .it")).toHaveCount(4);
  await box(tab, "k8s-debug").click();
  await expect(tab.locator(".unapplied")).toContainText("1 change not applied");
  await tab.locator(".unapplied").getByRole("button", { name: "Discard" }).click();
  await expect(tab.locator(".unapplied")).toHaveCount(0);
});

test("the_new_sandbox_sheet_sends_its_skill_picks", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const picker = sheet.locator(".gets .skills nsb-skill-picker");
  await expect(picker.locator(".gh")).toContainText("Skills 2 of 4");
  await expect(box(picker, "release-notes")).toBeChecked();
  await box(picker, "release-notes").click();
  await box(picker, "k8s-debug").click();
  await expect(picker.locator(".gh")).toContainText("Skills 2 of 4");
  await sheet.getByRole("radio", { name: "Git repo" }).click();
  await expect(sheet.locator(".cmdline")).toContainText("skills picked here");
  await sheet.getByRole("button", { name: /Launch/ }).click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs).toHaveLength(1);
  expect(reqs[0].skills).toEqual({ picked: ["0000000000000c04"], excluded: ["0000000000000c02"] });
});

// §3a alignment: the shared bar's Discard and Apply share one height and
// centre; Add skills ends on the rows' right edge; the checkboxes start on
// the Changed files section's left edge.
test("the_skills_section_is_aligned", async ({ page }) => {
  const section = await panelSkills(page);
  await rm(section, "release-notes").click();
  const bar = changes(page);
  const discard = await bar.getByRole("button", { name: "Discard" }).boundingBox();
  const apply = await bar.getByRole("button", { name: "Apply" }).boundingBox();
  expect(discard && apply).toBeTruthy();
  expect(Math.abs(discard!.height - apply!.height)).toBeLessThan(1);
  expect(Math.abs(discard!.y - apply!.y)).toBeLessThan(1);
  const add = await section.getByRole("button", { name: "Add skills" }).boundingBox();
  const row = await section.locator("nsb-skill-picker .it").first().boundingBox();
  expect(Math.abs(add!.x + add!.width - (row!.x + row!.width))).toBeLessThan(1);
  // The rows start 10px inside the section, under its title.
  const files = await page.locator("nsb-ws-drawer section.files").first().boundingBox();
  expect(Math.abs(row!.x - (files!.x + 10))).toBeLessThan(1);
});

// The Workspace panel stays mounted while Sandboxes shows: an Apply in the
// drawer's Skills tab drops the panel's staged ticks and it shows the new picks.
test("an_apply_in_the_drawer_reaches_the_workspace_panel", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_STOPPED__: true });
  await rm(section, "release-notes").click();
  await expect(changes(page)).toContainText("1 change not applied");
  await page.locator("nsb-rail").getByRole("button", { name: /Sandboxes/ }).click();
  await page.locator("nsb-sandboxes").getByRole("row", { name: /claude-a3f9c1/ }).click();
  const tab = page.locator("nsb-sandbox-drawer nsb-sandbox-skills");
  await page.locator("nsb-sandbox-drawer").getByRole("tab", { name: "Skills" }).click();
  await box(tab, "sql-conventions").click();
  await tab.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Skills changed elsewhere — review again");
  // The panel lies over the page: close it to go on there.
  await page.locator("nsb-sandbox-drawer").getByRole("button", { name: "Close" }).click();
  await page.locator("nsb-rail").getByRole("button", { name: /Workspace/ }).click();
  // The drawer's Apply: the panel's staged removal is dropped and it lists what was applied.
  await expect(listed(section)).toHaveText(names("code-review", "release-notes", "sql-conventions"));
  await expect(changes(page)).toHaveCount(0);
});

test("removing_then_apply_asks_to_restart_a_running_sandbox", async ({ page }) => {
  const section = await panelSkills(page);
  await rm(section, "code-review").click();
  await expect(listed(section)).toHaveText(names("release-notes"));
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 1 skill change?" });
  await expect(dialog).toBeVisible();
  expect(await page.evaluate(() => window.__NSB_SKILL_APPLIES__ ?? [])).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: [], excluded: ["0000000000000c01"] } }]);
  // Nothing restarts before the answer.
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
  await restartDialog(page).getByRole("button", { name: "Restart now" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
});

test("removing_from_a_stopped_sandbox_applies_without_restart_prompt", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_STOPPED__: true });
  await rm(section, "code-review").click();
  await changes(page).getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Skills saved — loads on next start");
  await expect(page.getByRole("dialog", { name: /^Restart claude-a3f9c1/ })).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
});

test("removed_item_can_be_added_back_from_the_add_sheet", async ({ page }) => {
  const section = await panelSkills(page);
  await rm(section, "release-notes").click();
  await expect(listed(section)).toHaveText(names("code-review"));
  await expect(changes(page)).toContainText("1 change not applied");
  await section.getByRole("button", { name: "Add skills" }).click();
  const sheet = section.locator("nsb-skill-add-sheet");
  // Installed: the skill it has says so; the removed one can be ticked.
  await expect(sheet.locator('.item[data-key="installed:0000000000000c01"]')).toContainText("In this sandbox");
  await expect(sheet.getByRole("checkbox", { name: "Select code-review", exact: true })).toBeDisabled();
  await sheet.getByRole("checkbox", { name: "Select release-notes", exact: true }).click();
  await sheet.locator("nsb-button.add").click();
  await expect(listed(section)).toHaveText(names("code-review", "release-notes"));
  await expect(changes(page)).toHaveCount(0);
});

test("an_empty_section_says_so", async ({ page }) => {
  const section = await panelSkills(page);
  await rm(section, "code-review").click();
  await rm(section, "release-notes").click();
  await expect(section.locator("nsb-skill-picker .empty")).toHaveText("No skills in this sandbox.");
  await expect(section.getByRole("button", { name: "Add skills" })).toBeVisible();
  // Discard brings them back.
  await changes(page).getByRole("button", { name: "Discard" }).click();
  await expect(listed(section)).toHaveText(names("code-review", "release-notes"));
});

test("remove_moves_focus_to_the_next_row_then_add", async ({ page }) => {
  const section = await panelSkills(page);
  await rm(section, "code-review").click();
  await expect(rm(section, "release-notes")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(section.getByRole("button", { name: "Add skills" })).toBeFocused();
});
