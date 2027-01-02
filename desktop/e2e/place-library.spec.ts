// The library of an add-on's place beside this computer's, on the test-only IPC stub.
import { expect, test, type Page } from "@playwright/test";
import type { AddOnPlace } from "../src/ipc/bindings/AddOnPlace";
import type { AddOnView } from "../src/ipc/bindings/AddOnView";
import type { PlaceChange } from "../src/ipc/bindings/PlaceChange";
import { capture, openScreen } from "./support/app";
import type { StubScreen } from "./support/ipc-stub";

const lab: AddOnPlace = {
  id: "lab",
  name: "Acme Lab",
  icon: "cloud",
  off: null,
  sandboxes: [],
  projects: [{ id: "p-1", name: "Payments", revision: "3", agent: null, repositories: [], last_used_ms: null }],
  library: ["skills", "mcp", "variables", "secrets", "artifacts"]
};

async function app(page: Page, screen: StubScreen, place: Partial<AddOnPlace> = {}) {
  const view: AddOnView = { name: "Acme Lab", account: null, menu: [], foot: null, dialog: null, places: [{ ...lab, ...place }] };
  await page.addInitScript((shown) => {
    window.localStorage.setItem("menu.slim", "false");
    window.__NSB_ADDON__ = shown;
  }, view);
  await openScreen(page, screen);
}
const where = (page: Page) => page.getByRole("radiogroup", { name: /^Where the/ });
const goThere = (page: Page) => where(page).getByRole("radio", { name: "Acme Lab" }).click();
const table = (page: Page) => page.getByRole("table", { name: /in Acme Lab$/ });
/** The dialog called `name`, and what it holds. (Its content is slotted, so it isn't inside the dialog role.) */
async function opened(page: Page, name: string, host = "nsb-place-entry-dialog") {
  await expect(page.getByRole(host !== "nsb-place-entry-dialog" ? "alertdialog" : "dialog", { name })).toBeVisible();
  return page.locator(host).last();
}
const answer = (page: Page, said: Window["__NSB_LIBRARY_ANSWER__"]) => page.evaluate((a) => void (window.__NSB_LIBRARY_ANSWER__ = a), said);
const calls = (page: Page, cmd: string) => page.evaluate((c) => (window.__NSB_LIBRARY_CALLS__ ?? []).filter((x) => x.cmd === c).map((x) => x.args), cmd);
const sent = async (page: Page) => (await calls(page, "place_library_save")).at(-1)?.changes as PlaceChange[];

test("a_page_has_a_switch_only_where_the_place_has_such_entries", async ({ page }) => {
  await app(page, "skills", { library: ["skills"] });
  await expect(where(page).getByRole("radio")).toHaveCount(2);
  await expect(page.getByRole("table", { name: "Skills" })).toBeVisible();
  await goThere(page);
  await expect(table(page).locator("tbody tr")).toHaveCount(2);
  await expect(table(page)).toContainText("All sandboxes");
  await expect(table(page)).toContainText("Payments and 1 project");
  await capture(page, "place-library-skills");
  // The choice stays from one kind to the next, and one without it is this computer's.
  await page.locator("nsb-rail").getByRole("button", { name: "Secrets", exact: true }).click();
  await expect(where(page)).toHaveCount(0);
  await expect(page.getByRole("table", { name: "Secrets" })).toBeVisible();
});

test("a_new_secret_waits_for_the_page_and_its_value_goes_nowhere_else", async ({ page }) => {
  await app(page, "secrets");
  await goThere(page);
  await page.getByRole("button", { name: "Add secret" }).click();
  const dialog = await opened(page, "Add secret to Acme Lab");
  await expect(dialog.getByRole("button", { name: "Continue" })).toBeDisabled();
  await dialog.getByLabel("Name", { exact: true }).fill("deploy-key");
  await dialog.getByLabel("Variable", { exact: true }).fill("DEPLOY_KEY");
  await dialog.locator("nsb-text-field.value input").fill("s3cret");
  await capture(page, "place-library-add-secret");
  await dialog.getByRole("button", { name: "Continue" }).click();

  const waiting = await opened(page, "Confirm in your browser");
  await expect(waiting).toContainText("Nothing is saved before you say yes there.");
  await capture(page, "place-library-confirm");
  await waiting.getByRole("button", { name: "Open again" }).click();
  await expect.poll(() => calls(page, "place_library_again")).toHaveLength(1);
  await expect(table(page).locator("tbody tr")).toHaveCount(1);

  // A no on the page leaves the form as it was.
  await answer(page, { state: "answered", results: [{ id: "x", state: "refused", why: null }] });
  await expect(dialog.getByRole("alert")).toContainText("You said no on the page");
  await dialog.getByRole("button", { name: "Continue" }).click();
  await answer(page, "done");
  await expect(table(page).locator("tbody tr")).toHaveCount(2);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect((await sent(page))[0].entry).toMatchObject({ name: "deploy-key", variable: "DEPLOY_KEY", value: "s3cret" });
  await expect(page.locator("body")).not.toContainText("s3cret");
});

