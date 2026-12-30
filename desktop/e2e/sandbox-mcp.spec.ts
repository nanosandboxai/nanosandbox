// A sandbox's MCP servers (sketch 3f, 3h): the sandbox panel's MCP servers
// section (only the sandbox's servers, each with a remove button; Add
// servers adds; changes are staged and the panel's shared changes bar has
// Apply and the one restart dialog), the Sandboxes drawer's MCP tab (its own bar) and the
// New sandbox sheet's MCP servers group, on the test-only IPC stub (stub-mcp.ts).
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The ws screen's panel MCP servers section (the claude pane focused). */
async function panelMcp(page: Page, flags: Record<string, unknown> = {}, rows = 1) {
  await page.addInitScript((f: Record<string, unknown>) => Object.assign(window, f), flags);
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer .body > nsb-sandbox-mcp");
  // The stub's sandbox has github (a default), unless `flags` pick more.
  await expect(section.locator("nsb-mcp-picker .it[data-id]")).toHaveCount(rows);
  return section;
}

/** The stub's sandbox with sentry (OAuth) and legacy-docs (SSE) picked too. */
const PICKED = { __NSB_MCP_SANDBOX_PICKS__: { picked: ["0000000000000d02", "0000000000000d04"], excluded: [] } };

type Loc = ReturnType<Page["locator"]>;
/** Row names as matchers (a row's name is followed by its chips). */
const names = (...n: string[]) => n.map((x) => new RegExp(`^${x}(?:default|Local|Remote|$)`));
const box = (section: Loc, name: string) => section.getByRole("checkbox", { name: `Use ${name}`, exact: true });
const rm = (section: Loc, name: string) => section.getByRole("button", { name: `Remove ${name} from claude-a3f9c1`, exact: true });
const listed = (section: Loc) => section.locator("nsb-mcp-picker .it[data-id] .nm");
/** Add servers → the sheet (on Installed) → tick `names` → Add. */
async function addServers(section: Loc, ...names: string[]): Promise<void> {
  await section.getByRole("button", { name: "Add servers" }).click();
  const sheet = section.locator("nsb-mcp-add-sheet");
  await expect(sheet.getByRole("heading", { name: "Add MCP servers" })).toBeVisible();
  for (const name of names) await sheet.getByRole("checkbox", { name: `Select ${name}`, exact: true }).click();
  await sheet.locator("nsb-button.add").click();
  await expect(sheet.getByRole("heading", { name: "Add MCP servers" })).toBeHidden();
}
/** The panel's shared changes bar, its restart line and its restart dialog. */
const changes = (page: Page) => page.locator("nsb-workspace nsb-ws-drawer .changes.unapplied");
const restartLine = (page: Page) => page.locator("nsb-workspace nsb-ws-drawer .changes.restart-line");
const restartDialog = (page: Page) => page.locator("nsb-workspace nsb-ws-drawer nsb-dialog.restart");

test("apply_on_a_running_sandbox_asks_and_restart_now_restarts_it", async ({ page }) => {
  const section = await panelMcp(page);
  await expect(listed(section)).toHaveText(names("github"));
  // The sandbox.yml's own server: read-only, no remove button.
  await expect(section.locator("nsb-mcp-picker .it.yml")).toContainText("fs");
  await expect(section.locator("nsb-mcp-picker .it.yml nsb-icon-button")).toHaveCount(0);
  await addServers(section, "sentry");
  await rm(section, "github").click();
  await expect(listed(section)).toHaveText(names("sentry"));
  await expect(changes(page)).toContainText("2 changes not applied");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 2 MCP changes?" });
  await expect(dialog).toBeVisible();
  const applies = await page.evaluate(() => window.__NSB_MCP_APPLIES__ ?? []);
  expect(applies).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000d02"], excluded: ["0000000000000d01"] } }]);
  await restartDialog(page).getByRole("button", { name: "Restart now" }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
  await expect(restartLine(page)).toHaveCount(0);
});

test("apply_on_a_stopped_sandbox_notifies_without_a_dialog", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_APPLY_STOPPED__: true });
  await addServers(section, "postgres");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("MCP servers saved — loads on next start");
  await expect(page.getByRole("dialog", { name: /^Restart claude-a3f9c1/ })).toHaveCount(0);
  await expect(changes(page)).toHaveCount(0);
});

