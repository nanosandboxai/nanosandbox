// Projects in a place of the add-on, among this computer's, on the test-only IPC stub.
import { expect, test, type Page } from "@playwright/test";
import type { AddOnPlace } from "../src/ipc/bindings/AddOnPlace";
import type { AddOnSandbox } from "../src/ipc/bindings/AddOnSandbox";
import type { AddOnView } from "../src/ipc/bindings/AddOnView";
import { capture, openScreen, pickProject } from "./support/app";

const box = (id: string, name: string, project_id?: string): AddOnSandbox => ({ id, name, agent: "claude", state: "running", project: null, project_id, branch: null, started_ms: null, ends_ms: null, note: null, paused: false, steps: [], problem: null, facts: [], can: ["logs", "stop"] });
const lab: AddOnPlace = {
  id: "lab",
  name: "Acme Lab",
  icon: "cloud",
  off: null,
  sandboxes: [box("a1", "lab-one", "p-1"), box("a2", "lab-loose")],
  projects: [
    { id: "p-1", name: "Payments", revision: "3", agent: "codex", repositories: [{ address: "https://github.com/acme/payments", branch: "main" }, { address: "https://github.com/acme/ledger", branch: null }], last_used_ms: Date.now() },
    { id: "p-2", name: "docs-site", revision: "1", agent: null, repositories: [], last_used_ms: null }
  ]
};
const view = (place: Partial<AddOnPlace> = {}): AddOnView => ({ name: "Acme Lab", account: null, menu: [], foot: null, dialog: null, places: [{ ...lab, ...place }] });

async function app(page: Page, v: AddOnView = view()) {
  await page.addInitScript((shown) => {
    window.localStorage.setItem("menu.slim", "false");
    window.__NSB_ADDON__ = shown;
  }, v);
  await openScreen(page, "ws");
  return page.locator("nsb-rail");
}
const show = (page: Page, v: AddOnView) =>
  page.evaluate((shown) => {
    window.__NSB_ADDON__ = shown;
    window.__NSB_ADDON_SHOW__?.(shown);
  }, v);
const openProjects = (page: Page) => page.locator("nsb-rail").getByRole("button", { name: "Projects", exact: true }).click();
const rows = (page: Page) => page.getByRole("table", { name: "Projects" }).locator("tbody tr");
const row = (page: Page, name: string) => rows(page).filter({ has: page.getByRole("button", { name }) });
const sheet = (page: Page) => page.getByRole("dialog", { name: "Launch an agent" });
const made = (page: Page) => page.evaluate(() => window.__NSB_PLACE_PROJECTS__ ?? []);

test("both_kinds_stand_in_one_list_and_say_where_they_run", async ({ page }) => {
  const menu = await app(page);
  const line = menu.locator(".pj").filter({ hasText: "Payments" });
  await expect(line.getByRole("img", { name: "Acme Lab" })).toBeVisible();
  await expect(menu.locator(".pj").filter({ hasText: "nanosandbox" }).getByRole("img", { name: /^This / })).toBeVisible();
  // One without a project is under Uncategorized, with its own icon.
  await expect(menu.locator(".sandbox").filter({ hasText: "lab-loose" }).getByRole("img", { name: "Acme Lab" })).toBeVisible();
  await expect(menu.locator(".sandbox").filter({ hasText: "lab-one" }).getByRole("img")).toHaveCount(0);

  await openProjects(page);
  // The same name can be in both.
  await expect(rows(page).filter({ hasText: "docs-site" })).toHaveCount(2);
  await capture(page, "place-projects-app");
  const where = page.getByRole("radiogroup", { name: "Where the projects are" });
  await where.getByRole("radio", { name: "Acme Lab" }).click();
  await expect(rows(page)).toHaveCount(3);
  await where.getByRole("radio", { name: /^This / }).click();
  await expect(rows(page).filter({ hasText: "Payments" })).toHaveCount(0);
  await where.getByRole("radio", { name: "All" }).click();

  await row(page, "Payments").click();
  const drawer = page.getByRole("dialog", { name: "Payments" });
  await expect(drawer.locator("dl")).toContainText("Acme Lab");
  await expect(drawer.locator("dl")).toContainText("github.com/acme/payments · main");
  await expect(drawer.getByRole("button", { name: "Edit project" })).toBeEnabled();
  await expect(drawer.getByRole("button", { name: "Delete project" })).toBeEnabled();
  await drawer.getByRole("button", { name: "Open workspace" }).click();
  await expect(page.locator("nsb-ws-bar .proj")).toContainText("Payments");
});

