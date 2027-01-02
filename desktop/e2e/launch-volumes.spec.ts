// The launch form's volumes and its Custom image (docs/desktop.md, "New sandbox").
import { expect, test, type Page } from "@playwright/test";
import { openScreen, refuses } from "./support/app";

async function openSheet(page: Page) {
  await openScreen(page, "ws-grid");
  await page.locator("nsb-ws-bar").getByRole("button", { name: "Launch agent" }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet.getByRole("button", { name: "Launch", exact: true })).toBeEnabled();
  return sheet;
}

const sent = (page: Page) => page.evaluate(() => window.__NSB_CREATE_REQS__?.[0]);

test("the_volume_of_the_kept_files_has_the_projects_name_or_the_typed_one", async ({ page }) => {
  const sheet = await openSheet(page);
  const name = sheet.getByRole("textbox", { name: "Name of the volume" });
  await expect(name).toHaveValue("nanosandbox-2");
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  await name.fill("scratch");
  await expect(sheet.getByText("Another volume has this name.")).toBeVisible();
  await refuses(sheet, launch, "Name of the volume: Another volume has this name.");
  await name.fill("");
  await refuses(sheet, launch, "Name of the volume: Type a name");
  // Nothing is kept, so no name is needed.
  const keep = sheet.getByRole("radiogroup", { name: "Keep the files?" });
  await keep.getByRole("radio", { name: "No", exact: true }).click();
  await expect(name).toHaveCount(0);
  await expect(launch).toBeEnabled();
  await keep.getByRole("radio", { name: "Yes, for the next sandbox" }).click();
  await name.fill("tools");
  await expect(launch).toBeEnabled();
  await launch.click();
  await expect(sheet).toBeHidden();
  expect(await sent(page)).toMatchObject({ home_volume: "copy", home_name: "tools", extra_volumes: [] });
});

test("the_files_can_be_kept_in_another_volume_than_the_projects", async ({ page }) => {
  await openScreen(page, "ws-grid");
  await page.evaluate(() => (window.__NSB_HOME__ = { by: null }));
  await page.locator("nsb-ws-bar").getByRole("button", { name: "Launch agent" }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const pick = async (volume: string) => {
    await sheet.getByRole("combobox", { name: "Volume", exact: true }).click();
    await sheet.getByRole("option", { name: volume, exact: true }).click();
  };
  const name = sheet.getByRole("textbox", { name: "Name of the volume" });
  await expect(sheet.locator(".kept-in")).toHaveText("It goes on with the volume nanosandbox.");
  await expect(name).toHaveCount(0);
  await pick("A new volume");
  await expect(name).toHaveValue("nanosandbox-2");
  await pick("datasets");
  await expect(name).toHaveCount(0);
  await expect(sheet.locator(".kept-in")).toHaveText("It goes on with the volume datasets.");
  // It is there once.
  await sheet.getByRole("combobox", { name: "Extra volume" }).click();
  await expect(sheet.getByRole("option", { name: "scratch", exact: true })).toBeVisible();
  await expect(sheet.getByRole("option", { name: "datasets" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await sheet.getByRole("button", { name: "Launch", exact: true }).click();
  await expect(sheet).toBeHidden();
  expect(await sent(page)).toMatchObject({ home_volume: "copy", home_name: null, home_other: { volume: "datasets" } });
});

test("extra_volumes_have_a_folder_each", async ({ page }) => {
  const sheet = await openSheet(page);
  const add = async (volume: string) => {
    await sheet.getByRole("combobox", { name: "Extra volume" }).click();
    await sheet.getByRole("option", { name: volume, exact: true }).click();
  };
  await sheet.getByRole("combobox", { name: "Extra volume" }).click();
  // Not a disk image, nor the volume of a project.
  await expect(sheet.getByRole("option", { name: "pg-data" })).toHaveCount(0);
  await expect(sheet.getByRole("option", { name: /^nanosandbox/ })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await add("scratch");
  await add("npm-cache");
  const scratch = sheet.getByRole("group", { name: "scratch" });
  await expect(scratch.getByRole("textbox")).toHaveValue("/data");
  await scratch.getByRole("checkbox", { name: "Read only" }).click();
  const cache = sheet.getByRole("group", { name: "npm-cache" });
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  await refuses(sheet, launch, /^Extra volumes: npm-cache: Type a full path/);
  await cache.getByRole("textbox").fill("/etc");
  await expect(cache).toContainText("needs its own /etc");
  await cache.getByRole("textbox").fill("/cache");
  await expect(launch).toBeEnabled();
  await launch.click();
  await expect(sheet).toBeHidden();
  expect((await sent(page))?.extra_volumes).toEqual([
    { name: "scratch", path: "/data", readonly: true },
    { name: "npm-cache", path: "/cache", readonly: false }
  ]);
});

test("a_custom_image_asks_only_for_what_it_has", async ({ page }) => {
  const sheet = await openSheet(page);
  await sheet.getByRole("radiogroup", { name: "Mode" }).getByRole("radio", { name: "Non-interactive" }).click();
  await sheet.getByRole("radio", { name: "Custom image" }).click();
  const image = sheet.getByRole("textbox", { name: "Image", exact: true });
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  for (const name of ["Mode", "Permissions", "Keep the files?"]) await expect(sheet.getByRole("radiogroup", { name })).toHaveCount(0);
  await expect(sheet.getByRole("combobox", { name: "Model" })).toHaveCount(0);
  await refuses(sheet, launch, /^Image: /);
  await image.fill("alpine:3.20");
  await expect(launch).toBeEnabled();
  // An agent, and back: the image is still there.
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(image).toHaveCount(0);
  await sheet.getByRole("radio", { name: "Custom image" }).click();
  await expect(image).toHaveValue("alpine:3.20");
  await expect(launch).toBeEnabled();
  await launch.click();
  await expect(sheet).toBeHidden();
  expect(await sent(page)).toMatchObject({ agent: "custom", image: "alpine:3.20", model: null, headless_prompt: null, permissions: null });
});
