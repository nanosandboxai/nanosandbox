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
  await view.getByRole("button", { name: "Start", exact: true }).click();
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step).toContainText("Starting Codex", { timeout: 10_000 });
  await expect(step.locator(".det")).toContainText("Starting background server...");
  // Show terminal: the terminal at once, the agent still starting.
  await pane.locator(".loading").getByRole("button", { name: "Show terminal" }).click();
  await expect(pane.locator(".loading")).toHaveCount(0);
  expect(await bufferText(pane)).toContain("Starting background server...");
  await expect.poll(() => bufferText(pane), { timeout: 10_000 }).toContain("Codex: agent ready");
});

// Codex's banner as it really is: one static "Starting background server..."
// line. A progress line never counts as ready by the quiet rules, so the
// view stays (well past 3 s) until the agent's UI is up.
test("a_static_progress_banner_keeps_the_view_until_the_ui_is_up", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_AGENT__ = 5000;
    window.__NSB_STATIC_BANNER__ = true;
  });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step.locator(".det")).toHaveText("Starting background server...", { timeout: 10_000 });
  await page.waitForTimeout(3500);
  await expect(step).toBeVisible();
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  await expect.poll(() => bufferText(pane)).toContain("Codex: agent ready");
});

// The core reports Connected before pty_open answers: the agent pane never
// shows its bare terminal in between (sampled every frame).
test("connected_before_the_open_answers_never_shows_a_bare_terminal", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_AGENT__ = 1500;
    window.__NSB_SLOW_OPEN_ANSWER__ = 800;
  });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await page.evaluate(() => {
    const w = window as unknown as { __bare: number; __connected: boolean };
    w.__bare = 0;
    w.__connected = false;
    const deep = (root: Document | ShadowRoot, sel: string): Element[] => {
      const out = [...root.querySelectorAll(sel)];
      for (const el of root.querySelectorAll("*")) if (el.shadowRoot) out.push(...deep(el.shadowRoot, sel));
      return out;
    };
    const sample = () => {
      const pane = deep(document, 'nsb-pane[aria-label^="codex"]')[0] as (Element & { pane?: { status: { kind: string } } }) | undefined;
      if (pane?.pane?.status.kind === "Connected") {
        w.__connected = true;
        const term = pane.shadowRoot?.querySelector("nsb-terminal") as unknown as { bufferText(): string } | null;
        const ready = term?.bufferText().includes("agent ready") ?? false;
        if (!pane.shadowRoot?.querySelector(".loading") && !ready) w.__bare++;
      }
      requestAnimationFrame(sample);
    };
    sample();
  });
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  await expect.poll(() => bufferText(pane), { timeout: 10_000 }).toContain("Codex: agent ready");
  await expect(pane.locator(".loading")).toHaveCount(0);
  const seen = await page.evaluate(() => {
    const w = window as unknown as { __bare: number; __connected: boolean };
    return { __bare: w.__bare, __connected: w.__connected };
  });
  expect(seen.__connected).toBe(true);
  expect(seen.__bare).toBe(0);
});

// Every open continues the agent's last conversation (resume.rs); the step
// says so. A new conversation is asked for once: the pane menu's New
// conversation, or New conversation in a stopped pane's Start menu.
const opens = (page: Page) => page.evaluate(() => window.__NSB_PTY_OPENS__ ?? []);

test("start_continues_the_last_conversation", async ({ page }) => {
  await slowAgent(page, true);
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "ws-grid");
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  await pane.locator(".loading.centred").getByRole("button", { name: "Start", exact: true }).click();
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step).toContainText("Starting Codex", { timeout: 10_000 });
  await expect(step.locator(".det")).toContainText("Continuing the last conversation");
  await expect(step.locator(".det")).toContainText("Starting background server...");
  expect((await opens(page)).filter((o) => o.paneId === 2).map((o) => o.resumed)).toEqual([true]);
});

test("start_new_conversation_opens_without_continuing", async ({ page }) => {
  await slowAgent(page, true);
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "ws-grid");
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  await pane.locator(".loading.centred").getByRole("button", { name: "More ways to start" }).click();
  await pane.getByRole("menuitem", { name: "New conversation" }).click();
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  await expect(step).toContainText("Starting Codex", { timeout: 10_000 });
  await expect(step.locator(".det")).toContainText("Starting background server...");
  await expect(step.locator(".det")).not.toContainText("Continuing the last conversation");
  expect((await opens(page)).filter((o) => o.paneId === 2).map((o) => o.resumed)).toEqual([false]);
});

test("new_conversation_reopens_the_agent_fresh_once", async ({ page }) => {
  await slowAgent(page);
  await openScreen(page, "ws");
  const pane = page.locator("nsb-workspace").locator('nsb-pane[aria-label^="claude"]');
  const step = pane.locator('.loading .st[data-step="agent-ready"]');
  // The restored pane continues its conversation.
  await expect(step.locator(".det")).toContainText("Continuing the last conversation", { timeout: 10_000 });
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await pane.getByRole("menuitem", { name: "New conversation" }).click();
  await expect(step).toContainText("Starting Claude Code", { timeout: 10_000 });
  await expect(step.locator(".det")).not.toContainText("Continuing the last conversation");
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  // Once: the next open (Reconnect) continues again.
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await pane.getByRole("menuitem", { name: "Reconnect" }).click();
  await expect(step.locator(".det")).toContainText("Continuing the last conversation", { timeout: 10_000 });
  expect((await opens(page)).filter((o) => o.paneId === 1).map((o) => o.resumed)).toEqual([true, false, true]);
});
