// Controls follow the sandbox's real state (docs/desktop.md, Sandbox states).
// The stub acknowledges a stop at once and stops later, as the runtime does.
import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const NAME = "claude-a3f9c1";

/** From now on, every frame: what the claude row reads and offers. */
async function record(page: Page): Promise<() => Promise<string[]>> {
  await page.evaluate((name) => {
    const w = window as unknown as { __rows: string[] };
    w.__rows = [];
    const deep = (root: Document | ShadowRoot, sel: string): Element | null => {
      const hit = root.querySelector(sel);
      if (hit) return hit;
      for (const el of root.querySelectorAll("*")) {
        const inner = el.shadowRoot && deep(el.shadowRoot, sel);
        if (inner) return inner;
      }
      return null;
    };
    const sample = () => {
      const tr = deep(document, `tr[data-name="${name}"]`);
      if (tr) {
        const on = [...tr.querySelectorAll<HTMLButtonElement>(".rowact button")].filter((b) => !b.disabled).map((b) => b.dataset.action);
        const now = `${tr.querySelector(".st")?.textContent?.trim()}: ${on.join(" ")}`;
        if (w.__rows.at(-1) !== now) w.__rows.push(now);
      }
      requestAnimationFrame(sample);
    };
    sample();
  }, NAME);
  return () => page.evaluate(() => (window as unknown as { __rows: string[] }).__rows);
}

async function slowStop(page: Page): Promise<void> {
  await page.addInitScript(() => {
    window.__NSB_SLOW_STOP__ = 600;
  });
}

/** After the click no live button shows again until it has stopped. */
async function neverLiveAgain(read: () => Promise<string[]>, end: string): Promise<void> {
  await expect.poll(async () => (await read()).at(-1)).toBe(end);
  const seen = await read();
  const asked = seen.findIndex((s) => s.startsWith("Stopping"));
  expect(asked, seen.join(" | ")).toBeGreaterThan(0);
  expect(seen.slice(asked), seen.join(" | ")).toEqual(["Stopping: ", end]);
}

test("kill_from_the_row_shows_stopping_until_it_stopped", async ({ page }) => {
  await slowStop(page);
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  const row = view.locator(`tr[data-name="${NAME}"]`);
  const seen = await record(page);
  await view.getByRole("button", { name: `Kill ${NAME}` }).click();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Kill" }).click();
  await expect(row.locator(".st")).toHaveText("Stopping");
  await expect(row.locator(".st nsb-progress")).toHaveCount(1);
  await expect(row.locator(".rowact button")).toHaveCount(0);
  // The drawer shows the same, every action off with the reason.
  const drawer = view.locator("nsb-sandbox-drawer");
  await row.click();
  await expect(drawer.locator(".stl")).toHaveText("Stopping");
  await expect(drawer.getByRole("button", { name: "Open terminal" })).toBeDisabled();
  await expect(drawer.locator(".acts nsb-button.primary")).toHaveAttribute("title", `${NAME} is stopping`);
  // The Kill button is gone: its row has the focus once the dialog closed.
  await expect(row).toBeFocused();
  await expect(row.locator(".st")).toHaveText("exited 137");
  await expect(row.getByRole("button", { name: `Restart ${NAME}` })).toBeEnabled();
  await neverLiveAgain(seen, "exited 137: restart remove");
  await expect(page.locator("nsb-statusbar")).toContainText("3 running");
});

// On a busy page the dialog's leave takes longer than the row's new state.
test("the_row_has_the_focus_after_a_kill_also_when_the_dialog_goes_late", async ({ page }) => {
  await slowStop(page);
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  const row = view.locator(`tr[data-name="${NAME}"]`);
  await view.getByRole("button", { name: `Kill ${NAME}` }).click();
  const dialog = view.locator("nsb-dialog.confirm");
  await expect(dialog.locator("dialog")).toHaveJSProperty("open", true);
  await dialog.evaluate((el) => Object.defineProperty(el, "leaveMs", { value: 1000 }));
  await dialog.getByRole("button", { name: "Kill" }).click();
  await expect(row.locator(".rowact button")).toHaveCount(0);
  await expect(dialog.locator("dialog")).toHaveJSProperty("open", false);
  await expect(row).toBeFocused();
});

