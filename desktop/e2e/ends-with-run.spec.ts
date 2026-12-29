// A sandbox that nanosb v0.3.0 started has its disk only while it runs (sketch
// 2c⁗⁗): what ends the run asks first, says which files go with it, and gives
// the command that copies them.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const OLD = "web-preview";
const COPY = `cp -Rp /Users/me/.nanosandbox/bundles/138489cd-d368-4a68-8371-9e1069518001/rootfs ${OLD}-files`;

async function open(page: Page, screen: "sb" | "ws", old: string): Promise<void> {
  await page.addInitScript((name) => {
    window.__NSB_ENDS__ = name;
    const written: string[] = [];
    Object.assign(window, { __copied: written });
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (t: string) => void written.push(t) } });
  }, old);
  await openScreen(page, screen);
}

test("a_stop_says_which_files_end_and_how_to_copy_them", async ({ page }) => {
  await open(page, "sb", OLD);
  const view = page.locator("nsb-sandboxes");
  const host = view.locator("nsb-dialog.confirm");
  const ask = page.getByRole("alertdialog", { name: `Stop ${OLD}?` });
  // (The table's rows have no Stop: the drawer has.)
  const stop = async (name: string) => {
    // The open panel lies over the table.
    const drawer = view.locator("nsb-sandbox-drawer");
    if (!(await drawer.isVisible())) await view.getByRole("row", { name: new RegExp(name) }).click();
    await expect(drawer).toContainText(name);
    await drawer.getByRole("button", { name: /^Stop/ }).click();
  };
  await stop(OLD);
  await expect(ask).toBeVisible();
  const note = host.getByRole("note");
  await expect(note).toContainText("(/root, installed packages) end with that run");
  await expect(note.locator("code")).toHaveText(COPY);
  // The whole command shows, inside the dialog.
  const [box, panel] = [await note.boundingBox(), await ask.boundingBox()];
  expect(box!.x).toBeGreaterThanOrEqual(panel!.x);
  expect(box!.x + box!.width).toBeLessThanOrEqual(panel!.x + panel!.width);
  await expect(host.getByRole("button", { name: "Cancel" })).toBeFocused();
  await note.getByRole("button", { name: "Copy command" }).click();
  expect(await page.evaluate(() => (window as unknown as { __copied: string[] }).__copied)).toEqual([COPY]);
  await expect(page.locator("nsb-toast").first()).toContainText("Command copied");
  // The dialog stays for the answer; Cancel leaves the sandbox running.
  await host.getByRole("button", { name: "Cancel" }).click();
  await expect(ask).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_ROW_STATES__ ?? [])).toEqual([]);

  await stop(OLD);
  await host.getByRole("button", { name: "Stop", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ROW_STATES__ ?? [])).toContain(`${OLD}:stopped`);

  // Any other is stopped as before.
  await view.locator("nsb-sandbox-drawer").getByRole("button", { name: "Close" }).click();
  await stop("pg-test");
  await expect.poll(() => page.evaluate(() => window.__NSB_ROW_STATES__ ?? [])).toContain("pg-test:stopped");
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
});

test("the_palettes_restart_asks_too", async ({ page }) => {
  await open(page, "ws", "claude-a3f9c1");
  const ws = page.locator("nsb-workspace");
  await ws.locator("nsb-ws-drawer").waitFor();
  await ws.evaluate((el: HTMLElementTagNameMap["nsb-workspace"]) => el.run("/restart"));
  await expect(page.getByRole("alertdialog", { name: "Restart claude-a3f9c1?" })).toBeVisible();
  const host = ws.locator("nsb-dialog.confirm[open]");
  await expect(host).toContainText("It goes on with its files, but if it can't start again, its run ends");
  await expect(host.getByRole("note")).toContainText("claude-a3f9c1-files");
  await host.getByRole("button", { name: "Restart", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ROW_STATES__ ?? [])).toContain("claude-a3f9c1:restarting");
});
