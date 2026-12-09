// Native form behaviour of the kit's form-associated controls
// (ElementInternals), which happy-dom cannot run: FormData, form.reset(),
// <fieldset disabled> and `required` validity, in Chromium. The page is a
// test-only fixture (e2e/fixtures/kit-form.html) served by the run's vite.
import { expect, test, type Page } from "@playwright/test";

async function open(page: Page): Promise<void> {
  await page.goto("/e2e/fixtures/kit-form.html");
  await expect(page.locator("body")).toHaveAttribute("data-ready", "true");
}

/** The form's FormData as [name, value] pairs. */
const entries = (page: Page) =>
  page.evaluate(() => [...new FormData(document.querySelector("form") ?? undefined)].map(([k, v]) => [k, String(v)]));

test("kit_text_field_and_select_contribute_to_form_data", async ({ page }) => {
  await open(page);
  // An empty text field submits ""; an unset select submits nothing.
  expect(await entries(page)).toEqual([
    ["title", "first"],
    ["agent", "claude"],
    ["note", ""]
  ]);
  await page.getByRole("textbox", { name: "title" }).fill("second");
  await page.getByRole("combobox", { name: "Agent" }).click();
  await page.getByRole("option", { name: "Codex" }).click();
  expect(await entries(page)).toEqual([
    ["title", "second"],
    ["agent", "codex"],
    ["note", ""]
  ]);
});

test("kit_controls_reset_with_the_form", async ({ page }) => {
  await open(page);
  await page.getByRole("textbox", { name: "title" }).fill("changed");
  await page.getByRole("combobox", { name: "Agent" }).click();
  await page.getByRole("option", { name: "Codex" }).click();
  await page.evaluate(() => document.querySelector("form")?.reset());
  await expect(page.getByRole("textbox", { name: "title" })).toHaveValue("first");
  await expect(page.getByRole("combobox", { name: "Agent" })).toContainText("Claude Code");
  expect(await entries(page)).toEqual([
    ["title", "first"],
    ["agent", "claude"],
    ["note", ""]
  ]);
});

test("a_disabled_fieldset_disables_kit_controls", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    const set = document.querySelector("fieldset");
    if (set) set.disabled = true;
  });
  await expect(page.getByRole("textbox", { name: "title" })).toBeDisabled();
  await expect(page.getByRole("combobox", { name: "Agent" })).toBeDisabled();
  expect(await page.evaluate(() => document.querySelector("#title")?.matches(":disabled"))).toBe(true);
  // Disabled controls are left out of the form data.
  expect(await entries(page)).toEqual([["note", ""]]);
  await page.evaluate(() => {
    const set = document.querySelector("fieldset");
    if (set) set.disabled = false;
  });
  await expect(page.getByRole("textbox", { name: "title" })).toBeEnabled();
  expect(await entries(page)).toHaveLength(3);
});

test("required_kit_controls_make_the_form_invalid", async ({ page }) => {
  await open(page);
  const valid = () => page.evaluate(() => document.querySelector("form")?.checkValidity());
  expect(await valid()).toBe(true);
  await page.evaluate(() => document.querySelector("#note")?.setAttribute("required", ""));
  expect(await valid()).toBe(false);
  expect(await page.evaluate(() => document.querySelector("#note")?.matches(":invalid"))).toBe(true);
  await page.getByRole("textbox", { name: "note" }).fill("filled");
  expect(await valid()).toBe(true);
  // A required select without a value is invalid too (valueMissing).
  await page.evaluate(() => {
    const agent = document.querySelector("nsb-select");
    if (agent) {
      agent.required = true;
      agent.value = "";
    }
  });
  expect(await valid()).toBe(false);
  expect(await page.evaluate(() => document.querySelector("nsb-select")?.validationMessage)).not.toBe("");
});
