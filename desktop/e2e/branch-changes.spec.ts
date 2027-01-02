import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("the_repository_row_opens_the_changes_screen_and_back", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  const row = drawer.locator(".brow");
  await expect(row.locator(".nm")).toHaveText("nanosandbox");
  await expect(row.locator(".tot")).toHaveText("+65 −5");
  await expect(row.locator(".bmain")).toHaveAttribute("title", "nanosandbox: nanosb/a3f9c1 → main · 3 commits, 3 uncommitted");
  await row.locator(".bmain").click();
  const screen = drawer.locator("nsb-branch-changes");
  await expect(screen.locator(".head h3")).toHaveText("Changes");
  await expect(screen.locator(".sum")).toContainText("3 commits · 3 uncommitted · 5 files");
  await expect(screen.locator(".row")).toHaveCount(5 + 2);
  // A file's row is a plain list row, not a native button.
  const look = await screen.locator("button.file").first().evaluate((b) => {
    const c = getComputedStyle(b);
    return { bg: c.backgroundColor, left: c.borderLeftWidth, cursor: c.cursor, display: c.display };
  });
  expect(look).toEqual({ bg: "rgba(0, 0, 0, 0)", left: "0px", cursor: "pointer", display: "flex" });
  // The panel's sections are hidden, not removed (staged ticks stay).
  await expect(drawer.locator("nsb-sandbox-skills")).toBeHidden();
  // A file opens in the editor drawer beside the panel, not under its row: its changes against the branch's start.
  await screen.locator("button.file", { hasText: "client.rs" }).click();
  const view = page.locator("nsb-workspace nsb-editor-view");
  await expect(view.locator(".cm-content")).toContainText("retry(3");
  await expect(view.getByRole("radio", { name: "Changes" })).toBeChecked();
  await expect(screen.locator(".diffprev")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(view).toHaveCount(0);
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

test("create_pr_shows_what_is_pushed_and_sends_the_dialogs_answers", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.locator(".brow").getByRole("button", { name: "Create PR" }).click();
  const dialog = drawer.locator("nsb-pr-dialog nsb-dialog");
  await expect(dialog).toContainText("Pushes nanosb/a3f9c1 to origin (github.com/acme/nanosandbox) and opens a pull request with gh.");
  await expect(dialog).toContainText("What is pushed · 3 commits · 4 files");
  await expect(dialog.locator(".cm")).toHaveCount(3);
  await expect(dialog.locator(".f").first()).toContainText("+18 −2");
  await expect(dialog).toContainText("Commit 3 uncommitted files first");
  await expect(dialog).toContainText("gh opens it as jan.");
  await expect(dialog).toContainText("As Jan Vaca <jan@example.com>: crates/host/src/lib.rs, notes.md, src/new.rs.");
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

test("create_pr_asks_to_tick_each_doubt_and_for_a_branch_name", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_PR_DOUBTS__ = true));
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.locator(".brow").getByRole("button", { name: "Create PR" }).click();
  const dialog = drawer.locator("nsb-pr-dialog nsb-dialog");
  const create = dialog.getByRole("button", { name: "Create PR" });
  await expect(dialog.locator(".confirm .c")).toHaveCount(2);
  await expect(dialog.locator(".confirm .c").first()).toContainText("was github.com/acme/notes");
  await expect(dialog.locator(".confirm .c").first()).toContainText("now github.com/someone-else/notes");
  // The LFS server is said once: in its tick.
  await expect(dialog.locator(".lfs")).toHaveCount(0);
  await expect(dialog).toContainText("Tick each to go on.");
  await expect(dialog.locator("p.lead")).not.toContainText("someone-else");
  await expect(dialog).toContainText("1 commit is from before the sandbox and not on main yet");
  await expect(dialog).toContainText("Only in the history: .env.");
  // Commit first is off in a folder of yours.
  await expect(dialog.getByRole("checkbox", { name: "Commit 1 uncommitted file first" })).not.toBeChecked();
  await expect(create).toBeDisabled();
  await dialog.getByRole("checkbox", { name: "The push address changed since the first sandbox" }).click();
  await expect(create).toBeDisabled();
  await dialog.getByRole("checkbox", { name: "The server for files in Git LFS changed since the first sandbox" }).click();
  await expect(create).toBeEnabled();
  await expect(dialog).not.toContainText("Tick each to go on.");
  // No name: off again.
  await dialog.getByRole("textbox", { name: "Branch name" }).fill("");
  await expect(create).toBeDisabled();
  await dialog.getByRole("textbox", { name: "Branch name" }).fill("notes-app");
  await create.click();
  await expect(dialog).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_PR_CREATES__ ?? []);
  expect(reqs[0]?.new_branch).toBe("notes-app");
  expect(reqs[0]?.commit_first).toBe(false);
  expect(reqs[0]?.confirmed).toHaveLength(2);
});

