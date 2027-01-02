// The sandbox panel's sections (sketch 3f–3h): Sessions, Skills, MCP servers, then
// Outputs and Changes, each folding (kit nsb-disclosure, remembered), and the one
// changes bar above the actions for what Skills and MCP servers hold, on the
// test-only IPC stub (stub-skills.ts, stub-mcp.ts).
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const drawerOf = (page: Page) => page.locator("nsb-workspace nsb-ws-drawer");
/** A panel row's remove button (the panel lists only the sandbox's items). */
const rm = (scope: ReturnType<Page["locator"]>, name: string) => scope.getByRole("button", { name: `Remove ${name} from claude-a3f9c1`, exact: true });

async function openPanel(page: Page) {
  await page.setViewportSize({ width: 1180, height: 820 });
  await openScreen(page, "ws");
  const drawer = drawerOf(page);
  await expect(drawer.locator("nsb-sandbox-skills nsb-skill-picker .it")).toHaveCount(2);
  await expect(drawer.locator("nsb-sandbox-mcp nsb-mcp-picker .it[data-id]")).toHaveCount(1);
  return drawer;
}

test("sections_come_in_order_fold_and_stay_folded", async ({ page }) => {
  const drawer = await openPanel(page);
  const tops = await Promise.all(
    ["nsb-sandbox-sessions", "nsb-sandbox-skills", "nsb-sandbox-mcp", "[data-section=secrets]", "[data-section=variables]", "[data-section=outputs]", "[data-section=changes]"].map(async (sel) => (await drawer.locator(`.body > ${sel}`).boundingBox())!.y)
  );
  expect([...tops].sort((a, b) => a - b)).toEqual(tops);
  // No count chips, no Shell.
  await expect(drawer.locator(".counts")).toHaveCount(0);
  await expect(drawer.locator(".bar").getByRole("button", { name: "Shell" })).toHaveCount(0);
  // Fold Skills: its rows go, its Choose stays on the line.
  const skills = drawer.locator("nsb-sandbox-skills nsb-disclosure");
  const skillsHead = skills.getByRole("button", { name: /^Skills/ });
  await expect(skillsHead).toHaveAttribute("aria-expanded", "true");
  await skillsHead.click();
  await expect(skillsHead).toHaveAttribute("aria-expanded", "false");
  await expect(rm(drawer.locator("nsb-sandbox-skills"), "code-review")).toBeHidden();
  await expect(drawer.locator("nsb-sandbox-skills").getByRole("button", { name: "Choose skills" })).toBeVisible();
  // Remembered: a reload opens it folded.
  await page.reload();
  await expect(drawerOf(page).locator("nsb-sandbox-skills nsb-disclosure").getByRole("button", { name: /^Skills/ })).toHaveAttribute("aria-expanded", "false");
  await expect(drawerOf(page).locator("[data-section=changes]").getByRole("button", { name: /^Changes/ })).toHaveAttribute("aria-expanded", "true");
});

test("a_folded_section_with_changes_shows_its_dot", async ({ page }) => {
  const drawer = await openPanel(page);
  await rm(drawer.locator("nsb-sandbox-mcp"), "github").click();
  const mcp = drawer.locator("nsb-sandbox-mcp nsb-disclosure");
  await mcp.getByRole("button", { name: /^MCP servers/ }).click();
  await expect(mcp.getByRole("img", { name: "Changes not applied" })).toBeVisible();
  await expect(drawer.locator(".changes.unapplied")).toContainText("1 change not applied");
  await expect(drawer.locator(".changes.unapplied")).toContainText("1 MCP server");
});

test("one_apply_writes_both_sections_and_asks_once_to_restart", async ({ page }) => {
  const drawer = await openPanel(page);
  await rm(drawer.locator("nsb-sandbox-skills"), "release-notes").click();
  await rm(drawer.locator("nsb-sandbox-mcp"), "github").click();
  const bar = drawer.locator(".changes.unapplied");
  await expect(bar).toContainText("2 changes not applied");
  await expect(bar).toContainText("1 skill, 1 MCP server");
  await bar.getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 2 changes?" });
  await expect(dialog).toBeVisible();
  expect(await page.evaluate(() => (window.__NSB_SKILL_APPLIES__ ?? []).length)).toBe(1);
  expect(await page.evaluate(() => (window.__NSB_MCP_APPLIES__ ?? []).length)).toBe(1);
  await drawer.locator("nsb-dialog.restart").getByRole("button", { name: "Restart now" }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
  await expect(drawer.locator(".changes")).toHaveCount(0);
});

test("discard_puts_both_sections_back", async ({ page }) => {
  const drawer = await openPanel(page);
  await rm(drawer.locator("nsb-sandbox-skills"), "release-notes").click();
  await rm(drawer.locator("nsb-sandbox-mcp"), "github").click();
  await drawer.locator(".changes.unapplied").getByRole("button", { name: "Discard" }).click();
  await expect(drawer.locator(".changes")).toHaveCount(0);
  await expect(rm(drawer.locator("nsb-sandbox-skills"), "release-notes")).toBeVisible();
  await expect(rm(drawer.locator("nsb-sandbox-mcp"), "github")).toBeVisible();
});

test("snapshots_open_from_the_more_menu", async ({ page }) => {
  const drawer = await openPanel(page);
  await drawer.getByRole("button", { name: "More actions for claude-a3f9c1" }).click();
  await page.getByRole("menuitem", { name: "Snapshots" }).click();
  await expect(page.getByRole("dialog", { name: "Snapshots" })).toBeVisible();
});

// §3a alignment: the bar's Discard and Apply share one height and centre and
// end on the panel body's right edge; the section headers start on one left
// edge and their list buttons end on the rows' right edge.
test("the_sections_and_the_bar_are_aligned", async ({ page }) => {
  const drawer = await openPanel(page);
  await rm(drawer.locator("nsb-sandbox-skills"), "release-notes").click();
  const bar = drawer.locator(".changes.unapplied");
  const discard = (await bar.getByRole("button", { name: "Discard" }).boundingBox())!;
  const apply = (await bar.getByRole("button", { name: "Apply" }).boundingBox())!;
  expect(Math.abs(discard.height - apply.height)).toBeLessThan(1);
  expect(Math.abs(discard.y + discard.height / 2 - (apply.y + apply.height / 2))).toBeLessThan(1);
  const heads = await Promise.all(
    [
      drawer.locator("nsb-sandbox-skills nsb-disclosure").getByRole("button", { name: /^Skills/ }),
      drawer.locator("nsb-sandbox-mcp nsb-disclosure").getByRole("button", { name: /^MCP servers/ }),
      drawer.locator("[data-section=changes]").getByRole("button", { name: /^Changes/ })
    ].map(async (l) => (await l.boundingBox())!.x)
  );
  expect(Math.max(...heads) - Math.min(...heads)).toBeLessThan(1);
  const row = (await drawer.locator("nsb-sandbox-skills nsb-skill-picker .it").first().boundingBox())!;
  for (const name of ["Choose skills", "Choose servers"]) {
    const b = (await drawer.getByRole("button", { name }).boundingBox())!;
    expect(Math.abs(b.x + b.width - (row.x + row.width))).toBeLessThan(1);
  }
  // A head's text starts 10px inside its hover area, where the rows start.
  expect(Math.abs(row.x - (heads[0]! + 10))).toBeLessThan(1);
});