test("a_sandbox_of_a_place_opens_from_its_project", async ({ page }) => {
  const menu = await app(page);
  await menu.locator(".sandbox").filter({ hasText: "lab-one" }).click();
  await expect(page.locator("nsb-place-pane")).toBeVisible();
  // Another project hides it, and doesn't end it.
  await menu.locator(".pj .project").filter({ hasText: "nanosandbox" }).click();
  await expect(page.locator("nsb-place-pane")).toHaveCount(1);
  await expect(page.locator("nsb-place-pane")).toBeHidden();
  await menu.locator(".sandbox").filter({ hasText: "lab-one" }).click();
  await expect(page.locator("nsb-place-pane")).toBeVisible();
  await expect(page.locator("nsb-ws-bar .proj")).toContainText("Payments");
});

test("the_launch_form_follows_the_project", async ({ page }) => {
  const menu = await app(page);
  const line = menu.locator(".pj").filter({ hasText: "Payments" });
  await line.hover();
  await line.getByRole("button", { name: "Launch agent in Payments" }).click();
  const form = sheet(page);
  const labels = () => form.locator(".form > label").allTextContents();
  // The project comes first and says where it runs: a fact with its icon, no button.
  const on = form.locator("#runs-on");
  await expect(on).toHaveText("Acme Lab");
  await expect(on.locator("svg.cloud")).toBeVisible();
  await expect(form.getByRole("radiogroup", { name: "Runs on" })).toHaveCount(0);
  await expect.poll(async () => (await labels()).slice(0, 4)).toEqual(["Project", "Name", "Runs on", "Git repositories"]);
  await form.getByRole("textbox", { name: "Name", exact: true }).fill("cart-fix");
  await expect(form).toContainText("Set by the project Payments.");
  await expect(form.getByRole("radio", { name: "Codex" })).toBeChecked();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_FORMS__?.at(-1))).toMatchObject({
    place: "lab",
    project: null,
    place_project: "p-1",
    repositories: [{ address: "https://github.com/acme/payments", ticked: true }, { address: "https://github.com/acme/ledger", ticked: true }]
  });
  await form.getByRole("combobox", { name: "Project" }).click();
  await expect(form.locator("nsb-select#project .group")).toHaveText([/^On this /, "In Acme Lab"]);
  await capture(page, "place-projects-form-app");
  await page.keyboard.press("Escape");

  await pickProject(form, "web-shop");
  await expect(on).toHaveText(/^This /);
  await expect(on.locator("svg.laptop")).toBeVisible();
  await expect(form).toContainText("Set by the project Web shop.");
  expect((await labels()).slice(0, 4)).toEqual(["Project", "Name", "Runs on", "Works with"]);
  // What was typed goes along, there and back.
  const name = form.getByRole("textbox", { name: "Name", exact: true });
  await expect(name).toHaveValue("cart-fix");
  await name.fill("cart-fix-2");
  await expect(form.getByRole("radiogroup", { name: "Works with" })).toBeVisible();
  // Without a project the person chooses.
  await pickProject(form, "");
  await expect(form.getByRole("radiogroup", { name: "Runs on" })).toBeVisible();
  await form.getByRole("radio", { name: "Acme Lab" }).click();
  await expect(form.locator("nsb-text-field#place-name")).toHaveJSProperty("value", "cart-fix-2");
  await form.getByRole("radio", { name: /^This / }).click();
  await expect(name).toHaveValue("cart-fix-2");
  await form.getByRole("radio", { name: "Acme Lab" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_FORMS__?.at(-1))).toMatchObject({ place_project: null, repositories: [] });
});

