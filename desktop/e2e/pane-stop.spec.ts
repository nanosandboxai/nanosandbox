// A stop or restart the app asked for: the pane shows "Stopping <agent>" /
// "Restarting <agent>" with the core's steps (Pane.stopping) as they move,
// centred like the start-up, and never a blank body between Live and
// Stopped (or Live again). Sampled every frame.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** Every frame from now on: the claude pane's headings and steps, and frames where it was neither live nor covered. */
async function record(page: Page): Promise<() => Promise<{ heads: string[]; steps: string[]; blank: number }>> {
  await page.evaluate(() => {
    const w = window as unknown as { __rec: { heads: string[]; steps: string[]; blank: number } };
    w.__rec = { heads: [], steps: [], blank: 0 };
    const deep = (root: Document | ShadowRoot, sel: string): Element[] => {
      const out = [...root.querySelectorAll(sel)];
      for (const el of root.querySelectorAll("*")) if (el.shadowRoot) out.push(...deep(el.shadowRoot, sel));
      return out;
    };
    const push = (list: string[], t: string) => {
      if (t && list.at(-1) !== t) list.push(t);
    };
    const sample = () => {
      const p = deep(document, 'nsb-pane[aria-label^="claude"]')[0] as (Element & { pane?: { status: { kind: string } } }) | undefined;
      const root = p?.shadowRoot;
      if (p?.pane && root) {
        push(w.__rec.heads, root.querySelector(".loading .head")?.textContent?.trim() ?? "");
        push(w.__rec.steps, root.querySelector(".loading .st.now span")?.textContent?.trim() ?? "");
        // Not live and nothing over the terminal: a blank (black) body.
        if (p.pane.status.kind !== "Connected" && !root.querySelector(".loading")) w.__rec.blank++;
      }
      requestAnimationFrame(sample);
    };
    sample();
  });
  return () => page.evaluate(() => (window as unknown as { __rec: { heads: string[]; steps: string[]; blank: number } }).__rec);
}

async function openLive(page: Page) {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const pane = ws.locator('nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".xterm")).toBeVisible();
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  return { ws, pane };
}

test("stop_shows_stopping_with_its_steps_and_never_a_blank_pane", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_STOP__ = 700;
  });
  const { ws, pane } = await openLive(page);
  const rec = await record(page);
  await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
  await page.getByRole("menuitem", { name: "Stop" }).click();
  await ws.locator('nsb-dialog.confirm[heading="Stop claude-a3f9c1?"]').getByRole("button", { name: "Stop" }).click();
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".head")).toHaveText("Stopping claude");
  await expect(view.locator(".st.now")).toContainText("Stopping the VM");
  await expect(view.locator(".st.now")).toContainText("Cleaning up");
  await expect(view.locator(".st.done")).toContainText("Stopping the VM");
  await expect(view.getByRole("button", { name: "Show log" })).toBeVisible();
  await expect(view.locator(".head")).toHaveText("Stopped");
  const seen = await rec();
  expect(seen.blank).toBe(0);
  expect(seen.heads).toEqual(expect.arrayContaining(["Stopping claude", "Stopped"]));
  expect(seen.steps).toEqual(expect.arrayContaining(["Stopping the VM", "Cleaning up"]));
});

test("restart_shows_restarting_with_its_steps_and_never_a_blank_pane", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_RESTART__ = true;
  });
  const { ws, pane } = await openLive(page);
  const rec = await record(page);
  await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
  await page.getByRole("menuitem", { name: "Restart" }).click();
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".head")).toHaveText("Restarting claude");
  await expect(view.locator(".st.now")).toContainText("Checking resources", { timeout: 10_000 });
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  const seen = await rec();
  expect(seen.blank).toBe(0);
  expect(seen.heads).toContain("Restarting claude");
  expect(seen.steps).toEqual(expect.arrayContaining(["Stopping the VM", "Cleaning up", "Checking resources"]));
});

test("kill_shows_stopping_with_saving_project_work_then_the_pane_goes", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_STOP__ = 500;
  });
  const { pane } = await openLive(page);
  const rec = await record(page);
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await pane.getByRole("menuitem", { name: "Kill" }).click();
  await page.locator("nsb-dialog.confirm").getByRole("button", { name: /^Kill/ }).click();
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".head")).toHaveText("Stopping claude");
  // Its project is a git clone: it is saved.
  await expect(view.locator(".st.now")).toContainText("Saving project work");
  await expect(pane).toHaveCount(0);
  const seen = await rec();
  expect(seen.blank).toBe(0);
  expect(seen.steps).toEqual(expect.arrayContaining(["Stopping the VM", "Cleaning up", "Saving project work"]));
});

// A folder-mode pane (or one with no project) has nothing to save: its
// Kill never says Saving project work.
test("kill_of_a_folder_pane_never_says_saving", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_STOP__ = 400;
    window.__NSB_FOLDER_PANE__ = true;
  });
  const { pane } = await openLive(page);
  const rec = await record(page);
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await pane.getByRole("menuitem", { name: "Kill" }).click();
  await page.locator("nsb-dialog.confirm").getByRole("button", { name: /^Kill/ }).click();
  await expect(pane.locator(".loading .head")).toHaveText("Stopping claude");
  await expect(pane).toHaveCount(0, { timeout: 10_000 });
  const seen = await rec();
  expect(seen.blank).toBe(0);
  expect(seen.steps).toContain("Cleaning up");
  expect(seen.steps).not.toContain("Saving project work");
});
