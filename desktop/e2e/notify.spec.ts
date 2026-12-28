// One place for notifications (sketch screen 5d, toast-variants.html A): an
// action failure is one toast at the bottom right, above the status bar, and
// an entry in the bell; a runtime refusal is worded plainly with its action.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const toasts = (page: Page) => page.locator("nsb-toaster nsb-toast");

test("an_action_failure_is_one_toast_bottom_right_and_a_bell_entry", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await view.getByRole("button", { name: "Kill web-preview" }).click();
  await expect(page.getByRole("alertdialog", { name: "Kill web-preview?" })).toBeVisible();
  // Slotted content is not inside the kit's <dialog>: its buttons are read from the host.
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Kill" }).click();

  await expect(toasts(page)).toHaveCount(1);
  const toast = toasts(page).first();
  await expect(toast.getByRole("alert")).toContainText("Could not kill web-preview");
  await expect(toast).toContainText("Sandbox 'web-preview' is busy.");
  // No raw protocol code in what the user reads.
  expect(await toast.getByRole("alert").innerText()).not.toMatch(/\b[a-z]+_[a-z_]+:/);
  // Nothing inline on the page.
  await expect(view.locator(".notice")).toHaveCount(0);

  // Bottom right: 12 px from the right edge, just above the 24 px status bar.
  const box = await toast.boundingBox();
  const vp = page.viewportSize();
  if (!box || !vp) throw new Error("no layout");
  expect(Math.round(vp.width - (box.x + box.width))).toBe(12);
  expect(Math.round(vp.height - (box.y + box.height))).toBe(34);

  // The bell keeps it, with the raw code under the plain words.
  const bell = page.locator("nsb-notifications");
  await expect(bell.getByRole("button", { name: "Notifications (1 unread)" })).toBeVisible();
  await bell.getByRole("button", { name: /Notifications/ }).click();
  const list = bell.getByRole("dialog", { name: "Notifications" });
  await expect(list).toContainText("Could not kill web-preview");
  await expect(list.locator("code")).toHaveText("Conflict: invalid_state: sandbox 'web-preview' is busy");

  // An error stays until dismissed.
  await page.waitForTimeout(4500);
  await expect(toasts(page)).toHaveCount(1);
  await toast.getByRole("button", { name: "Dismiss" }).click();
  await expect(toasts(page)).toHaveCount(0);
});

test("an_error_toast_copies_its_raw_details", async ({ page, context, browserName }) => {
  // WebKit has no clipboard-write permission (writing needs none there).
  await context.grantPermissions(browserName === "webkit" ? ["clipboard-read"] : ["clipboard-read", "clipboard-write"]);
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await view.getByRole("button", { name: "Kill web-preview" }).click();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Kill" }).click();
  const toast = toasts(page).first();
  await toast.getByRole("button", { name: "Copy details" }).click();
  await expect(toast.getByRole("button", { name: "Copied" })).toBeVisible();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("Conflict: invalid_state: sandbox 'web-preview' is busy");
  // It stays; the label comes back.
  await expect(toast.getByRole("button", { name: "Copy details" })).toBeVisible();
  await expect(toasts(page)).toHaveCount(1);
});

test("a_full_disk_says_so_plainly_and_opens_storage", async ({ page }) => {
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("row", { name: /codex-7be210/ }).click();
  const drawer = page.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("heading", { name: "codex-7be210" })).toBeVisible();
  await drawer.getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Fork" }).click();

  const toast = toasts(page).first();
  await expect(toast).toContainText("Not enough disk space to start a sandbox");
  await expect(toast).toContainText("785 MB free, 2 GB needed.");
  await expect(toast).not.toContainText("invalid_state");
  await toast.getByRole("button", { name: "Open storage" }).click();
  await expect(page.locator("nsb-settings").getByRole("heading", { name: "Runtime & storage" })).toBeVisible();
  await expect(toasts(page)).toHaveCount(0);
});

test("a_full_disk_in_new_sandbox_is_a_plain_sentence_in_the_sheet", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  // A provider/model the stub fails with a full disk (a model passes the Model rule).
  await sheet.getByRole("combobox", { name: "Model" }).fill("stub/full-disk");
  await sheet.getByRole("combobox", { name: "Model" }).press("Tab");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  const alert = sheet.getByRole("alert");
  await expect(alert).toHaveText("Not enough disk space to start a sandbox. 785 MB free, 2 GB needed.");
  await expect(sheet).not.toContainText("invalid_state");
  await expect(sheet).toBeVisible();
});