test("a_project_can_be_made_in_a_place", async ({ page }) => {
  await app(page);
  await openProjects(page);
  await page.locator("nsb-projects").getByRole("button", { name: "New project" }).click();
  const dialog = page.locator("nsb-project-dialog");
  await expect(dialog).toContainText("Folders (optional)");
  await dialog.getByRole("radio", { name: "Acme Lab" }).click();
  await expect(dialog).not.toContainText("Folders (optional)");
  // A name of this computer's is free there, one of the place's isn't.
  const name = dialog.getByRole("textbox", { name: "Name" });
  const create = dialog.getByRole("button", { name: "Create project" });
  await name.fill("payments");
  await expect(create).toBeDisabled();
  await name.fill("Web shop");
  await expect(create).toBeEnabled();
  await capture(page, "place-projects-new-app");
  await create.click();
  await expect(page.locator("nsb-ws-bar .proj")).toContainText("Web shop");
  const [form] = await made(page);
  expect(form).toMatchObject({ place: "lab", name: "Web shop", repositories: [], from: null });
  expect(form.id).toMatch(/^[0-9a-f-]{36}$/);
});

test("a_project_of_a_place_is_changed", async ({ page }) => {
  await app(page);
  await openProjects(page);
  await row(page, "Payments").click();
  await page.getByRole("dialog", { name: "Payments" }).getByRole("button", { name: "Edit project" }).click();
  const dialog = page.locator("nsb-project-dialog");
  const name = dialog.getByRole("textbox", { name: "Name" });
  await expect(name).toHaveValue("Payments");
  await expect(dialog).toContainText("acme/ledger");
  await expect(dialog).not.toContainText("Folders (optional)");
  await expect(dialog.getByRole("combobox", { name: "Agent" })).toContainText("Codex");
  await dialog.getByRole("combobox", { name: "Size" }).click();
  await page.getByRole("option", { name: "2 CPU" }).click();
  await capture(page, "place-projects-edit-app");
  // Changed on the web meanwhile: the form shows that one, and the person repeats the change.
  await page.evaluate(() => (window.__NSB_PLACE_CHANGED__ = "Payments EU"));
  await name.fill("Billing");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("alert")).toContainText("Make your change again.");
  await expect(name).toHaveValue("Payments EU");
  await capture(page, "place-projects-changed-app");
  await name.fill("Billing");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(row(page, "Billing")).toHaveCount(1);
  await expect(row(page, "Payments")).toHaveCount(0);
  const forms = await made(page);
  // The branch that work is based on stays.
  expect(forms.at(-1)).toMatchObject({ place: "lab", id: "p-1", name: "Billing", agent: "codex", repositories: [{ address: "https://github.com/acme/payments", branch: "main" }, { address: "https://github.com/acme/ledger", branch: null }] });
});

test("a_project_of_a_place_is_deleted_and_its_sandboxes_go_on", async ({ page }) => {
  const menu = await app(page);
  await openProjects(page);
  await row(page, "Payments").click();
  await page.getByRole("dialog", { name: "Payments" }).getByRole("button", { name: "Delete project" }).click();
  await expect(page.locator("nsb-projects")).toContainText("It is deleted in Acme Lab, for all your devices.");
  await capture(page, "place-projects-delete-app");
  await page.locator("nsb-projects nsb-dialog").getByRole("button", { name: "Delete", exact: true }).click();
  await expect(page.locator("nsb-toaster")).toContainText("Payments deleted in Acme Lab");
  await expect(row(page, "Payments")).toHaveCount(0);
  await expect(menu.locator(".sandbox").filter({ hasText: "lab-one" }).getByRole("img", { name: "Acme Lab" })).toBeVisible();
});