test("an_apply_error_offers_recreate", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_APPLY_FAIL__: "MCP server sentry: .claude/.claude.json in the sandbox already has a server named sentry that the app did not add." });
  await addServers(section, "sentry");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Could not apply the MCP servers of claude-a3f9c1" });
  await expect(dialog).toBeVisible();
  await expect(section.locator("nsb-dialog.apply-error")).toContainText("did not add");
  await section.locator("nsb-dialog.apply-error").getByRole("button", { name: "Recreate" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText("Recreating claude-a3f9c1")).toBeVisible();
  expect(await page.evaluate(() => window.__NSB_MCP_PICK_SAVES__ ?? [])).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000d02"], excluded: [] } }]);
});

test("an_agent_without_mcp_says_so", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_AGENT__: "aider" });
  await expect(section).toContainText("This agent can't use MCP servers.");
  await expect(rm(section, "github")).toBeDisabled();
  await expect(section.getByRole("button", { name: "Add servers" })).toBeDisabled();
});

test("codex_rows_for_sse_servers_say_they_are_left_out", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_AGENT__: "codex", ...PICKED }, 3);
  await expect(section.locator('nsb-mcp-picker .it[data-id="0000000000000d04"]')).toContainText("Codex can't use SSE servers");
});

test("connect_from_the_panel_row", async ({ page }) => {
  const section = await panelMcp(page, PICKED, 3);
  const sentry = section.locator('nsb-mcp-picker .it[data-id="0000000000000d02"]');
  // Checked when the panel shows it; a sign-in it needs is a plain Connect at the row's end, not a warning.
  await expect.poll(() => page.evaluate(() => window.__NSB_MCP_CHECKS__ ?? [])).toContain("0000000000000d02");
  const connect = sentry.getByRole("button", { name: "Connect sentry" });
  await expect(connect).toBeVisible();
  await expect(sentry.locator("nsb-tooltip.row-warn")).toHaveCount(0);
  // Rows that need nothing have no action and no menu.
  await expect(section.locator('nsb-mcp-picker .it[data-id="0000000000000d01"] .act')).toHaveCount(0);
  await expect(section.locator('nsb-mcp-picker .it[data-id="0000000000000d01"] nsb-menu')).toHaveCount(0);
  // The action, then More (Ignore), then remove, on one line.
  const [a, m, r] = await Promise.all([connect.boundingBox(), sentry.getByRole("button", { name: "More for sentry" }).boundingBox(), rm(section, "sentry").boundingBox()]);
  expect(a!.x + a!.width).toBeLessThanOrEqual(m!.x + 1);
  expect(m!.x + m!.width).toBeLessThanOrEqual(r!.x + 1);
  expect(Math.abs(a!.y + a!.height / 2 - (r!.y + r!.height / 2))).toBeLessThanOrEqual(1);
  await connect.click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Connected to sentry");
  await expect(sentry.locator(".act")).toHaveCount(0);
  await expect(sentry.locator("nsb-menu")).toHaveCount(0);
  await expect(rm(section, "sentry")).toBeVisible();
  expect(await page.evaluate(() => window.__NSB_MCP_SIGN_INS__)).toEqual(["0000000000000d02"]);
  // No restart: the agent reaches the server through the app's proxy.
  await expect(changes(page)).toHaveCount(0);
  await expect(restartLine(page)).toHaveCount(0);
});