test("cancel_takes_the_changes_back", async ({ page }) => {
  await app(page, "env");
  await goThere(page);
  await expect(page.getByText("No variables in Acme Lab yet.")).toBeVisible();
  await page.getByRole("button", { name: "Add variable" }).click();
  const dialog = await opened(page, "Add variable to Acme Lab");
  await dialog.getByLabel("Name", { exact: true }).fill("taken");
  await dialog.getByLabel("Variable", { exact: true }).fill("REGION");
  await dialog.getByRole("button", { name: "Continue" }).click();
  await expect(dialog.getByRole("alert")).toContainText("Another one has this name");
  await dialog.getByLabel("Name", { exact: true }).fill("region");
  await dialog.getByRole("combobox", { name: "Give to project" }).click();
  await page.getByRole("option", { name: "Payments" }).click();
  await dialog.getByRole("button", { name: "Continue" }).click();
  await (await opened(page, "Confirm in your browser")).getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect.poll(() => calls(page, "place_library_cancel")).toHaveLength(1);
  expect((await sent(page))[0]).toMatchObject({ project: "p-1", revision: null, from: null });
});

test("an_edit_keeps_what_it_does_not_change", async ({ page }) => {
  await app(page, "mcp");
  await goThere(page);
  await page.getByRole("button", { name: "Edit tickets" }).click();
  const dialog = await opened(page, "Edit tickets");
  await expect(dialog.getByLabel("Value of Authorization")).toHaveValue("Bearer ${TICKETS}");
  await expect(dialog.getByRole("combobox", { name: "Give to project" })).toHaveCount(0);
  await dialog.getByLabel("Address").fill("https://mcp.example.test/v2");
  await capture(page, "place-library-edit-server");
  await dialog.getByRole("button", { name: "Continue" }).click();
  await answer(page, "done");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const [change] = await sent(page);
  expect(change).toMatchObject({ id: "m1", revision: "1", project: null });
  expect(change.entry).toMatchObject({ url: "https://mcp.example.test/v2", headers: [{ name: "Authorization", value: "Bearer ${TICKETS}" }], command: null, env: null });
});