test("a_project_of_this_computer_moves_to_a_place_and_back", async ({ page }) => {
  await app(page);
  await openProjects(page);
  await row(page, "Web shop").click();
  const drawer = page.getByRole("dialog", { name: "Web shop" });
  await drawer.getByRole("button", { name: "Switch to Acme Lab" }).click();
  const ask = page.locator("nsb-project-move");
  await expect(ask).toContainText("2 commits that aren't pushed");
  await expect(ask).toContainText("not used in Acme Lab");
  await expect(ask.getByRole("checkbox")).toHaveCount(3);
  await ask.getByRole("checkbox", { name: /acme\/billing/ }).click();
  await capture(page, "place-projects-move-app");
  // A refusal stays in the dialog, and the next try asks for the same one.
  const go = ask.getByRole("button", { name: "Switch to Acme Lab" });
  await ask.getByRole("textbox", { name: "Name" }).fill("taken");
  await go.click();
  await expect(ask.getByRole("alert")).toContainText("Another project has this name.");
  await ask.getByRole("textbox", { name: "Name" }).fill("Shop");
  await go.click();
  await expect(page.locator("nsb-toaster")).toContainText("Shop now runs in Acme Lab");
  const [first, second] = await made(page);
  expect(second).toMatchObject({ from: "web-shop", name: "Shop" });
  expect(second.id).toBe(first.id);
  expect(second.repositories.map((r) => r.address)).toEqual(["https://github.com/acme/shop.git", "https://github.com/acme/webshop"]);

  const moved = page.getByRole("dialog", { name: "Shop" });
  await expect(moved).toContainText(/Only on this .*, not used in Acme Lab/);
  await expect(moved).toContainText("~/devdone-labs/webshop-api");
  await capture(page, "place-projects-moved-app");
  await moved.getByRole("button", { name: /^Use on this .* again$/ }).click();
  await expect(page.getByRole("dialog", { name: "Web shop" })).toContainText("Switch to Acme Lab");
  // The place's own one is now one of its own.
  await expect(row(page, "Shop").filter({ hasText: "Acme Lab" })).toHaveCount(1);
});

test("a_refused_project_offers_access_to_the_repository_that_stands_in_the_way", async ({ page }) => {
  await app(page);
  await openProjects(page);
  await page.locator("nsb-projects").getByRole("button", { name: "New project" }).click();
  const dialog = page.locator("nsb-project-dialog");
  await dialog.getByRole("radio", { name: "Acme Lab" }).click();
  await dialog.getByRole("textbox", { name: "Name" }).fill("Notes");
  for (const address of ["https://github.com/acme/shop", "https://github.com/acme/private-notes"]) {
    await dialog.getByRole("button", { name: "Add repository" }).click();
    await dialog.getByRole("combobox", { name: "Git repository" }).fill(address);
    await dialog.getByRole("button", { name: "Add", exact: true }).click();
  }
  await expect(dialog.getByRole("button", { name: /^Give login/ })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Create project" }).click();
  await expect(dialog.getByRole("alert")).toContainText("can't read a repository");
  await expect(dialog.getByRole("button", { name: /^Give login/ })).toHaveCount(1);
  await dialog.getByRole("button", { name: "Give login for acme/private-notes" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_CHOSEN__)).toEqual(["login-0"]);
  await capture(page, "place-projects-give-login");
});

test("the_home_goes_along_only_when_asked", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_PLACE_HOME__ = { volume: "web-shop", can: true, about: "It moves with its files." }));
  await app(page);
  await openProjects(page);
  await row(page, "Web shop").click();
  await page.getByRole("dialog", { name: "Web shop" }).getByRole("button", { name: "Switch to Acme Lab" }).click();
  const ask = page.locator("nsb-project-move");
  const home = ask.getByRole("radiogroup", { name: "Home volume" });
  await expect(home.getByRole("radio", { name: "Stays here" })).toBeChecked();
  await expect(ask).toContainText("start without its files");
  const go = ask.getByRole("button", { name: "Switch to Acme Lab" });
  await ask.getByRole("textbox", { name: "Name" }).fill("taken");
  await go.click();
  await expect(ask.getByRole("alert")).toBeVisible();
  await home.getByRole("radio", { name: "Goes along" }).click();
  await expect(ask).toContainText("web-shop: It moves with its files.");
  await capture(page, "place-projects-move-home-app");
  await ask.getByRole("textbox", { name: "Name" }).fill("Shop");
  await go.click();
  await expect(page.locator("nsb-toaster")).toContainText("Shop now runs in Acme Lab");
  expect((await made(page)).map((f) => f.home_volume)).toEqual([null, "web-shop"]);
});