test("a_failed_refresh_shows_try_again_on_the_panel_row", async ({ page }) => {
  const section = await panelMcp(page, { ...PICKED, __NSB_MCP_AUTH__: { sentry: "refresh_failed" } }, 3);
  const sentry = section.locator('nsb-mcp-picker .it[data-id="0000000000000d02"]');
  await expect(sentry.locator(".act")).toContainText("Couldn't refresh");
  // The words stand beside the server's chip, not over it.
  const [chip, act] = [await sentry.locator(".nm nsb-chip").first().boundingBox(), await sentry.locator(".act").boundingBox()];
  expect(chip!.x + chip!.width).toBeLessThanOrEqual(act!.x);
  await expect(sentry.getByRole("button", { name: "Connect sentry" })).toHaveCount(0);
  await sentry.getByRole("button", { name: "Try refreshing sentry again" }).click();
  await expect(sentry.locator(".act")).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_MCP_RETRIES__)).toEqual(["0000000000000d02"]);
});

test("ignore_hides_the_rows_action", async ({ page }) => {
  const section = await panelMcp(page, PICKED, 3);
  const sentry = section.locator('nsb-mcp-picker .it[data-id="0000000000000d02"]');
  await expect(sentry.getByRole("button", { name: "Connect sentry" })).toBeVisible();
  await sentry.getByRole("button", { name: "More for sentry" }).click();
  await page.getByRole("menuitem", { name: "Ignore" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("sentry won't ask again in sandboxes");
  await expect(sentry.locator(".act")).toHaveCount(0);
  await expect(sentry.locator("nsb-menu")).toHaveCount(0);
  await expect(changes(page)).toHaveCount(0);
});

test("slow_check_never_delays_apply", async ({ page }) => {
  // linear's check takes 6 s; Apply runs at once and its row says Checking meanwhile.
  const section = await panelMcp(page, { __NSB_MCP_CHECK_DELAY_MS__: 6000 });
  await section.getByRole("button", { name: "Add servers" }).click();
  const sheet = section.locator("nsb-mcp-add-sheet");
  await sheet.getByRole("tab", { name: /Catalog/ }).click();
  await sheet.locator('.item[data-key="catalog:official/com.linear/linear"] nsb-checkbox').click();
  await sheet.locator("nsb-button.add").click();
  await expect(sheet.getByRole("heading", { name: "Add MCP servers" })).toBeHidden();
  const linear = section.locator("nsb-mcp-picker .it[data-id]", { hasText: "linear" });
  await expect(linear.getByRole("status", { name: "Checking linear" })).toBeVisible();
  const started = Date.now();
  await changes(page).getByRole("button", { name: "Apply" }).click();
  await expect(page.getByRole("dialog", { name: /^Restart claude-a3f9c1 to load/ })).toBeVisible();
  expect(Date.now() - started).toBeLessThan(3000);
  expect((await page.evaluate(() => window.__NSB_MCP_APPLIES__ ?? [])).length).toBe(1);
  // Still checking: no notice about it yet, and the row says so.
  await expect(linear.getByRole("status", { name: "Checking linear" })).toBeVisible();
  await expect(page.locator("nsb-app-toaster")).not.toContainText("need");
});

test("apply_names_the_servers_that_still_need_you", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_APPLY_STOPPED__: true, __NSB_MCP_CHECKED__: ["sentry"] });
  await addServers(section, "sentry");
  await expect(section.getByRole("button", { name: "Connect sentry" })).toBeVisible();
  await changes(page).getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("sentry needs you to connect");
  await expect(page.locator("nsb-app-toaster")).toContainText("claude-a3f9c1 can't use it until then");
});

test("the_proxy_not_running_turns_connect_off", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_AUTH_DOWN__: true, ...PICKED }, 3);
  const sentry = section.locator('nsb-mcp-picker .it[data-id="0000000000000d02"]');
  const connect = sentry.getByRole("button", { name: "Connect sentry" });
  await expect(connect).toBeDisabled();
  await expect(sentry.locator("nsb-button.connect")).toHaveAttribute("title", "The app's MCP sign-in proxy isn't running.");
  await expect(sentry.locator("nsb-tooltip.row-warn")).toHaveCount(0);
});

