// A sandbox's MCP servers (sketch 3h): the sandbox panel's MCP sheet (the
// MCP N chip; staged ticks, Apply, the restart dialog), the Sandboxes
// drawer's MCP tab and the New sandbox sheet's MCP servers group, on the
// test-only IPC stub (stub-mcp.ts).
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The ws screen's panel MCP sheet (the claude pane focused), opened from its MCP chip. */
async function panelMcp(page: Page, flags: Record<string, unknown> = {}) {
  await page.addInitScript((f: Record<string, unknown>) => Object.assign(window, f), flags);
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  await drawer.locator(".counts").getByRole("button", { name: /^MCP/ }).click();
  const section = drawer.locator("nsb-sheet.mcp-sheet nsb-sandbox-mcp");
  await expect(section.locator("nsb-mcp-picker .it[data-id]")).toHaveCount(4);
  return section;
}

const box = (section: ReturnType<Page["locator"]>, name: string) => section.getByRole("checkbox", { name: `Use ${name}`, exact: true });

test("apply_on_a_running_sandbox_asks_and_restart_now_restarts_it", async ({ page }) => {
  const section = await panelMcp(page);
  await expect(box(section, "github")).toBeChecked();
  await expect(box(section, "sentry")).not.toBeChecked();
  // The sandbox.yml's own server: read-only.
  await expect(section.locator("nsb-mcp-picker .it.yml")).toContainText("fs");
  await box(section, "sentry").click();
  await box(section, "github").click();
  await expect(section.locator(".unapplied")).toContainText("2 changes not applied");
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  const dialog = page.getByRole("dialog", { name: "Restart claude-a3f9c1 to load 2 MCP changes?" });
  await expect(dialog).toBeVisible();
  const applies = await page.evaluate(() => window.__NSB_MCP_APPLIES__ ?? []);
  expect(applies).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["0000000000000d02"], excluded: ["0000000000000d01"] } }]);
  await section.locator("nsb-dialog.restart").getByRole("button", { name: "Restart now" }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(() => page.evaluate(() => window.__NSB_RESTARTS__ ?? [])).toEqual(["claude-a3f9c1"]);
  await expect(section.locator(".restart-line")).toHaveCount(0);
});

test("apply_on_a_stopped_sandbox_notifies_without_a_dialog", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_APPLY_STOPPED__: true });
  await box(section, "postgres").click();
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  // The sheet is open: the toast stack sits in it (nsb-app-toaster).
  await expect(page.getByText("MCP servers saved — loads on next start")).toBeVisible();
  await expect(page.getByRole("dialog", { name: /^Restart claude-a3f9c1/ })).toHaveCount(0);
  await expect(section.locator(".unapplied")).toHaveCount(0);
});

test("an_apply_error_offers_recreate", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_APPLY_FAIL__: "MCP server sentry: .claude/.claude.json in the sandbox already has a server named sentry that the app did not add." });
  await box(section, "sentry").click();
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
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
  await expect(box(section, "github")).toBeDisabled();
  await expect(section.getByRole("button", { name: "Add servers" })).toBeDisabled();
});

test("codex_rows_for_sse_servers_say_they_are_left_out", async ({ page }) => {
  const section = await panelMcp(page, { __NSB_MCP_AGENT__: "codex" });
  await expect(section.locator('nsb-mcp-picker .it[data-id="0000000000000d04"]')).toContainText("Codex can't use SSE servers");
});

test("the_sandboxes_drawer_has_an_mcp_tab", async ({ page }) => {
  await openScreen(page, "sb");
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
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const picker = sheet.locator("section.grp.mcp nsb-mcp-picker");
  await expect(picker.locator(".gh")).toContainText("MCP servers 1 of 4");
  await box(picker, "github").click();
  await box(picker, "sentry").click();
  await expect(sheet.locator(".cmdline")).toContainText("MCP servers picked here");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs).toHaveLength(1);
  expect(reqs[0].mcp).toEqual({ picked: ["0000000000000d02"], excluded: ["0000000000000d01"] });
});

// The panel also lists the sandbox's MCP servers inline, below Skills
// (the same section as the MCP sheet); an Apply there stages and applies alike.
test("the_sandbox_panel_lists_mcp_servers_below_skills", async ({ page }) => {
  await page.addInitScript(() => Object.assign(window, { __NSB_MCP_APPLY_STOPPED__: true }));
  await openScreen(page, "ws");
  const section = page.locator("nsb-workspace nsb-ws-drawer .body > nsb-sandbox-mcp");
  await expect(section.locator("nsb-mcp-picker .cap")).toHaveText("MCP servers");
  await expect(section.locator("nsb-mcp-picker .it[data-id]")).toHaveCount(4);
  await expect(section.locator("nsb-mcp-picker .it.yml")).toContainText("fs");
  await box(section, "postgres").click();
  await section.locator(".unapplied").getByRole("button", { name: "Apply" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("MCP servers saved — loads on next start");
  // The Skills section comes first.
  const skills = await page.locator("nsb-workspace nsb-ws-drawer .body > nsb-sandbox-skills").boundingBox();
  const mcp = await section.boundingBox();
  expect(skills!.y).toBeLessThan(mcp!.y);
});