test("a_home_that_cant_go_along_says_why", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_PLACE_HOME__ = { volume: "web-shop", can: false, about: "Link it first." }));
  await app(page);
  await openProjects(page);
  await row(page, "Web shop").click();
  await page.getByRole("dialog", { name: "Web shop" }).getByRole("button", { name: "Switch to Acme Lab" }).click();
  const ask = page.locator("nsb-project-move");
  await expect(ask).toContainText(/web-shop stays on this .*\. Link it first\./);
  await expect(ask.getByRole("radiogroup")).toHaveCount(0);
});

test("a_place_that_is_out_of_reach_or_signed_out", async ({ page }) => {
  const menu = await app(page, view({ projects_old: "Can't reach the lab" }));
  await openProjects(page);
  await expect(page.locator("nsb-projects")).toContainText("Acme Lab: Can't reach the lab. Its projects are as they were last seen.");
  await expect(row(page, "Payments")).toHaveClass(/off/);
  await row(page, "Payments").click();
  await expect(page.getByRole("dialog", { name: "Payments" }).getByRole("button", { name: "Launch agent" })).toBeDisabled();
  await expect(page.getByRole("dialog", { name: "Payments" }).getByRole("button", { name: "Edit project" })).toBeDisabled();
  await expect(page.getByRole("dialog", { name: "Payments" }).getByRole("button", { name: "Delete project" })).toBeDisabled();
  await page.keyboard.press("Escape");
  // Opened before it was out of reach: the form says so, and doesn't launch here instead.
  await show(page, view());
  const line = menu.locator(".pj").filter({ hasText: "Payments" });
  await line.hover();
  await line.getByRole("button", { name: "Launch agent in Payments" }).click();
  await show(page, view({ projects_old: "Can't reach the lab" }));
  await expect(sheet(page).getByRole("alert")).toContainText("Can't reach the lab");
  await expect(sheet(page).getByRole("button", { name: "Launch", exact: true })).toBeDisabled();
  await page.keyboard.press("Escape");

  await show(page, view({ off: "Sign in first.", projects: [], sandboxes: [] }));
  await expect(page.locator("nsb-projects")).toContainText("Acme Lab: Sign in first.");
  await expect(row(page, "Payments")).toHaveCount(0);
});