test("a_toast_raised_over_an_open_dialog_is_above_it_and_clickable", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await view.locator(".pagehead").getByRole("button", { name: "Create volume" }).click();
  await expect(view.getByRole("dialog", { name: "Create volume" })).toBeVisible();
  await page.evaluate(async (url) => {
    const { notify }: typeof import("../src/notices") = await import(url);
    notify({ tone: "error", title: "Something failed", action: { label: "Retry", run: () => document.body.setAttribute("data-retried", "yes") } });
  }, "/src/notices.ts");
  const toast = page.locator("nsb-toaster nsb-toast");
  await expect(toast).toContainText("Something failed");
  // A real click (hit-tested): it reaches the toast, not the dialog's backdrop.
  await toast.getByRole("button", { name: "Retry" }).click();
  await expect(page.locator("body")).toHaveAttribute("data-retried", "yes");
  await expect(toast).toHaveCount(0);
  await expect(view.getByRole("dialog", { name: "Create volume" })).toBeVisible();
});

test("a_toast_shown_before_a_dialog_opens_moves_above_it", async ({ page }) => {
  await openScreen(page, "vol");
  const view = page.locator("nsb-volumes");
  await expect(view.getByRole("row", { name: /pg-data/ })).toBeVisible();
  await page.evaluate(async (url) => {
    const { notify }: typeof import("../src/notices") = await import(url);
    notify({ tone: "warning", title: "Heads up", action: { label: "Got it", run: () => document.body.setAttribute("data-ack", "yes") } });
  }, "/src/notices.ts");
  const toast = page.locator("nsb-toaster nsb-toast");
  await expect(toast).toContainText("Heads up");
  await view.locator(".pagehead").getByRole("button", { name: "Create volume" }).click();
  await expect(view.getByRole("dialog", { name: "Create volume" })).toBeVisible();
  await toast.getByRole("button", { name: "Got it" }).click();
  await expect(page.locator("body")).toHaveAttribute("data-ack", "yes");
  // Closing the dialog brings the stack home; a new toast shows there.
  await page.keyboard.press("Escape");
  await expect(view.getByRole("dialog", { name: "Create volume" })).toBeHidden();
  await page.evaluate(async (url) => {
    const { notify }: typeof import("../src/notices") = await import(url);
    notify({ tone: "error", title: "Back home" });
  }, "/src/notices.ts");
  await expect(page.locator("nsb-app-toaster nsb-toaster nsb-toast")).toContainText("Back home");
});

/** `notify()` through the app's own module (the page's instance, served by vite). */
async function raise(page: Page, o: { tone: "success" | "info" | "warning" | "error"; title: string }): Promise<void> {
  await page.evaluate(
    async ([url, opts]) => {
      const { notify }: typeof import("../src/notices") = await import(url);
      notify(opts);
    },
    ["/src/notices.ts", o] as const
  );
}

test("dismissing_or_auto_hiding_a_toast_never_closes_the_dialog_under_it", async ({ page }) => {
  await openScreen(page, "img");
  const view = page.locator("nsb-images");
  await view.getByRole("button", { name: "Pull image" }).click();
  const dialog = view.getByRole("dialog", { name: "Pull image" });
  await expect(dialog).toBeVisible();
  const field = view.locator("nsb-dialog.pull").getByRole("textbox");
  await field.fill("alpine:3");

  // (a) Dismiss clicked.
  await raise(page, { tone: "error", title: "Something failed" });
  const toast = page.locator("nsb-toaster nsb-toast");
  await expect(toast).toContainText("Something failed");
  await toast.getByRole("button", { name: "Dismiss" }).click();
  await expect(toast).toHaveCount(0);
  await expect(dialog).toBeVisible();
  await expect(field).toHaveValue("alpine:3");

  // (b) An info toast hides itself after 4 s.
  await page.mouse.move(5, 5);
  await raise(page, { tone: "info", title: "Just so you know" });
  await expect(toast).toContainText("Just so you know");
  await expect(toast).toHaveCount(0, { timeout: 8000 });
  await expect(dialog).toBeVisible();
  await expect(field).toHaveValue("alpine:3");
  // A new toast still shows above the same dialog.
  await raise(page, { tone: "error", title: "Again" });
  await expect(toast).toContainText("Again");
  await expect(dialog).toBeVisible();
});

test("a_toast_over_the_key_form_leaves_it_open", async ({ page }) => {
  await page.addInitScript(() => window.localStorage.setItem("nsb.settings.section", "keys"));
  await openScreen(page, "settings");
  const view = page.locator("nsb-settings");
  await view.getByRole("button", { name: "Add key", exact: true }).click();
  const form = page.getByRole("dialog", { name: "Add key" });
  await expect(form).toBeVisible();
  await raise(page, { tone: "warning", title: "Heads up" });
  const toast = page.locator("nsb-toaster nsb-toast");
  await toast.getByRole("button", { name: "Dismiss" }).click();
  await expect(toast).toHaveCount(0);
  await expect(form).toBeVisible();
  // Away from where the next toast appears (hovering pauses its timer).
  await page.mouse.move(5, 5);
  await raise(page, { tone: "success", title: "Done" });
  await expect(toast).toContainText("Done");
  await expect(toast).toHaveCount(0, { timeout: 8000 });
  await expect(form).toBeVisible();
});