test("stop_from_the_drawer_shows_stopping_until_it_stopped", async ({ page }) => {
  await slowStop(page);
  await openScreen(page, "sb", "overview");
  const view = page.locator("nsb-sandboxes");
  const drawer = view.locator("nsb-sandbox-drawer");
  const seen = await record(page);
  await drawer.getByRole("button", { name: `Stop ${NAME}` }).focus();
  await page.keyboard.press("Enter");
  await expect(drawer.locator(".stl")).toHaveText("Stopping");
  await expect(drawer.getByRole("button", { name: `Stopping ${NAME}` })).toBeDisabled();
  await expect(drawer.getByRole("button", { name: `${NAME} is stopping` })).toHaveCount(2); // Restart and •••
  // Its button is off now: the header's Close has the focus, not the page's body.
  await expect(drawer.locator("nsb-icon-button.x")).toBeFocused();
  await expect(drawer.locator(".stl")).toContainText("Stopped");
  await expect(drawer.getByRole("button", { name: "Start" })).toBeEnabled();
  await neverLiveAgain(seen, "exited 0: restart remove");
});

test("kill_from_a_pane_shows_in_the_table_too", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_STOP__ = 1200;
  });
  await openScreen(page, "ws");
  const pane = page.locator('nsb-workspace nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".xterm")).toBeVisible();
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await pane.getByRole("menuitem", { name: "Kill" }).click();
  await page.locator("nsb-dialog.confirm").getByRole("button", { name: /^Kill/ }).click();
  await expect(pane.locator(".loading .head")).toHaveText("Stopping claude");
  await page.locator("nsb-rail").getByRole("button", { name: "Sandboxes" }).click();
  const row = page.locator(`nsb-sandboxes tr[data-name="${NAME}"]`);
  await expect(row.locator(".st")).toHaveText("Stopping");
  await expect(row.locator(".rowact button")).toHaveCount(0);
  await expect(row.locator(".st")).toHaveText("exited 137", { timeout: 10_000 });
  await expect(row.getByRole("button", { name: `Delete ${NAME}` })).toBeEnabled();
});

test("a_stop_that_takes_too_long_offers_kill_again", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_OVERDUE__ = 400;
  });
  await openScreen(page, "sb", "overview");
  const view = page.locator("nsb-sandboxes");
  const row = view.locator(`tr[data-name="${NAME}"]`);
  const drawer = view.locator("nsb-sandbox-drawer");
  await drawer.getByRole("button", { name: `Stop ${NAME}` }).click();
  await expect(row.locator(".rowact button")).toHaveCount(0);
  await expect(drawer.locator(".stl")).toHaveText("Stopping·taking longer than usual");
  await expect(row.locator(".st")).toHaveText("Stopping");
  await expect(row.locator(".rowact button")).toHaveCount(1);
  // The panel lies over the page: close it to go on there.
  await drawer.getByRole("button", { name: "Close" }).click();
  await row.getByRole("button", { name: `Kill ${NAME}` }).click();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Kill" }).click();
  await expect(row.locator(".rowact button")).toHaveCount(0);
  await expect(row.locator(".st")).toHaveText("exited 137");
});

