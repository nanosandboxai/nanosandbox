// A sandbox's skills (sketch 3f, 3g): the sandbox panel's Skills section
// below Changed files (staged ticks, Apply, the restart dialog), the
// Sandboxes drawer's Skills tab and the New sandbox sheet's Skills group,
// on the test-only IPC stub (stub-skills.ts).
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The ws screen's panel Skills section (the claude pane focused). */
async function panelSkills(page: Page, flags: Record<string, unknown> = {}) {
  await page.addInitScript((f: Record<string, unknown>) => Object.assign(window, f), flags);
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer nsb-sandbox-skills");
  await expect(section.locator("nsb-skill-picker .it")).toHaveCount(4);
  return section;
}

const box = (section: ReturnType<Page["locator"]>, name: string) => section.getByRole("checkbox", { name: `Use ${name}`, exact: true });

test("apply_on_a_running_sandbox_asks_and_restart_now_restarts_it", async ({ page }) => {
  const section = await panelSkills(page);
  await expect(box(section, "code-review")).toBeChecked();
  await expect(box(section, "sql-conventions")).not.toBeChecked();
  await expect(section.locator(".unapplied")).toHaveCount(0);
  await box(section, "sql-conventions").click();
  await box(section, "code-review").click();
  await expect(section.locator(".unapplied")).toContainText("2 changes not applied");
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 2 skill changes?" });
  await expect(dialog).toBeVisible();
  await expect(section.locator("nsb-dialog.restart")).toContainText("The agent restarts and continues your last conversation. Text typed in the terminal and not sent is lost.");
  const applies = await page.evaluate(() => window.__NSB_SKILL_APPLIES__ ?? []);
  expect(applies).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000c03"], excluded: ["0000000000000c01"] } }]);
  await section.locator("nsb-dialog.restart").getByRole("button", { name: "Restart now" }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
  await expect(page.locator("nsb-app-toaster")).toContainText("Restarting claude-a3f9c1");
  await expect(section.locator(".restart-line")).toHaveCount(0);
  await expect(section.locator(".unapplied")).toHaveCount(0);
});

test("later_leaves_restart_to_load_changes", async ({ page }) => {
  const section = await panelSkills(page);
  await box(section, "sql-conventions").click();
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 1 skill change?" });
  await expect(dialog).toBeVisible();
  await section.locator("nsb-dialog.restart").getByRole("button", { name: "Later" }).click();
  await expect(dialog).toBeHidden();
  await expect(section.locator(".restart-line")).toContainText("Restart to load changes");
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
  await section.locator(".restart-line").getByRole("button", { name: "Restart" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
  await expect(section.locator(".restart-line")).toHaveCount(0);
});

test("apply_on_a_stopped_sandbox_notifies_without_a_dialog", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_STOPPED__: true });
  await box(section, "sql-conventions").click();
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Skills saved — loads on next start");
  await expect(page.getByRole("dialog", { name: /^Restart claude-a3f9c1/ })).toHaveCount(0);
  await expect(section.locator(".unapplied")).toHaveCount(0);
  await expect(section.locator(".restart-line")).toHaveCount(0);
});

test("an_apply_error_offers_recreate", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_FAIL__: "Could not write state/.claude/skills/sql-conventions/SKILL.md: disk full" });
  await box(section, "sql-conventions").click();
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Could not apply the skills of claude-a3f9c1" });
  await expect(dialog).toBeVisible();
  await expect(section.locator("nsb-dialog.apply-error")).toContainText("disk full");
  // The ticks stay staged.
  await expect(section.locator(".unapplied")).toContainText("1 change not applied");
  await section.locator("nsb-dialog.apply-error").getByRole("button", { name: "Recreate" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("Recreating claude-a3f9c1");
  // The recreate gets the staged picks: they are saved first.
  expect(await page.evaluate(() => window.__NSB_SKILL_PICK_SAVES__ ?? [])).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000c03"], excluded: [] } }]);
});

