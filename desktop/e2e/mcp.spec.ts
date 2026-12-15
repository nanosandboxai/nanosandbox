// The MCP servers page (sketch 5m-5p) on the IPC stub (stub-mcp.ts): Add
// servers from the catalog and an import in one call, a catalog server that
// needs input, a partial failure, Test connection, editing a secret, bulk
// delete and Add catalog.
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const rows = (view: Locator) => view.locator('table[aria-label="MCP servers"] > tbody > tr');
const row = (view: Locator, name: string) => rows(view).filter({ has: view.page().locator(`td.name[title="${name}"]`) });
/** The toasts (the stack moves into an open sheet or dialog, so it is found by its own tag). */
const toasts = (page: Page) => page.locator("nsb-toaster nsb-toast");

async function openPage(page: Page): Promise<Locator> {
  await openScreen(page, "mcp");
  const view = page.locator("nsb-mcp");
  await expect(view.getByRole("heading", { name: "MCP servers" })).toBeVisible();
  await expect(rows(view)).toHaveCount(4);
  return view;
}

/** Open Add servers and tick Linear (catalog) and notion (imported from Cursor's config). */
async function tickTwo(view: Locator): Promise<Locator> {
  await view.getByRole("button", { name: "Add servers" }).click();
  const sheet = view.locator("nsb-mcp-add-sheet");
  await expect(sheet.getByRole("heading", { name: "Add MCP servers" })).toBeVisible();
  const box = (key: string) => sheet.locator(`.item[data-key="${key}"] nsb-checkbox`);
  await box("catalog:official/com.linear/linear").click();
  await sheet.getByRole("tab", { name: /Import/ }).click();
  await sheet.getByRole("button", { name: "Cursor" }).click();
  const from = "/Users/me/.cursor/mcp.json";
  await expect(sheet.locator(`.item[data-key="import:${from}#postgres"]`)).toContainText("Already installed: postgres");
  await expect(box(`import:${from}#postgres`)).toHaveAttribute("disabled", "");
  await box(`import:${from}#notion`).click();
  // The catalog tick is kept across tabs.
  await sheet.getByRole("tab", { name: /Catalog/ }).click();
  await expect(box("catalog:official/com.linear/linear")).toHaveAttribute("checked", "");
  await expect(sheet.locator("nsb-button.add")).toHaveText("Add 2 servers");
  return sheet;
}

test("adds_a_catalog_server_and_an_import_in_one_go", async ({ page }) => {
  const view = await openPage(page);
  await expect(row(view, "github")).toContainText("Custom");
  await expect(row(view, "sentry")).toContainText("Official MCP registry");
  await expect(row(view, "postgres")).toContainText("Imported");
  await expect(row(view, "legacy-docs")).toContainText("Remote · SSE");
  const sheet = await tickTwo(view);
  await sheet.locator("nsb-button.add").click();
  await expect(sheet.getByRole("heading", { name: "Add MCP servers" })).toBeHidden();
  await expect(rows(view)).toHaveCount(6);
  await expect(row(view, "linear")).toContainText("Official MCP registry");
  await expect(row(view, "notion")).toContainText("Imported");
  await expect(toasts(page)).toHaveCount(1);
  await expect(toasts(page)).toContainText("Added 2 MCP servers");
});

test("a_failed_server_is_named_and_the_sheet_stays_open", async ({ page }) => {
  const view = await openPage(page);
  await page.evaluate(() => (window.__NSB_MCP_ADD_FAIL__ = "linear"));
  const sheet = await tickTwo(view);
  await sheet.locator("nsb-button.add").click();
  await expect(rows(view)).toHaveCount(5);
  await expect(toasts(page)).toHaveCount(1);
  await expect(toasts(page)).toContainText("could not add linear");
  await expect(sheet.getByRole("heading", { name: "Add MCP servers" })).toBeVisible();
  await expect(sheet.locator("nsb-button.add")).toHaveText("Add server");
});