test("without_gh_the_button_pushes_and_opens_github", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_NO_GH__ = true));
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await drawer.locator(".brow").getByRole("button", { name: "Create PR" }).click();
  const dialog = drawer.locator("nsb-pr-dialog nsb-dialog");
  await expect(dialog.getByRole("button", { name: "Push and open" })).toBeVisible();
  await expect(dialog.getByRole("switch", { name: "Draft" })).toHaveCount(0);
});

test("a_folder_without_git_has_no_repository_row", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_FOLDER_PANE__ = true));
  await openScreen(page, "ws");
  await expect(page.locator("nsb-ws-drawer [data-section=outputs] button.outf")).toHaveCount(3);
  await expect(page.locator("nsb-ws-drawer .brow")).toHaveCount(0);
  await expect(page.locator("nsb-ws-drawer [data-section=changes]")).toContainText("No changes yet.");
  await expect(page.locator("nsb-ws-drawer [data-section=outputs]")).toContainText("This folder is not a Git repository.");
});

test("two_repositories_each_with_their_row_and_menu", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_REPOS__ = true));
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  const rows = drawer.locator(".brow");
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0).getByRole("button", { name: "Open PR #42" })).toBeVisible();
  await expect(rows.nth(1).getByRole("button", { name: "Create PR" })).toBeVisible();
  // The menu by keyboard: Push branch only pushes what the panel shows.
  await rows.nth(1).getByRole("button", { name: "More ways to share this branch" }).click();
  await expect(page.getByRole("menuitem", { name: "Create draft PR" })).toBeVisible();
  await page.getByRole("menuitem", { name: "Push branch only" }).click();
  await expect(page.locator("nsb-app-toaster")).toContainText("Pushed nanosb/a3f9c1");
  expect(await page.evaluate(() => window.__NSB_PUSHES__)).toEqual([{ repo: "api", shown: "nanosb/a3f9c1", head: "4f1c2d9" }]);
  // A row has no file list: the files are on its Changes screen.
  await expect(drawer.locator("button.file")).toHaveCount(0);
});

test("the_panel_at_260_px_keeps_the_row_whole", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_REPOS__ = true));
  await openScreen(page, "ws");
  const split = page.locator("nsb-workspace").getByRole("separator", { name: "Resize the sandbox panel" });
  await split.focus();
  await page.keyboard.press("Home");
  const row = page.locator("nsb-ws-drawer .brow").nth(1);
  const share = row.locator(".share");
  await expect(share).toBeVisible();
  const [r, s] = await Promise.all([row.boundingBox(), share.boundingBox()]);
  expect(s!.x + s!.width).toBeLessThanOrEqual(r!.x + r!.width + 0.5);
});

test("a_remote_without_github_can_still_be_pushed_and_says_why_no_pr", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_FOLDER_GIT__ = true));
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-ws-drawer");
  await expect(drawer.locator(".summary .where")).toContainText("worktree");
  await expect(drawer.locator(".summary .where")).toContainText("feat/retry");
  await expect(drawer.locator(".note.why")).toContainText("git remote add origin <url>");
  await expect(drawer.locator(".brow").getByRole("button", { name: "Create PR" })).toBeDisabled();
  await drawer.getByRole("button", { name: "More ways to share this branch" }).click();
  await expect(page.getByRole("menuitem", { name: "Push branch only (no origin remote)" })).toBeDisabled();
});