test("pause_then_resume_from_the_row_and_the_pane", async ({ page }) => {
  await openScreen(page, "ws");
  const pane = page.locator('nsb-workspace nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".xterm")).toBeVisible();
  await page.locator("nsb-rail").getByRole("button", { name: "Sandboxes" }).click();
  const view = page.locator("nsb-sandboxes");
  const row = view.locator(`tr[data-name="${NAME}"]`);
  await row.getByRole("button", { name: `Pause ${NAME}` }).focus();
  await page.keyboard.press("Enter");
  await expect(row.getByRole("button", { name: `Pausing ${NAME}` })).toBeDisabled();
  await expect(row.locator(".st")).toHaveText("paused");
  await expect(row.locator(".rowact button")).toHaveCount(2);
  await expect(row).toBeFocused();
  await row.getByRole("button", { name: `Resume ${NAME}` }).click();
  await expect(row.locator(".st")).toHaveText("running");
  await expect(row.getByRole("button", { name: `Pause ${NAME}` })).toBeEnabled();

  // Paused again: the Files tab waits, and the pane says so and resumes.
  await row.getByRole("button", { name: `Pause ${NAME}` }).click();
  await expect(row.locator(".st")).toHaveText("paused");
  await row.click();
  const drawer = view.locator("nsb-sandbox-drawer");
  await expect(drawer.getByRole("button", { name: "Resume" })).toBeEnabled();
  await drawer.getByRole("tab", { name: "Files" }).click();
  await expect(drawer.locator("nsb-drawer-files .blocked")).toHaveText(`${NAME} is paused. Resume it first.`);
  // The panel lies over the page: close it to go on there.
  await drawer.getByRole("button", { name: "Close" }).click();
  await page.locator("nsb-rail").getByRole("button", { name: "Workspace" }).click();
  await expect(pane.locator(".ph .chip.state")).toHaveText("Paused");
  await expect(pane.locator(".paused .head")).toBeVisible();
  await pane.getByRole("button", { name: "Resume" }).click();
  await expect(pane.locator(".paused")).toHaveCount(0);
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  const states = await page.evaluate(() => window.__NSB_ROW_STATES__ ?? []);
  expect(states.map((s) => s.split(":")[1])).toEqual(["pausing", "paused", "resuming", "running", "pausing", "paused", "resuming", "running"]);
});

test("a_stopping_row_cannot_be_ticked_for_delete", async ({ page }) => {
  await slowStop(page);
  await openScreen(page, "sb", "overview");
  const view = page.locator("nsb-sandboxes");
  await view.locator("nsb-sandbox-drawer").getByRole("button", { name: `Stop ${NAME}` }).click();
  await expect(view.locator(`tr[data-name="${NAME}"] .st`)).toHaveText("Stopping");
  await expect(view.locator(`tr[data-name="${NAME}"] nsb-checkbox`)).toHaveAttribute("title", `${NAME} is stopping`);
  // The panel lies over the page: close it to go on there.
  await view.locator("nsb-sandbox-drawer").getByRole("button", { name: "Close" }).click();
  // Neither by its box, nor by Space on the row, nor by selecting all.
  await view.locator(`tr[data-name="${NAME}"]`).press(" ");
  await view.locator("thead nsb-checkbox").click();
  await expect(view.locator(".selbar .n")).toHaveText("5 selected");
});

// Keyboard focus: a button that stays keeps it (it is not handed to whatever
// button takes its place), one that goes leaves it to its row.
test("focus_stays_on_the_action_or_goes_to_its_row", async ({ page }) => {
  await openScreen(page, "sb");
  const row = page.locator(`nsb-sandboxes tr[data-name="${NAME}"]`);
  const set = (state: string) =>
    page.locator("nsb-shell").evaluate(
      (el, o) => {
        const shell = el as HTMLElement & { sandboxes: { name: string }[] };
        shell.sandboxes = shell.sandboxes.map((r) => (r.name === o.name ? { ...r, state: o.state } : r));
      },
      { name: NAME, state }
    );
  const kill = row.getByRole("button", { name: `Kill ${NAME}` });
  await kill.focus();
  await set("paused");
  await expect(row.getByRole("button", { name: `Resume ${NAME}` })).toBeVisible();
  await expect(kill).toBeFocused();
  await set("stopping");
  await expect(row).toBeFocused();
});

// Quit and opened again during a stop: the core reads that it was asked for
// (desktop-stop-requested) and the row goes on saying Stopping.
test("a_relaunch_during_a_stop_goes_on_showing_it", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_STOPPING_AT_LAUNCH__ = 2_500;
  });
  await openScreen(page, "sb");
  const row = page.locator(`nsb-sandboxes tr[data-name="${NAME}"]`);
  const seen = await record(page);
  await expect(row.locator(".st")).toHaveText("Stopping");
  await expect(row.locator(".rowact button")).toHaveCount(0);
  await expect(row.locator(".st")).toHaveText("exited 0");
  await expect.poll(async () => (await seen()).at(-1)).toBe("exited 0: restart remove");
  expect((await seen()).filter((s) => s.startsWith("running"))).toEqual([]);
});

// A Remove: Stopping, Deleting, gone. The row after it takes the focus.
test("remove_ends_with_the_row_gone_and_focus_on_the_next", async ({ page }) => {
  await openScreen(page, "sb");
  const view = page.locator("nsb-sandboxes");
  await view.evaluate((el: HTMLElementTagNameMap["nsb-sandboxes"]) => (el.selected = null));
  const seen = await record(page);
  await view.getByRole("button", { name: "Delete opencode-91aa4e" }).click();
  await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete" }).click();
  await expect(view.locator('tr[data-name="opencode-91aa4e"]')).toHaveCount(0);
  await expect(view.locator('tr[data-name="pg-test"]')).toBeFocused();
  const states = await page.evaluate(() => window.__NSB_ROW_STATES__ ?? []);
  expect(states).toEqual(["opencode-91aa4e:removing"]);
  await seen();
});