test("a_catalog_server_that_needs_a_key_opens_the_dialog", async ({ page }) => {
  const view = await openPage(page);
  await view.getByRole("button", { name: "Add servers" }).click();
  const sheet = view.locator("nsb-mcp-add-sheet");
  await expect(sheet.locator('.item[data-key="catalog:official/io.github.acme/weather"]')).toContainText("needs your input");
  await sheet.locator('.item[data-key="catalog:official/io.github.acme/weather"] nsb-checkbox').click();
  const dialog = sheet.locator("nsb-mcp-dialog");
  await expect(dialog.getByRole("dialog", { name: "New MCP server" })).toBeVisible();
  await expect(dialog.getByLabel("Name", { exact: true })).toHaveValue("weather");
  await expect(dialog).toContainText("Your API key from acme.dev");
  // Not ticked: it is added from the dialog.
  await expect(sheet.locator("nsb-button.add")).toHaveText("Add servers");
  await dialog.getByLabel("Value of WEATHER_API_KEY").fill("k-123");
  await dialog.locator("nsb-button.save").click();
  await expect(dialog.getByRole("dialog", { name: "New MCP server" })).toBeHidden();
  await expect(toasts(page)).toContainText("weather added");
  await expect(row(view, "weather")).toContainText("Official MCP registry");
  await expect(sheet.locator('.item[data-key="catalog:official/io.github.acme/weather"]')).toContainText("Installed");
});

test("new_remote_server_tests_its_connection", async ({ page }) => {
  const view = await openPage(page);
  await view.getByRole("button", { name: "New server" }).click();
  const dialog = view.locator("nsb-mcp-dialog.editor");
  await expect(dialog.getByRole("dialog", { name: "New MCP server" })).toBeVisible();
  // Local: no Test connection.
  await expect(dialog.locator("nsb-button.test")).toHaveCount(0);
  await dialog.getByRole("radio", { name: "Remote" }).click();
  await expect(dialog.getByRole("radio", { name: "Streamable HTTP" })).toHaveAttribute("aria-checked", "true");
  await dialog.getByLabel("Name", { exact: true }).fill("tracker");
  await dialog.getByLabel("URL", { exact: true }).fill("https://mcp.tracker.dev/mcp");
  await dialog.getByRole("button", { name: "Test connection" }).click();
  await expect(dialog.locator(".result")).toContainText("Connected: sentry-mcp 1.2.0 · 14 tools");
  await dialog.getByLabel("URL", { exact: true }).fill("https://denied.example/mcp");
  await dialog.getByRole("button", { name: "Test connection" }).click();
  await expect(dialog.locator(".result")).toContainText("HTTP 401");
  // A server that signs in with OAuth is reachable: the agent signs in.
  await dialog.getByLabel("URL", { exact: true }).fill("https://mcp.oauth.example/mcp");
  await dialog.getByRole("button", { name: "Test connection" }).click();
  await expect(dialog.locator(".result")).toContainText("Signs in with OAuth");
  await dialog.locator("nsb-button.save").click();
  await expect(toasts(page)).toContainText("tracker added");
  await expect(row(view, "tracker")).toContainText("Remote");
});

test("edit_keeps_a_stored_secret", async ({ page }) => {
  const view = await openPage(page);
  await row(view, "github").getByRole("button", { name: "Edit github" }).click();
  const dialog = view.locator("nsb-mcp-dialog.editor");
  await expect(dialog.getByRole("dialog", { name: "Edit github" })).toBeVisible();
  const value = dialog.getByLabel("Value of GITHUB_TOKEN");
  await expect(value).toHaveValue("");
  await expect(value).toHaveAttribute("placeholder", "Stored — leave empty to keep");
  await dialog.getByLabel("Description", { exact: true }).fill("Repos and PRs");
  await dialog.locator("nsb-button.save").click();
  await expect(toasts(page)).toContainText("github saved");
  await expect(row(view, "github")).toContainText("Repos and PRs");
  const saved = await page.evaluate(() => window.__NSB_MCP_SAVES__?.at(-1));
  expect(saved?.transport).toEqual({ kind: "stdio", command: "npx", args: ["-y", "@modelcontextprotocol/server-github"], env: [{ key: "GITHUB_TOKEN", value: null, secret: true }] });
});

