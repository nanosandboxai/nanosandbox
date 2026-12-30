// Artifacts: the library page, a sandbox's section in its panel, the files of
// a new sandbox, and files dropped on a terminal (their path, never an Enter).
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const toasts = (page: Page) => page.locator("nsb-toaster nsb-toast");

/** Drop files of this computer at the middle of `selector`, as the webview reports it. */
async function drop(page: Page, selector: string, paths: string[]): Promise<void> {
  const box = await page.locator(selector).first().boundingBox();
  if (!box) throw new Error(`${selector} is not on the page`);
  const position = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  const send = (event: string, payload: unknown) =>
    page.evaluate(([e, p]) => (window as unknown as { __TAURI_INTERNALS__: { invoke(c: string, a: unknown): Promise<unknown> } }).__TAURI_INTERNALS__.invoke("plugin:event|emit", { event: e, payload: p }), [event, payload] as const);
  await send("tauri://drag-enter", { paths, position });
  await expect(page.locator(".drop-here")).toBeVisible();
  await send("tauri://drag-drop", { paths, position });
  await expect(page.locator(".drop-here")).toHaveCount(0);
}

test("the_library_uploads_edits_and_deletes", async ({ page }) => {
  await openScreen(page, "artifacts");
  const view = page.locator("nsb-artifacts");
  await expect(view.getByRole("heading", { name: "Artifacts" })).toBeVisible();
  await expect(view.locator("tbody tr")).toHaveCount(3);
  await expect(view.locator("tbody tr").first()).toContainText("All sandboxes");

  // A name the library has takes the old file's place; who gets it stays.
  await drop(page, "nsb-artifacts", ["/Users/me/docs/style-guide.md"]);
  const upload = view.locator("nsb-artifact-dialog");
  await expect(upload).toContainText("replaces yours");
  await expect(upload).toContainText("Who gets them stays as it is.");
  await upload.getByRole("button", { name: "Upload", exact: true }).click();
  await expect(toasts(page).first()).toContainText("style-guide.md is in your library");
  await expect(view.locator("tbody tr")).toHaveCount(3);

  await view.getByRole("button", { name: "Edit brand-logo.svg" }).click();
  const name = upload.getByRole("textbox", { name: "Name" });
  await name.fill("style-guide.md");
  await expect(upload.getByRole("button", { name: "Save" })).toBeDisabled();
  await name.fill("logo.svg");
  await upload.getByRole("button", { name: "Save" }).click();
  await expect(view.locator("tbody")).toContainText("logo.svg");

  await view.getByRole("button", { name: "Delete style-guide.md" }).click();
  const confirm = view.locator("nsb-dialog.confirm");
  await expect(confirm).toContainText("claude-a3f9c1 and codex-5b8d14 keep their copy.");
  await confirm.getByRole("button", { name: "Delete" }).click();
  await expect(view.locator("tbody tr")).toHaveCount(2);
});

test("an_empty_library_says_what_it_is_for", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_NO_ARTIFACTS__ = true));
  await openScreen(page, "artifacts");
  await expect(page.locator("nsb-artifacts")).toContainText("Keep files that your agents need again and again");
});

test("the_panel_gives_and_removes_files", async ({ page }) => {
  await openScreen(page, "ws");
  const section = page.locator("nsb-sandbox-artifacts");
  await expect(section.locator(".it")).toHaveCount(2);
  await section.getByRole("button", { name: "Choose artifacts", exact: true }).click();
  await section.getByRole("checkbox", { name: "Take brand-logo.svg" }).click();
  await section.locator("nsb-dialog.choose").getByRole("button", { name: "Add" }).click();
  await expect(section.locator('.it[data-name="brand-logo.svg"]')).toContainText("from the library");

  await section.getByRole("button", { name: "Upload files for the agent" }).click();
  await expect(section.locator(".it")).not.toHaveCount(3);

  // One that is only here is asked about; one the library has goes at once.
  await section.getByRole("button", { name: "Remove brand-logo.svg from claude-a3f9c1" }).click();
  await expect(section.locator('.it[data-name="brand-logo.svg"]')).toHaveCount(0);
  await section.getByRole("button", { name: "Delete notes from call.txt" }).click();
  const confirm = page.locator('nsb-ws-drawer nsb-dialog.confirm[heading="Delete notes from call.txt?"]');
  await expect(confirm).toContainText("It is only in claude-a3f9c1, so it is gone then.");
  await confirm.getByRole("button", { name: "Delete" }).click();
  await expect(section.locator('.it[data-name="notes from call.txt"]')).toHaveCount(0);
});

test("a_file_dropped_on_the_terminal_types_its_path_without_enter", async ({ page }) => {
  await openScreen(page, "ws");
  await expect(page.locator("nsb-pane .xterm-screen").first()).toBeVisible();
  await page.evaluate(() => {
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke(c: string, a: unknown, o?: unknown): Promise<unknown> } }).__TAURI_INTERNALS__;
    const real = internals.invoke.bind(internals);
    const typed: string[] = [];
    (window as unknown as { typed: string[] }).typed = typed;
    internals.invoke = (c, a, o) => {
      if (c === "pty_input") typed.push(JSON.stringify(a) + (a instanceof Uint8Array ? new TextDecoder().decode(a) : ""));
      return real(c, a, o);
    };
  });
  await drop(page, "nsb-pane .body", ["/Users/me/call notes.md"]);
  const note = page.locator("nsb-pane .drop-note").first();
  await expect(note).toContainText("call notes.md is in the sandbox");
  await expect(note).toContainText("Its path is in the prompt. You press Enter.");
  const typed = await page.evaluate(() => (window as unknown as { typed: string[] }).typed.join("\n"));
  expect(typed).not.toBe("");
  expect(typed).not.toContain("\\r");
  await note.getByRole("button", { name: "Keep in library" }).click();
  await expect(page.locator("nsb-pane nsb-artifact-dialog").getByRole("textbox", { name: "Name" })).toHaveValue("call notes.md");
});

test("a_new_sandbox_takes_library_files_and_its_own", async ({ page }) => {
  await openScreen(page, "new");
  const group = page.locator("nsb-artifact-picker");
  await expect(group.getByRole("checkbox", { name: "Use style-guide.md" })).toHaveAttribute("aria-checked", "true");
  await group.getByRole("checkbox", { name: "Use brand-logo.svg" }).click();
  await expect(group).toContainText("2 of 3");
  await group.getByRole("button", { name: "Upload" }).click();
  await expect(group.locator(".own .it").first()).toContainText("only here");
  await page.locator("nsb-new-agent").getByRole("radio", { name: "Git repo" }).click();
  await expect(page.locator("nsb-new-agent")).toContainText("artifacts picked here");
});
