// The identities of an add-on's place, on the test-only IPC stub.
import { expect, test, type Page } from "@playwright/test";
import type { AddOnSandbox } from "../src/ipc/bindings/AddOnSandbox";
import type { AddOnView } from "../src/ipc/bindings/AddOnView";
import type { PlaceIdentity } from "../src/ipc/bindings/PlaceIdentity";
import { capture, openScreen } from "./support/app";

const view = (identities: boolean, sandboxes: AddOnSandbox[] = []): AddOnView => ({
  name: "Acme Lab", account: null, menu: [], foot: null, dialog: null, places: [{ id: "lab", name: "Acme Lab", icon: "cloud", off: null, sandboxes, identities }]
});
const BOT: PlaceIdentity = { id: "i1", name: "nightly-build", about: "sandboxes:read, sandboxes:write, sandboxes:exec", on: true, used_ms: Date.now() - 7_300_000 };

async function app(page: Page, shown: AddOnView, all: PlaceIdentity[] = []): Promise<void> {
  await page.addInitScript(([v, i]) => {
    window.localStorage.setItem("menu.slim", "false");
    window.__NSB_ADDON__ = v;
    window.__NSB_IDENTITIES__ = i;
  }, [shown, all] as const);
  await openScreen(page, "sb");
}
const item = (page: Page) => page.locator("nsb-rail").getByRole("button", { name: "Identities", exact: true });
const acts = (page: Page) => page.evaluate(() => window.__NSB_ADDON_ACTS__ ?? []);

test("there_is_a_page_for_them_only_with_a_place_that_has_them", async ({ page }) => {
  await app(page, view(false));
  await expect(page.locator("nsb-rail").getByRole("button", { name: "Secrets", exact: true })).toBeVisible();
  await expect(item(page)).toHaveCount(0);
  await page.evaluate((v) => window.__NSB_ADDON_SHOW__?.(v), view(true));
  await item(page).click();
  await expect(page.getByText("No identities in Acme Lab yet.")).toBeVisible();
  await capture(page, "place-identities-none");
  await page.getByRole("button", { name: "Manage on web" }).click();
  await expect.poll(() => acts(page)).toEqual(["lab identities"]);
  // The place is gone while its page is open.
  await page.evaluate((v) => window.__NSB_ADDON_SHOW__?.(v), view(false));
  await expect(page.getByText("There are no identities to show now.")).toBeVisible();
});

test("one_is_turned_off_after_a_question", async ({ page }) => {
  await app(page, view(true), [BOT, { ...BOT, id: "i2", name: "old", on: false, used_ms: null }]);
  await item(page).click();
  const rows = page.getByRole("table", { name: "Identities in Acme Lab" }).locator("tbody tr");
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(1).getByRole("button")).toHaveCount(0);
  await capture(page, "place-identities");
  const off = page.getByRole("button", { name: "Turn off nightly-build" });
  const ask = page.locator("nsb-place-identities").getByRole("button", { name: "Turn off", exact: true });
  // A refusal is shown, and it stays on.
  await page.evaluate(() => (window.__NSB_ADDON_REFUSES__ = "The place can't be reached."));
  await off.click();
  await capture(page, "place-identities-off");
  await ask.click();
  await expect(page.getByText("The place can't be reached.")).toBeVisible();
  await expect(rows.first()).toContainText("On");
  await off.click();
  await ask.click();
  await expect(rows.first()).toContainText("Off");
  await expect(off).toHaveCount(0);
});

test("a_sandbox_that_needs_a_yes_offers_to_ask_for_it", async ({ page }) => {
  const box: AddOnSandbox = {
    id: "a1", name: "claude-1", agent: "claude", state: "running", project: null, branch: null, started_ms: Date.now() - 60_000, ends_ms: null,
    note: "Carries an identity", paused: false, steps: [], problem: null, facts: [], can: ["allow", "stop", "remove"]
  };
  await app(page, view(true, [box]));
  const row = page.locator('nsb-sandboxes tr[data-name="lab/a1"]');
  await expect(row).toContainText("Carries an identity");
  await capture(page, "place-allow");
  await row.getByRole("button", { name: "Allow access to claude-1" }).click();
  await expect.poll(() => acts(page)).toEqual(["lab/a1 allow"]);
});