test("bulk_delete_names_the_sandboxes_and_deletes_in_one_call", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_MCP_USAGE__ = { postgres: ["sb-a", "sb-b"], "legacy-docs": ["sb-b"] };
  });
  const view = await openPage(page);
  await row(view, "postgres").getByRole("checkbox").click();
  await row(view, "legacy-docs").getByRole("checkbox").click();
  await expect(view.locator(".selbar")).toContainText("2 selected");
  await view.locator(".selbar").getByRole("button", { name: "Delete" }).click();
  await expect(view.getByRole("alertdialog", { name: "Delete 2 MCP servers?" })).toBeVisible();
  await expect(view.locator("nsb-dialog.confirm[open]")).toContainText("Used by sb-a and sb-b.");
  await view.locator("nsb-dialog.confirm nsb-button", { hasText: "Delete" }).click();
  await expect(rows(view)).toHaveCount(2);
  await expect(toasts(page)).toContainText("Deleted 2 MCP servers");
});

test("catalogs_add_one_and_refuse_an_unreachable_one", async ({ page }) => {
  const view = await openPage(page);
  await view.getByRole("button", { name: "Catalogs" }).click();
  const sheet = view.locator("nsb-mcp-catalogs");
  await expect(sheet.getByRole("heading", { name: "Catalogs" })).toBeVisible();
  await expect(sheet.locator('.item[data-id="official"]')).toContainText("3 MCP servers");
  // The built-in registry can be switched off and removed.
  await expect(sheet.getByRole("switch", { name: "Use Official MCP registry" })).toBeVisible();
  await expect(sheet.locator('.item[data-id="official"] nsb-button.remove')).toHaveCount(1);
  await expect(sheet.locator('nsb-button.add-catalog[slot="actions"]')).toHaveCount(1);
  await sheet.getByRole("button", { name: "Add catalog" }).click();
  const dialog = sheet.getByRole("dialog", { name: "Add catalog" });
  await sheet.getByLabel("Name", { exact: true }).fill("Broken");
  await sheet.getByLabel("URL", { exact: true }).fill("https://unreachable.example/v0");
  await sheet.locator("nsb-dialog.add nsb-button.save").click();
  await expect(sheet.locator("nsb-text-field.url")).toContainText("connection refused");
  await expect(dialog).toBeVisible();
  await sheet.getByLabel("Name", { exact: true }).fill("Team");
  await sheet.getByLabel("URL", { exact: true }).fill("https://registry.team.dev");
  await sheet.locator("nsb-dialog.add nsb-button.save").click();
  await expect(dialog).toBeHidden();
  await expect(toasts(page)).toContainText("Catalog Team added — 0 MCP servers");
  await expect(sheet.locator(".item")).toHaveCount(2);
});

// context7 (sketch 5n): its API key is optional, so it is added at once,
// without the key; no dialog opens.
test("a_catalog_server_with_an_optional_key_is_added_without_it", async ({ page }) => {
  const view = await openPage(page);
  await view.getByRole("button", { name: "Add servers" }).click();
  const sheet = view.locator("nsb-mcp-add-sheet");
  await sheet.locator('.item[data-key="catalog:official/io.github.upstash/context7"] nsb-checkbox').click();
  await expect(sheet.locator("nsb-mcp-dialog").getByRole("dialog")).toHaveCount(0);
  await sheet.locator("nsb-button.add").click();
  await expect(rows(view)).toHaveCount(5);
  await expect(row(view, "context7")).toContainText("Remote");
  const saved = await page.evaluate(() => window.__NSB_MCP_SAVES__ ?? []);
  expect(saved.at(-1)?.transport).toEqual({ kind: "http", url: "https://mcp.context7.com/mcp", headers: [{ key: "Authorization", value: null, secret: true }] });
});