test("a_new_sandbox_in_a_place_never_opens_under_another_project", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_ADDON_MADE__ = "a9"));
  const menu = await app(page);
  const heading = page.locator("nsb-ws-bar .proj");
  // A project of this computer is open, and the person chooses none.
  await menu.locator(".pj .project").filter({ hasText: "nanosandbox" }).click();
  await expect(heading).toContainText("nanosandbox");
  const launch = async (project: string) => {
    await page.locator("nsb-ws-bar").getByRole("button", { name: "Launch agent", exact: true }).click();
    await pickProject(sheet(page), project);
    if (project === "") await sheet(page).getByRole("radio", { name: "Acme Lab" }).click();
    await sheet(page).getByRole("button", { name: "Launch", exact: true }).click();
    await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_CREATES__?.length ?? 0)).toBeGreaterThan(0);
    await page.evaluate(() => window.__NSB_ADDON_ANSWER__?.(null));
    await expect(sheet(page)).toBeHidden();
  };
  await launch("");
  expect((await page.evaluate(() => window.__NSB_ADDON_CREATES__))?.at(-1)?.wanted.place_project).toBeNull();
  await show(page, view({ sandboxes: [...lab.sandboxes, box("a9", "lab-nine")] }));
  await expect(page.getByRole("tab", { name: /lab-nine/ })).toBeVisible();
  await expect(heading).toContainText("All projects");
  await expect(heading).not.toContainText("nanosandbox");
  const group = menu.locator(".pj").filter({ hasText: "Uncategorized" });
  await expect(group).toBeVisible();
  await expect(menu.locator(".sandbox").filter({ hasText: "lab-nine" }).getByRole("img", { name: "Acme Lab" })).toBeVisible();
  // The project of this computer doesn't show it.
  await menu.locator(".pj .project").filter({ hasText: "nanosandbox" }).click();
  await expect(page.locator("nsb-place-pane")).toBeHidden();

  // In a project of the place it opens there, before the place lists it.
  await page.evaluate(() => (window.__NSB_ADDON_MADE__ = "a8"));
  await launch("lab/p-1");
  await expect(heading).toContainText("Payments");
  await show(page, view({ sandboxes: [...lab.sandboxes, box("a8", "lab-eight", "p-1")] }));
  await expect(page.getByRole("tab", { name: /lab-eight/ })).toBeVisible();
  await expect(page.getByRole("tab", { name: /lab-nine/ })).toHaveCount(0);
});

test("a_project_of_a_place_says_what_its_new_sandboxes_get", async ({ page }) => {
  await app(page);
  await openProjects(page);
  await row(page, "Payments").click();
  await page.getByRole("button", { name: "Edit project" }).click();
  const edit = page.locator("nsb-project-dialog");
  await edit.getByRole("button", { name: "Choose MCP servers" }).click();
  const choose = edit.locator("nsb-sheet");
  await choose.getByRole("checkbox", { name: "Use sentry" }).click();
  await choose.getByRole("button", { name: "Use these" }).click();
  await capture(page, "place-project-gets-app");
  await edit.getByRole("button", { name: "Save" }).click();
  await expect(edit.getByRole("textbox", { name: "Name" })).toHaveCount(0);
  expect((await made(page)).at(-1)?.picks).toEqual({ sentry: true });
});

test("a_custom_image_is_checked_and_confirmed_on_the_places_page", async ({ page }) => {
  await app(page, view({ images: true }));
  await openProjects(page);
  await page.locator("nsb-projects").getByRole("button", { name: "New project" }).click();
  const dialog = page.locator("nsb-project-dialog");
  await dialog.getByRole("radio", { name: "Acme Lab" }).click();
  await dialog.getByRole("textbox", { name: "Name" }).fill("Tools");
  await dialog.getByRole("combobox", { name: "Agent" }).click();
  await page.getByRole("option", { name: "Custom image" }).click();
  await expect(dialog).not.toContainText("Git repositories (optional)");
  await expect(dialog).toContainText("get no Git repositories, skills or other entries of Acme Lab");
  const create = dialog.getByRole("button", { name: "Create project" });
  await expect(create).toBeDisabled();
  const image = dialog.getByRole("textbox", { name: "Image" });
  await image.fill("ghcr.io/acme/refused:1");
  await expect(dialog.locator("nsb-image-check")).toContainText("Needs a login.");
  await expect(dialog.locator("nsb-image-check")).toContainText("under Images, Registries");
  await capture(page, "place-projects-image-app");
  await create.click();
  await expect(dialog.getByRole("alert")).toContainText("saved, but not its image");
  await image.fill("ghcr.io/acme/good:1");
  await expect(dialog.locator("nsb-image-check")).toContainText("Acme Lab can use this image.");
  await create.click();
  await expect(page.locator("nsb-ws-bar .proj")).toContainText("Tools");
  const [first, second] = await made(page);
  expect(second).toMatchObject({ agent: "custom", image: "ghcr.io/acme/good:1", id: first.id });

  // A launch in it starts with the image.
  const line = page.locator("nsb-rail .pj").filter({ hasText: "Tools" });
  await line.hover();
  await line.getByRole("button", { name: "Launch agent in Tools" }).click();
  await expect(sheet(page).getByRole("radio", { name: /^Custom/ })).toBeChecked();
});

