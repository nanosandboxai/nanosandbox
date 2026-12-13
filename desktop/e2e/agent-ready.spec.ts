// A pane keeps its start-up view over the terminal until the agent it
// started is ready (desktop/src/agent-ready.ts): the last step "Starting
// <agent>" shows the agent's latest line, then the terminal shows once the
// agent enters its full-screen UI. The stub's agent prints its banner at
// once and its UI after __NSB_SLOW_AGENT__ ms.
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

const SLOW_MS = 2000;

async function slowAgent(page: Page, stopped = false): Promise<void> {
  await page.addInitScript(
    ([ms, stoppedPane]) => {
      window.__NSB_SLOW_AGENT__ = ms;
      if (stoppedPane) window.__NSB_STOPPED_PANE__ = true;
    },
    [SLOW_MS, stopped] as const
  );
}

const bufferText = (pane: Locator) => pane.locator("nsb-terminal").evaluate((el) => (el as unknown as { bufferText(): string }).bufferText());

/** The pane shows "Starting <label>" with the agent's banner, then its terminal with the agent's UI. */
async function waitsForTheAgent(pane: Locator, label: string): Promise<void> {
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step).toContainText(`Starting ${label}`, { timeout: 10_000 });
  await expect(step.locator(".det")).toContainText("Starting background server...");
  await expect(pane.locator(".loading").getByRole("button", { name: "Show terminal" })).toBeVisible();
  // The session is attached meanwhile: the banner is already in the terminal.
  await expect.poll(() => bufferText(pane)).toContain("Starting background server...");
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  await expect.poll(() => bufferText(pane)).toContain(`${label}: agent ready`);
}

test("create_shows_starting_the_agent_until_its_ui_is_up", async ({ page }) => {
  await slowAgent(page);
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  // The create's steps stay above it, done.
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step).toBeVisible({ timeout: 10_000 });
  await expect(pane.locator(".loading .st").filter({ hasText: "Attaching terminal" })).toHaveClass(/done/);
  // The create's steps keep their times, though pty_open dropped the list (reset_for_open).
  await expect(pane.locator(".loading .st").filter({ hasText: "Guest boot" }).locator(".t")).toHaveText(/\d+\.\d s/);
  await waitsForTheAgent(pane, "Codex");
});

test("restart_shows_starting_the_agent_until_its_ui_is_up", async ({ page }) => {
  await slowAgent(page);
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const pane = ws.locator('nsb-pane[aria-label^="claude"]');
  // The restored pane's agent starts first.
  await waitsForTheAgent(pane, "Claude Code");
  await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
  await page.getByRole("menuitem", { name: "Restart" }).click();
  await expect(pane.locator(".ph .chip.state")).toHaveText("Restarting");
  await waitsForTheAgent(pane, "Claude Code");
});

test("start_shows_starting_the_agent_and_show_terminal_reveals_it", async ({ page }) => {
  await slowAgent(page, true);
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "ws-grid");
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  const view = pane.locator(".loading.centred");
  await view.getByRole("button", { name: "Start" }).click();
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step).toContainText("Starting Codex", { timeout: 10_000 });
  await expect(step.locator(".det")).toContainText("Starting background server...");
  // Show terminal: the terminal at once, the agent still starting.
  await pane.locator(".loading").getByRole("button", { name: "Show terminal" }).click();
  await expect(pane.locator(".loading")).toHaveCount(0);
  expect(await bufferText(pane)).toContain("Starting background server...");
  await expect.poll(() => bufferText(pane), { timeout: 10_000 }).toContain("Codex: agent ready");
});
