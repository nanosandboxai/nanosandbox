import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";
import { appIsMac } from "./support/keys";

/** Open Settings on `section` (the page remembers the last one per viewer). */
async function openSettings(page: Page, section: string): Promise<ReturnType<Page["locator"]>> {
  await page.addInitScript((s: string) => window.localStorage.setItem("nsb.settings.section", s), section);
  await openScreen(page, "settings");
  const view = page.locator("nsb-settings");
  await expect(view.getByRole("navigation", { name: "Settings sections" })).toBeVisible();
  return view;
}

test("settings_navigates_and_finds_a_setting", async ({ page }) => {
  const view = await openSettings(page, "defaults");
  await expect(view.getByRole("heading", { name: "Sandboxes" })).toBeVisible();
  await view.getByRole("button", { name: "Runtime & storage" }).click();
  await expect(view.getByRole("button", { name: "Runtime & storage" })).toHaveAttribute("aria-current", "page");
  const runtime = view.getByRole("region", { name: "Runtime" });
  await expect(runtime).toContainText("Started by the app (its own runtime)");
  await expect(runtime).toContainText("/Users/me/.nanosandbox/desktop/helper.sock");
  for (const name of ["Restart runtime", "Repair installation", "Open helper log"]) {
    await expect(runtime.getByRole("button", { name })).toBeVisible();
  }
  await expect(view.getByRole("region", { name: "Data location" })).toContainText("/Users/me/.nanosandbox/desktop");

  const find = view.getByRole("searchbox", { name: "Find a setting" });
  await find.fill("scroll");
  await expect(view.getByRole("heading", { name: "Terminal & appearance" })).toBeVisible();
  await expect(view.locator("mark").first()).toHaveText("Scroll");
  const sections = view.locator("nsb-nav-item");
  await expect(sections).toHaveCount(1);
  await find.fill("shortcut");
  await expect(view.getByRole("button", { name: "Keyboard shortcuts" })).toHaveAttribute("aria-current", "page");
  await expect(view.getByRole("region", { name: "Keyboard shortcuts" })).toContainText("Launch agent");
  await find.press("Escape");
  await expect(sections).toHaveCount(6);
  await view.getByRole("button", { name: "Terminal & appearance" }).click();
  await view.getByRole("radiogroup", { name: "Theme" }).getByRole("radio", { name: "Light" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
});

test("sandbox_defaults_prefill_new_sandbox", async ({ page }) => {
  const view = await openSettings(page, "defaults");
  await view.getByRole("combobox", { name: "Default agent" }).click();
  await page.getByRole("option", { name: "Codex" }).click();
  // Instant-apply controls show their own state: no "saved" toast.
  await expect(view.getByRole("combobox", { name: "Codex" })).toBeVisible();
  await view.getByRole("combobox", { name: "Codex" }).click();
  await page.getByRole("option", { name: "gpt-5.4-mini" }).click();
  await view.getByRole("spinbutton", { name: "Timeout" }).fill("900");
  await view.getByRole("spinbutton", { name: "Timeout" }).press("Tab");
  await view.getByRole("radio", { name: "Ask" }).click();
  await expect(view.getByRole("radio", { name: "Ask" })).toBeChecked();
  await expect(page.locator("nsb-toaster nsb-toast")).toHaveCount(0);

  await page.locator("nsb-rail").getByRole("button", { name: /Sandboxes/ }).click();
  await page.getByRole("button", { name: "Launch agent", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  // "Ask": the title bar's project is still used when one is selected.
  await expect(sheet.locator("nsb-select#project")).toContainText("nanosandbox");
  const starts = async () => {
    await expect(sheet.getByRole("radio", { name: /Codex/ })).toHaveAttribute("aria-checked", "true");
    await expect(sheet.getByRole("combobox", { name: "Model" })).toContainText("gpt-5.4-mini");
    // 900 seconds is none of the times: an own one.
    await expect(sheet.getByRole("radio", { name: "Own time" })).toBeChecked();
    await expect(sheet.getByRole("spinbutton", { name: "Minutes" })).toHaveValue("15");
  };
  await starts();
  // Overriding in the sheet leaves the saved defaults alone.
  await sheet.getByRole("radio", { name: /Claude Code/ }).click();
  await page.keyboard.press("Escape");
  await page.locator("nsb-rail").getByRole("button", { name: /Sandboxes/ }).click();
  await page.getByRole("button", { name: "Launch agent", exact: true }).first().click();
  await starts();
});

test("provider_keys_never_show_a_value", async ({ page }) => {
  const view = await openSettings(page, "keys");
  const keys = view.getByRole("region", { name: "Keys" });
  await expect(keys.locator("tbody tr")).toHaveCount(5);
  // The added row's Edit / Remove / Delete fit the actions column on one line.
  const acts = keys.locator("tbody tr").filter({ hasText: "MY_PROXY_TOKEN" }).locator("td.acts");
  const cell = await acts.boundingBox();
  const boxes = await acts.locator("nsb-button").evaluateAll((bs) => bs.map((b) => b.getBoundingClientRect()).map((r) => ({ x: r.x, y: r.y, right: r.right })));
  expect(boxes).toHaveLength(3);
  expect(new Set(boxes.map((b) => Math.round(b.y))).size).toBe(1);
  expect(cell && boxes[0].x >= cell.x).toBe(true);
  expect(cell && boxes[2].right <= cell.x + cell.width).toBe(true);
  await expect(keys.locator("tbody tr").first()).toContainText("ANTHROPIC_API_KEY");
  await expect(keys.locator("tbody tr").first()).toContainText("Stored");
  await view.getByRole("button", { name: "Set key GEMINI_API_KEY" }).click();
  const form = page.getByRole("dialog", { name: "Set GEMINI_API_KEY" });
  await expect(form).toBeVisible();
  const field = view.getByRole("textbox", { name: "Value for GEMINI_API_KEY" });
  await expect(field).toHaveAttribute("type", "password");
  await field.fill("sk-typed-value");
  await field.press("Enter");
  await expect(form).toBeHidden();
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("GEMINI_API_KEY saved to the encrypted secret store");
  await expect(view).not.toContainText("sk-typed-value");
  // The login-shell import is the last card; there is no Variables section (its own page).
  await expect(view.getByRole("region", { name: "From your login shell" })).toContainText("Imported at launch: OPENROUTER_API_KEY");
  await expect(view.getByRole("switch", { name: "Import from login shell" })).toHaveAttribute("aria-checked", "true");
  await expect(view.getByRole("button", { name: "Variables" })).toHaveCount(0);

  // Remove asks first, in the kit's danger dialog.
  await view.getByRole("button", { name: "Remove ANTHROPIC_API_KEY" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Remove ANTHROPIC_API_KEY?" });
  await expect(confirm).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(confirm).toBeHidden();
});

test("secret_store_reset_asks_first_and_empties_the_store", async ({ page }) => {
  const view = await openSettings(page, "keys");
  const card = view.getByRole("region", { name: "Secret store" });
  await expect(card).toContainText("secrets.vault · 2 values");
  // No Keychain import any more.
  await expect(card).not.toContainText("Keychain");
  await view.getByRole("button", { name: "Reset secret store" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Reset the secret store?" });
  await expect(confirm).toBeVisible();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Reset secret store" }).click();
  await expect(page.locator("nsb-toaster nsb-toast")).toContainText("Secret store reset");
  await expect(card).toContainText("secrets.vault · 0 values");
  const keys = view.getByRole("region", { name: "Keys" });
  await expect(keys.locator("tbody tr").filter({ hasText: "ANTHROPIC_API_KEY" })).toContainText("Missing");
});

test("provider_keys_add_a_custom_key_and_delete_it", async ({ page }) => {
  const view = await openSettings(page, "keys");
  const keys = view.getByRole("region", { name: "Keys" });
  await view.getByRole("button", { name: "Add key", exact: true }).click();
  const form = page.getByRole("dialog", { name: "Add key" });
  await expect(form).toBeVisible();
  const dialog = view.locator("nsb-dialog.key-form");
  const name = dialog.getByRole("combobox", { name: "Name" });
  await name.fill("path");
  await expect(dialog).toContainText("PATH is reserved for the sandbox or the runtime");
  await name.fill("team_token");
  await expect(name).toHaveValue("TEAM_TOKEN");
  await dialog.getByRole("checkbox", { name: "All agents" }).click();
  await dialog.getByRole("checkbox", { name: "claude" }).click();
  await dialog.getByRole("textbox", { name: "Value for the new key" }).fill("sk-typed-custom");
  await dialog.getByRole("button", { name: "Add key" }).click();
  await expect(form).toBeHidden();
  const added = keys.locator("tbody tr").filter({ hasText: "TEAM_TOKEN" });
  await expect(added).toContainText("claude");
  await expect(added).toContainText("Stored");
  await expect(view).not.toContainText("sk-typed-custom");

  await view.getByRole("button", { name: "Delete TEAM_TOKEN" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Delete TEAM_TOKEN?" });
  await expect(confirm).toBeVisible();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete" }).click();
  await expect(confirm).toBeHidden();
  await expect(keys.locator("tbody tr").filter({ hasText: "TEAM_TOKEN" })).toHaveCount(0);
  await expect(page.locator("nsb-toaster nsb-toast").filter({ hasText: "TEAM_TOKEN deleted" })).toBeVisible();
});

test("runtime_storage_shows_usage_and_previews_cleanup", async ({ page }) => {
  const view = await openSettings(page, "storage");
  const usage = view.getByRole("region", { name: "Disk usage" });
  await expect(usage.locator(".total")).toHaveText("10.5 GB");
  await expect(usage.locator(".legend")).toContainText("Images 4.2 GB");
  await expect(usage).toContainText("200.0 GB free on this disk");
  await view.getByRole("button", { name: "Preview cleanup" }).click();
  await expect(view.getByRole("region", { name: "Cleanup" })).toContainText("gc dry run");
  await view.getByRole("button", { name: "Clean up" }).click();
  const confirm = page.getByRole("alertdialog");
  await expect(confirm).toBeVisible();
  // The actions are slotted into the kit dialog (light DOM of nsb-dialog).
  await expect(view.locator('nsb-dialog[tone="danger"]')).toContainText("opencode-91aa4e");
  await view.locator('nsb-dialog[tone="danger"]').getByRole("button", { name: "Cancel" }).click();
  await expect(confirm).toBeHidden();
});

test("terminal_settings_save_and_persist", async ({ page }) => {
  const view = await openSettings(page, "terminal");
  const cursor = view.getByRole("radiogroup", { name: "Cursor style" });
  await cursor.getByRole("radio", { name: "Bar" }).click();
  await expect(cursor.getByRole("radio", { name: "Bar" })).toHaveAttribute("aria-checked", "true");
  const font = view.getByRole("slider", { name: "Font size" });
  await font.focus();
  for (let i = 0; i < 4; i++) await font.press("ArrowRight");
  await expect(view.locator('[data-setting="Font size"]')).toContainText("16 px");
  const layout = view.getByRole("radiogroup", { name: "Default workspace layout" });
  await layout.getByRole("radio", { name: "Grid" }).click();
  await expect(layout.getByRole("radio", { name: "Grid" })).toHaveAttribute("aria-checked", "true");
  await view.getByRole("switch", { name: "Cursor blink" }).click();
  await expect(view.getByRole("switch", { name: "Cursor blink" })).toHaveAttribute("aria-checked", "false");
});

// Settings → Keyboard shortcuts: rebind New sandbox, the new keys open the
// sheet and the old ones no longer do; Reset brings ⌘N (Ctrl+Shift+N) back.
test("keyboard_shortcuts_rebind_new_sandbox_and_reset", async ({ page }) => {
  const view = await openSettings(page, "shortcuts");
  // The app's platform: ⌘N rebound to ⇧⌘N on macOS; Ctrl+Shift+N rebound to
  // Ctrl+Alt+N elsewhere (Linux takes no Ctrl+letter without Shift or Alt).
  const mac = await appIsMac(page);
  const def = mac ? { press: "Meta+n", text: "⌘N" } : { press: "Control+Shift+N", text: "Ctrl+Shift+N" };
  const next = mac ? { press: "Meta+Shift+N", text: "⇧⌘N" } : { press: "Control+Alt+N", text: "Ctrl+Alt+N" };
  const field = view.getByRole("button", { name: /^Launch agent, / });
  await expect(field).toHaveAccessibleName(`Launch agent, ${def.text}`);
  await field.click();
  await expect(field).toHaveAccessibleName("Launch agent, Press keys");
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  // The recorder takes the combination: the app does not act on it.
  await page.keyboard.press(next.press);
  await expect(field).toHaveAccessibleName(`Launch agent, ${next.text}`);
  await expect(sheet).toBeHidden();
  await page.keyboard.press(next.press);
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
  await page.keyboard.press(def.press);
  await page.waitForTimeout(300);
  await expect(sheet).toBeHidden();
  // A refused combination says why and recording goes on.
  await field.click();
  await page.keyboard.press("Control+c");
  await expect(field).toHaveAccessibleName("Launch agent, The terminal needs that key");
  await page.keyboard.press("Escape");
  await expect(field).toHaveAccessibleName(`Launch agent, ${next.text}`);
  await view.getByRole("button", { name: "Reset Launch agent" }).click();
  await expect(field).toHaveAccessibleName(`Launch agent, ${def.text}`);
  await page.keyboard.press(def.press);
  await expect(sheet).toBeVisible();
});

/**
 * Every input-type kit control (text, number, select, slider, segmented) in
 * each card of the open Settings section: [card, left, right] per control.
 */
const cardControls = (view: ReturnType<Page["locator"]>) =>
  view.locator("nsb-card").evaluateAll((cards) =>
    cards.map((card) => ({
      card: card.getAttribute("aria-label") ?? card.getAttribute("heading") ?? "",
      boxes: [...card.querySelectorAll("nsb-text-field, nsb-select, nsb-slider, nsb-segmented")].map((el) => {
        const r = el.getBoundingClientRect();
        return [r.left, r.right];
      })
    }))
  );

// One control width (--nsb-control-width): in every card the input-type
// controls share one left and one right edge, in both themes.
for (const theme of ["dark", "light"]) {
  test(`settings_controls_align_in_each_card_${theme}`, async ({ page }) => {
    // The geometry below is asserted at the app's default window.
    await page.setViewportSize({ width: 1180, height: 720 });
    const view = await openSettings(page, "defaults");
    await page.evaluate((t) => document.documentElement.setAttribute("data-theme", t), theme);
    let checked = 0;
    // Each section's input-type controls (Sandboxes: agent, project, the stub
    // catalog's 4 models, size, timeout, permissions; Terminal &
    // appearance: theme, layout, font size, scrollback, cursor).
    const sections: [string, number][] = [
      ["Sandboxes", 9],
      ["Runtime & storage", 0],
      ["Terminal & appearance", 5]
    ];
    for (const [section, controls] of sections) {
      await view.getByRole("button", { name: section }).click();
      await expect(view.getByRole("button", { name: section })).toHaveAttribute("aria-current", "page");
      await expect(view.locator("nsb-card").first()).toBeVisible();
      // Retries until the catalog-driven rows (Default model) have rendered.
      await expect(view.locator("nsb-card").locator("nsb-text-field, nsb-select, nsb-slider, nsb-segmented")).toHaveCount(controls);
      for (const { card, boxes } of await cardControls(view)) {
        for (const [left, right] of boxes) {
          expect(Math.abs(left - boxes[0][0]), `${card}: left edge`).toBeLessThanOrEqual(1);
          expect(Math.abs(right - boxes[0][1]), `${card}: right edge`).toBeLessThanOrEqual(1);
          expect(Math.round(right - left), `${card}: width`).toBe(280);
          checked++;
        }
      }
    }
    expect(checked).toBe(14);
  });
}

// Parity captures for desktop/design/parity (NSB_PARITY=1 npx playwright test e2e/settings.spec.ts).
for (const section of ["keys", "defaults", "storage", "terminal", "shortcuts", "about"]) {
  test(`parity_settings_${section}`, async ({ page }) => {
    test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");
    await openSettings(page, section);
    await page.waitForTimeout(600);
    await page.screenshot({ path: `design/parity/settings-${section}-app.png` });
  });
}

/** A Settings section in the light theme with keyboard focus on the first nav item. */
async function openLightKeys(page: Page, section = "keys"): Promise<ReturnType<Page["locator"]>> {
  const view = await openSettings(page, section);
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "light"));
  await view.getByRole("searchbox", { name: "Find a setting" }).focus();
  await page.keyboard.press("Tab");
  return view;
}

// The light theme (runs in CI): the kit tokens fill what the app's light theme
// lacks, so the focused nav item has a visible ring and the switch track shows.
test("settings_light_theme_shows_focus_ring_and_switch_track", async ({ page }) => {
  const view = await openLightKeys(page, "keys");
  const look = await page.evaluate(() => {
    let focused: Element | null = document.activeElement;
    while (focused?.shadowRoot?.activeElement) focused = focused.shadowRoot.activeElement;
    return {
      ring: getComputedStyle(document.documentElement).getPropertyValue("--focus-ring").trim(),
      outline: focused ? getComputedStyle(focused).outlineColor : "",
      outlineStyle: focused ? getComputedStyle(focused).outlineStyle : ""
    };
  });
  const env = view.getByRole("region", { name: "From your login shell" });
  const track = await env.locator("nsb-switch").evaluate((el) => {
    const t = el.shadowRoot?.querySelector('[role="switch"]');
    return t ? getComputedStyle(t).backgroundColor : "";
  });
  const card = await env.evaluate((el) => getComputedStyle(el).backgroundColor);
  const transparent = ["", "transparent", "rgba(0, 0, 0, 0)"];
  expect(look.ring).toBe("#ff6b6b");
  expect(look.outlineStyle).toBe("solid");
  expect(transparent).not.toContain(look.outline);
  expect(transparent).not.toContain(track);
  expect(track).not.toBe(card);
});

// Parity capture of the same state (NSB_PARITY=1).
test("parity_settings_keys_light", async ({ page }) => {
  test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");
  await openLightKeys(page);
  await page.waitForTimeout(600);
  await page.screenshot({ path: "design/parity/settings-keys-light-app.png" });
});

test("sandbox_defaults_validate_like_the_sheet", async ({ page }) => {
  const view = await openSettings(page, "defaults");
  const timeout = view.getByRole("spinbutton", { name: "Timeout" });
  await timeout.pressSequentially("x");
  await expect(timeout).toHaveValue("");
  await timeout.fill("0");
  await timeout.press("Tab");
  await expect(view.locator("nsb-text-field#timeout")).toContainText("Use a value from 1");
  await expect(timeout).toHaveAttribute("aria-invalid", "true");
  // The size is saved, the timeout was not: New sandbox starts from both.
  await view.getByRole("radio", { name: "Large", exact: true }).click();
  await page.locator("nsb-rail").getByRole("button", { name: /Sandboxes/ }).click();
  await page.getByRole("button", { name: "Launch agent", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet.getByRole("radio", { name: "Large", exact: true })).toBeChecked();
  await expect(sheet.getByRole("radio", { name: "No limit" })).toBeChecked();
});