test("copies_go_together_and_each_says_what_became_of_it", async ({ page }) => {
  await app(page, "mcp");
  await goThere(page);
  await page.getByRole("button", { name: /^Copy from/ }).click();
  const dialog = await opened(page, "Copy servers to Acme Lab");
  const boxes = dialog.getByRole("checkbox");
  await expect(boxes.first()).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Copy", exact: true })).toBeDisabled();
  await boxes.nth(0).click();
  await boxes.nth(1).click();
  await capture(page, "place-library-copy");
  await dialog.getByRole("button", { name: "Copy 2" }).click();
  await expect(await opened(page, "Confirm in your browser")).toContainText("its keys stay here");
  const changes = await sent(page);
  expect(changes).toHaveLength(2);
  expect(changes.every((c) => c.from !== null && c.entry.name === null)).toBe(true);
  await answer(page, { state: "answered", results: [{ id: changes[0].id, state: "done", why: null }, { id: changes[1].id, state: "failed", why: "Another one has this name." }] });
  const after = await opened(page, "Not everything was saved");
  await expect(after.getByRole("listitem")).toHaveCount(2);
  await expect(after).toContainText("Another one has this name.");
  await after.getByRole("button", { name: "Close" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("a_deletion_names_who_loses_it", async ({ page }) => {
  await app(page, "skills");
  await goThere(page);
  await page.getByRole("button", { name: "Delete review-diffs" }).click();
  const ask = await opened(page, "Delete review-diffs?", "nsb-place-library nsb-dialog[open]");
  await expect(ask).toContainText("New sandboxes there no longer get it. 2 sandboxes use it now.");
  await ask.getByRole("button", { name: "Delete" }).click();
  await expect(table(page).locator("tbody tr")).toHaveCount(1);
  expect(await calls(page, "place_library_delete")).toMatchObject([{ id: "s1", revision: "1" }]);
});

test("a_server_is_signed_in_to_on_its_page_and_signed_out_of_after_a_question", async ({ page }) => {
  await app(page, "mcp");
  await goThere(page);
  const row = (name: string) => table(page).getByRole("row", { name: new RegExp(`^${name}`) });
  await expect(row("tickets")).toContainText("Signed out");
  // One that runs in the sandbox has none.
  await expect(row("files").getByRole("button", { name: /^Sign/ })).toHaveCount(0);
  await capture(page, "place-library-sign-in");
  await page.getByRole("button", { name: "Sign in to tickets" }).click();
  await expect.poll(() => calls(page, "place_library_sign_in")).toMatchObject([{ id: "m1" }]);
  // Back from the browser: the list is read again.
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(row("tickets")).toContainText("Signed in");
  await page.getByRole("button", { name: "Sign out of tickets" }).click();
  const ask = await opened(page, "Sign out of tickets?", "nsb-place-library nsb-dialog[open]");
  await expect(ask).toContainText("No sandbox there can use the server until you sign in again. 1 sandbox uses it now.");
  expect(await calls(page, "place_library_sign_out")).toHaveLength(0);
  await capture(page, "place-library-sign-out");
  await ask.getByRole("button", { name: "Sign out" }).click();
  await expect(row("tickets")).toContainText("Signed out");
});

test("signed_out_says_why_and_reads_nothing", async ({ page }) => {
  await app(page, "skills", { off: "Sign in to Acme Lab first." });
  await goThere(page);
  await expect(page.getByRole("alert")).toContainText("Sign in to Acme Lab first.");
  await expect(page.getByRole("button", { name: "Add skill" })).toHaveCount(0);
  expect(await calls(page, "place_library")).toHaveLength(0);
});

test("the_registries_of_a_place_stand_on_the_images_page", async ({ page }) => {
  await app(page, "img", { library: ["registries"] });
  await page.locator("nsb-images").getByRole("radio", { name: "Registries" }).click();
  await expect(page.getByRole("button", { name: "Add registry" })).toHaveCount(1);
  await goThere(page);
  await expect(table(page)).toContainText("acme-ci");
  await expect(table(page).locator("th")).toHaveText(["Name", "User name", ""]);
  await capture(page, "place-library-registries");
  await page.getByRole("button", { name: "Add registry" }).click();
  const dialog = await opened(page, "Add registry to Acme Lab");
  await dialog.getByLabel("Registry", { exact: true }).fill("quay.io");
  await dialog.getByLabel("User name", { exact: true }).fill("dana");
  await expect(dialog.getByRole("button", { name: "Continue" })).toBeDisabled();
  await dialog.getByLabel("Password", { exact: true }).fill("hush");
  await expect(dialog.getByRole("combobox")).toHaveCount(0);
  await dialog.getByRole("button", { name: "Continue" }).click();
  await expect(dialog).toContainText("Confirm in your browser");
  expect((await sent(page))[0]).toMatchObject({ revision: null, project: null, entry: { name: "quay.io", username: "dana", value: "hush" } });
  await answer(page, "done");
  await expect(table(page)).toContainText("quay.io");

  await page.getByRole("button", { name: "Edit ghcr.io" }).click();
  const edit = await opened(page, "Edit ghcr.io");
  await expect(edit.getByLabel("User name", { exact: true })).toHaveValue("acme-ci");
  await expect(edit.getByLabel("Password", { exact: true })).toHaveValue("");
  await expect(edit.getByLabel("Registry", { exact: true })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Delete ghcr.io" }).click();
  await expect(page.locator("nsb-place-library")).toContainText("Its private images can't be used there any more.");
});