test("a_place_without_images_offers_none", async ({ page }) => {
  await app(page);
  await openProjects(page);
  await page.locator("nsb-projects").getByRole("button", { name: "New project" }).click();
  const dialog = page.locator("nsb-project-dialog");
  await dialog.getByRole("radio", { name: "Acme Lab" }).click();
  await dialog.getByRole("combobox", { name: "Agent" }).click();
  await expect(page.getByRole("option", { name: "Codex" })).toBeVisible();
  await expect(page.getByRole("option", { name: "Custom image" })).toHaveCount(0);
});

test("a_project_of_this_computer_starts_from_its_image_and_takes_it_along", async ({ page }) => {
  await app(page, view({ images: true }));
  await openProjects(page);
  await row(page, "Web shop").click();
  await page.getByRole("dialog", { name: "Web shop" }).getByRole("button", { name: "Edit project" }).click();
  const dialog = page.locator("nsb-project-dialog");
  const image = dialog.getByRole("textbox", { name: "Image" });
  await image.fill("a b");
  await expect(dialog.getByRole("button", { name: "Save" })).toBeDisabled();
  await image.fill("ghcr.io/acme/good:1");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("textbox", { name: "Image" })).toHaveCount(0);

  await page.keyboard.press("Escape");
  const line = page.locator("nsb-rail .pj").filter({ hasText: "Web shop" });
  await line.hover();
  await line.getByRole("button", { name: "Launch agent in Web shop" }).click();
  const form = sheet(page);
  await expect(form.getByRole("radio", { name: /^Custom/ })).toBeChecked();
  await expect(form.getByRole("textbox", { name: "Image" })).toHaveValue("ghcr.io/acme/good:1");
  // One without an image has the agent from before again.
  await pickProject(form, "");
  await expect(form.getByRole("radio", { name: /^Custom/ })).not.toBeChecked();
  await page.keyboard.press("Escape");

  await openProjects(page);
  await row(page, "Web shop").click();
  await page.getByRole("dialog", { name: "Web shop" }).getByRole("button", { name: "Switch to Acme Lab" }).click();
  const ask = page.locator("nsb-project-move");
  await expect(ask.getByRole("textbox", { name: "Image" })).toHaveValue("ghcr.io/acme/good:1");
  await expect(ask).toContainText("Acme Lab can use this image.");
  await capture(page, "place-projects-move-image-app");
  await ask.getByRole("button", { name: "Switch to Acme Lab" }).click();
  await expect.poll(async () => (await made(page)).at(-1)).toMatchObject({ agent: "custom", image: "ghcr.io/acme/good:1", from: "web-shop" });
});

const inPayments = async (page: Page) => {
  const line = page.locator("nsb-rail .pj").filter({ hasText: "Payments" });
  await line.hover();
  await line.getByRole("button", { name: "Launch agent in Payments" }).click();
  return sheet(page);
};
const lastForm = (page: Page) => page.evaluate(() => window.__NSB_ADDON_FORMS__?.at(-1));

