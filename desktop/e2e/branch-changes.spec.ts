import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("the_branch_row_opens_the_changes_screen_and_back", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  const row = drawer.locator(".brow");
  await expect(row).toContainText("nanosb/a3f9c1");
  await expect(row).toContainText("→ main");
  await expect(row).toContainText("+65");
  await row.locator(".bmain").click();
  const screen = drawer.locator("nsb-branch-changes");
  await expect(screen.locator(".head h3")).toHaveText("Changes");
  await expect(screen.locator(".sum")).toContainText("3 commits · 3 uncommitted · 5 files");
  await expect(screen.locator(".row")).toHaveCount(5 + 2);
  // The panel's sections are hidden, not removed (staged ticks stay).
  await expect(drawer.locator("nsb-sandbox-skills")).toBeHidden();
  // A file's diff against the start, inline.
  await screen.locator("button.file", { hasText: "client.rs" }).click();
  await expect(screen.locator(".diffprev")).toContainText("retry(3");
  // An earlier branch: its files, read-only; back returns to the branch, then the panel.
  await screen.locator("button.file", { hasText: "nanosb/77c2e0" }).click();
  await expect(screen.locator(".head h3")).toHaveText("nanosb/77c2e0");
  await expect(screen.locator(".viewing")).toContainText("read-only");
  await screen.getByRole("button", { name: "Back to this branch's changes" }).click();
  await expect(screen.locator(".head h3")).toHaveText("Changes");
  await page.keyboard.press("Escape");
  await expect(screen).toHaveCount(0);
  await expect(drawer.locator("nsb-sandbox-skills")).toBeVisible();
});

test("create_pr_sends_the_dialogs_answers", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.locator(".brow").getByRole("button", { name: "Create PR" }).click();
  const dialog = drawer.locator("nsb-pr-dialog nsb-dialog");
  await expect(dialog).toContainText("Pushes nanosb/a3f9c1 to origin (github.com/acme/nanosandbox) and opens a pull request with gh.");
  await expect(dialog).toContainText("Commit 3 uncommitted files first");
  await dialog.getByRole("switch", { name: "Draft" }).click();
  await dialog.getByRole("button", { name: "Create PR" }).click();
  await expect(dialog).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_PR_CREATES__ ?? []);
  expect(reqs).toEqual([
    {
      title: "Retry the supervisor connect",
      body: "- Retry the supervisor connect\n- Add retry tests\n- Drop the old retry helper",
      base: "main",
      draft: true,
      commit_first: true,
      branch: "nanosb/a3f9c1",
      head: "4f1c2d9",
      uncommitted_state: "e69de29",
      new_branch: null,
      confirmed: []
    }
  ]);
  await expect(page.locator("nsb-app-toaster")).toContainText("Pull request created for nanosb/a3f9c1");
});

test("without_gh_the_button_pushes_and_opens_github", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_NO_GH__ = true));
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.locator(".brow").getByRole("button", { name: "Create PR" }).click();
  const dialog = drawer.locator("nsb-pr-dialog nsb-dialog");
  await expect(dialog.getByRole("button", { name: "Push and open on GitHub" })).toBeVisible();
  await expect(dialog.getByRole("switch", { name: "Draft" })).toHaveCount(0);
});

test("a_folder_pane_has_no_branch_row", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_FOLDER_PANE__ = true));
  await openScreen(page, "ws");
  await expect(page.locator("nsb-ws-drawer .files")).toBeVisible();
  await expect(page.locator("nsb-ws-drawer .brow")).toHaveCount(0);
});