test("the_sandboxes_drawer_has_an_mcp_tab", async ({ page }) => {
  await openScreen(page, "sb", "overview");
  await page.locator("nsb-sandbox-drawer").getByRole("tab", { name: "MCP" }).click();
  const tab = page.locator("nsb-sandbox-drawer nsb-sandbox-mcp");
  await expect(tab.locator("nsb-mcp-picker .it[data-id]")).toHaveCount(4);
  await box(tab, "postgres").click();
  await expect(tab.locator(".unapplied")).toContainText("1 change not applied");
  await tab.locator(".unapplied").getByRole("button", { name: "Discard" }).click();
  await expect(tab.locator(".unapplied")).toHaveCount(0);
});

test("the_new_sandbox_sheet_sends_its_mcp_picks", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const picker = sheet.locator(".gets .mcp nsb-mcp-picker");
  await expect(picker.locator(".gh")).toContainText("MCP servers 1 of 4");
  await box(picker, "github").click();
  await box(picker, "sentry").click();
  await sheet.getByRole("radio", { name: "Git repo" }).click();
  await expect(sheet.locator(".cmdline")).toContainText("MCP servers picked here");
  await sheet.getByRole("button", { name: /Launch/ }).click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs).toHaveLength(1);
  expect(reqs[0].mcp).toEqual({ picked: ["0000000000000d02"], excluded: ["0000000000000d01"] });
});

// The panel lists the sandbox's MCP servers as its own folding section,
// below Skills (there is no MCP sheet any more).
test("the_sandbox_panel_lists_mcp_servers_below_skills", async ({ page }) => {
  await page.addInitScript(() => Object.assign(window, { __NSB_MCP_APPLY_STOPPED__: true }));
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer .body > nsb-sandbox-mcp");
  await expect(section.locator("nsb-mcp-picker nsb-disclosure").getByRole("button", { name: /^MCP servers/ })).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator("nsb-workspace nsb-ws-drawer nsb-sheet.mcp-sheet")).toHaveCount(0);
  await expect(section.locator("nsb-mcp-picker .it[data-id]")).toHaveCount(1);
  await expect(section.locator("nsb-mcp-picker .it.yml")).toContainText("fs");
  await addServers(section, "postgres");
  await changes(page).getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("MCP servers saved — loads on next start");
  // The Skills section comes first.
  const skills = await page.locator("nsb-workspace nsb-ws-drawer .body > nsb-sandbox-skills").boundingBox();
  const mcp = await section.boundingBox();
  expect(skills!.y).toBeLessThan(mcp!.y);
});

test("removing_then_apply_asks_to_restart_a_running_sandbox", async ({ page }) => {
  const section = await panelMcp(page, PICKED, 3);
  await rm(section, "sentry").click();
  await expect(listed(section)).toHaveText(names("github", "legacy-docs"));
  await changes(page).getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 1 MCP change?" });
  await expect(dialog).toBeVisible();
  expect(await page.evaluate(() => window.__NSB_MCP_APPLIES__ ?? [])).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000d04"], excluded: [] } }]);
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
  await restartDialog(page).getByRole("button", { name: "Restart now" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
});

test("removing_from_a_stopped_sandbox_applies_without_restart_prompt", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_APPLY_STOPPED__: true });
  await rm(section, "github").click();
  await expect(section.locator("nsb-mcp-picker .it[data-id]")).toHaveCount(0);
  await changes(page).getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("MCP servers saved — loads on next start");
  await expect(page.getByRole("dialog", { name: /^Restart claude-a3f9c1/ })).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual([]);
});

test("removed_item_can_be_added_back_from_the_add_sheet", async ({ page }) => {
  const section = await panelMcp(page);
  await rm(section, "github").click();
  // Only the sandbox.yml row is left: no empty line while it has one.
  await expect(section.locator("nsb-mcp-picker .it[data-id]")).toHaveCount(0);
  await expect(changes(page)).toContainText("1 change not applied");
  await addServers(section, "github");
  await expect(listed(section)).toHaveText(names("github"));
  await expect(changes(page)).toHaveCount(0);
});