test("an_apply_error_of_an_imported_sandbox_offers_no_recreate", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_FAIL__: "Could not write state/.agents/skills/sql-conventions/SKILL.md: disk full", __NSB_SKILLS_NO_RECREATE__: true });
  await box(section, "sql-conventions").click();
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Could not apply the skills of claude-a3f9c1" });
  await expect(dialog).toBeVisible();
  const errorDialog = section.locator("nsb-dialog.apply-error");
  await expect(errorDialog).toContainText("import its sandbox.yml again");
  await expect(errorDialog.getByRole("button", { name: "Recreate" })).toHaveCount(0);
  await errorDialog.getByRole("button", { name: "Close" }).click();
  await expect(dialog).toBeHidden();
  await expect(section.locator(".unapplied")).toContainText("1 change not applied");
  expect(await page.evaluate(() => window.__NSB_SKILL_PICK_SAVES__ ?? [])).toEqual([]);
});

test("an_agent_without_skill_files_says_so", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILLS_UNSUPPORTED__: true });
  await expect(section).toContainText("This agent can't use skills yet");
  await expect(box(section, "code-review")).toBeDisabled();
  await expect(section.getByRole("button", { name: "Add skills" })).toBeDisabled();
});

test("the_sandboxes_drawer_has_a_skills_tab", async ({ page }) => {
  await openScreen(page, "sb");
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
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const picker = sheet.locator("section.grp.skills nsb-skill-picker");
  await expect(picker.locator(".gh")).toContainText("Skills 2 of 4");
  await expect(box(picker, "release-notes")).toBeChecked();
  await box(picker, "release-notes").click();
  await box(picker, "k8s-debug").click();
  await expect(picker.locator(".gh")).toContainText("Skills 2 of 4");
  await expect(sheet.locator(".cmdline")).toContainText("skills picked here");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs).toHaveLength(1);
  expect(reqs[0].skills).toEqual({ picked: ["0000000000000c04"], excluded: ["0000000000000c02"] });
});

// §3a alignment: the bar's Discard and Apply share one height and centre;
// Add skills ends on the rows' right edge; the checkboxes start on the
// Changed files rows' left edge.
test("the_skills_section_is_aligned", async ({ page }) => {
  const section = await panelSkills(page);
  await box(section, "sql-conventions").click();
  const bar = section.locator(".unapplied");
  const discard = await bar.getByRole("button", { name: "Discard" }).boundingBox();
  const apply = await bar.getByRole("button", { name: "Apply" }).boundingBox();
  expect(discard && apply).toBeTruthy();
  expect(Math.abs(discard!.height - apply!.height)).toBeLessThan(1);
  expect(Math.abs(discard!.y - apply!.y)).toBeLessThan(1);
  const add = await section.getByRole("button", { name: "Add skills" }).boundingBox();
  const row = await section.locator("nsb-skill-picker .it").first().boundingBox();
  expect(Math.abs(add!.x + add!.width - (row!.x + row!.width))).toBeLessThan(1);
  const files = await page.locator("nsb-ws-drawer section.files").boundingBox();
  expect(Math.abs(row!.x - files!.x)).toBeLessThan(1);
});

// The Workspace panel stays mounted while Sandboxes shows: an Apply in the
// drawer's Skills tab drops the panel's staged ticks and it shows the new picks.
test("an_apply_in_the_drawer_reaches_the_workspace_panel", async ({ page }) => {
  const section = await panelSkills(page, { __NSB_SKILL_APPLY_STOPPED__: true });
  await box(section, "k8s-debug").click();
  await expect(section.locator(".unapplied")).toContainText("1 change not applied");
  await page.locator("nsb-rail").getByRole("button", { name: /Sandboxes/ }).click();
  await page.locator("nsb-sandboxes").getByRole("row", { name: /claude-a3f9c1/ }).click();
  const tab = page.locator("nsb-sandbox-drawer nsb-sandbox-skills");
  await page.locator("nsb-sandbox-drawer").getByRole("tab", { name: "Skills" }).click();
  await box(tab, "sql-conventions").click();
  await tab.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Skills changed elsewhere — review again");
  await page.locator("nsb-rail").getByRole("button", { name: /Workspace/ }).click();
  await expect(box(section, "sql-conventions")).toBeChecked();
  await expect(box(section, "k8s-debug")).not.toBeChecked();
  await expect(section.locator(".unapplied")).toHaveCount(0);
});