test("the_form_of_a_place_makes_what_the_sandbox_gets", async ({ page }) => {
  await app(page, view({ library: ["skills", "variables", "secrets", "artifacts"] }));
  const form = await inPayments(page);
  const gets = form.locator("nsb-gets");
  await expect(gets.getByRole("button", { name: "New server for MCP servers" })).toHaveCount(0);
  await expect(gets.getByRole("button", { name: "Upload to library" })).toHaveCount(1);
  await gets.getByRole("button", { name: "New skill for Skills" }).click();
  const dialog = form.locator("nsb-place-entry-dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("lint-it");
  await dialog.getByLabel("Description", { exact: true }).fill("Lints");
  await dialog.getByLabel("Instructions", { exact: true }).fill("Lint.");
  await dialog.getByRole("button", { name: "Continue" }).click();
  await expect(dialog).toContainText("Confirm in your browser");
  await expect(gets).not.toContainText("lint-it");
  await page.evaluate(() => (window.__NSB_LIBRARY_ANSWER__ = "done"));
  await expect(gets.locator("section.skills .tags")).toContainText("lint-it");

  // A secret goes to the sandbox's project.
  await gets.getByRole("button", { name: "New entry for Secrets & variables" }).click();
  await dialog.getByRole("radio", { name: "Secret" }).click();
  await expect(dialog).toContainText("It is given to the project Payments");
  await expect(dialog).toContainText("All sandboxes of the project can get this secret.");
  await dialog.getByLabel("Name", { exact: true }).fill("staging");
  await dialog.getByLabel("Variable", { exact: true }).fill("STAGING_KEY");
  await dialog.getByLabel("Value", { exact: true }).fill("hush");
  await capture(page, "place-form-new-secret");
  await dialog.getByRole("button", { name: "Continue" }).click();
  await page.evaluate(() => (window.__NSB_LIBRARY_ANSWER__ = "done"));
  await expect(gets.locator("section.variables .tags")).toContainText("staging");
  const saves = await page.evaluate(() => window.__NSB_LIBRARY_CALLS__?.filter((c) => c.cmd === "place_library_save").map((c) => ({ kind: c.kind, change: (c.args.changes as { project: string | null }[])[0] })));
  expect(saves).toMatchObject([{ kind: "skills", change: { project: null } }, { kind: "secrets", change: { project: "p-1", entry: { variable: "STAGING_KEY", value: "hush" } } }]);

  // Without a project there is none that a secret could be given to.
  await pickProject(form, "");
  await form.getByRole("radio", { name: "Acme Lab" }).click();
  await gets.getByRole("button", { name: "New entry for Secrets & variables" }).click();
  await expect(dialog.getByRole("radio", { name: "Secret" })).toBeDisabled();
  await expect(dialog).toContainText("A secret needs a project");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await gets.getByRole("button", { name: "Upload to library" }).click();
  await expect(dialog).toContainText("The file stays in the library there, also for later sandboxes.");
  await capture(page, "place-form-upload");
});

test("the_form_of_a_place_takes_an_env_file_and_says_what_it_costs", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_ADDON_TIMES__ = true));
  await app(page);
  const form = await inPayments(page);
  await expect(form.locator("footer b")).toHaveText("€0.05");
  await expect(form.locator("footer small")).toHaveText("€0.05 an hour, at most €0.05");
  await form.getByRole("button", { name: "How it works" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_CHOSEN__)).toEqual(["sizes"]);
  await form.getByRole("button", { name: "Load .env file" }).click();
  await expect(form.getByLabel("Variable name")).toHaveCount(2);
  await expect(form.getByLabel("Variable value").nth(1)).toHaveAttribute("type", "password");
  await capture(page, "place-form-env-file");
  // It is not sent to the place with the form, only at the launch.
  expect(JSON.stringify(await lastForm(page))).not.toContain("hush");
  await form.getByRole("button", { name: "Launch", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_CREATES__?.at(-1)?.variables)).toEqual({ LOG_LEVEL: "debug", API_KEY: "hush" });
});
