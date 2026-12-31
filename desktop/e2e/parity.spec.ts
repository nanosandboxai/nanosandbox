// Parity captures for desktop/design/parity that show the title bar
// (NSB_PARITY=1 npx playwright test e2e/parity.spec.ts), including the
// toolbar's two states next to Variant A of toolbar-variants.html. The
// Settings sections are captured by e2e/settings.spec.ts.
import { expect, test, type Page } from "@playwright/test";
import { forceWindows, openScreen } from "./support/app";
import type { StubScreen } from "./support/ipc-stub";

/** Screenshot sketch screen `id` as the README describes: nav/note hidden, no frame; `section` picks a Settings section. */
async function sketch(page: Page, id: string, file: string, section?: string): Promise<void> {
  await page.addInitScript((s: string) => window.localStorage.setItem("nsb-sketch", s), id);
  await page.goto("/design/sketches/index.html");
  await page.addStyleTag({
    content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}.win{border:0!important;border-radius:0!important;box-shadow:none!important}"
  });
  if (section) await page.locator(`.screen.on .setA nav a[data-sec="${section}"]`).click();
  await page.waitForTimeout(600);
  await page.locator(".screen.on .win").screenshot({ path: `design/parity/${file}` });
}

/** The states the core would send for these sandboxes. */
async function setStates(page: Page, states: Record<string, string>, overdue = false): Promise<void> {
  await page.locator("nsb-shell").evaluate(
    (el, o) => {
      const shell = el as HTMLElement & { sandboxes: { name: string }[] };
      shell.sandboxes = shell.sandboxes.map((r) => (o.states[r.name] ? { ...r, state: o.states[r.name], overdue: o.overdue } : r));
    },
    { states, overdue }
  );
}

/** Variant A's window `n` (0: default, 1: hover on the controls + project menu open), frame removed. */
async function toolbarSketch(page: Page, n: number, file: string): Promise<void> {
  await page.goto("/design/sketches/toolbar-variants.html");
  await page.addStyleTag({
    content: ".sk-nav,.sk-note,.cap{display:none!important}.stage{padding:0!important}.win{border:0!important;border-radius:0!important;box-shadow:none!important}"
  });
  await page.waitForTimeout(600);
  await page.locator("#A .win").nth(n).screenshot({ path: `design/parity/${file}` });
}

/** panel-variants.html variant C: its window, frame removed (`panel-sketch.png`). */
async function panelSketch(page: Page, file: string): Promise<void> {
  await page.setViewportSize({ width: 1180, height: 640 });
  await page.goto("/design/sketches/panel-variants.html");
  await page.locator('#nav button[data-v="C"]').click();
  await page.addStyleTag({
    content: ".sk-nav,.sk-note{display:none!important}.stage{padding:0!important}.win{border:0!important;border-radius:0!important;box-shadow:none!important}"
  });
  await page.waitForTimeout(600);
  await page.locator("#C .win").screenshot({ path: `design/parity/${file}` });
}

/** The app's sandbox panel at 1180 × 640 (the sketch window), client.rs open beside it from the Changes screen. */
async function panelApp(page: Page, file: string, width?: number): Promise<void> {
  await page.setViewportSize({ width: 1180, height: 640 });
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  if (width !== undefined) {
    const split = page.getByRole("separator", { name: "Resize the sandbox panel" });
    await split.focus();
    await page.keyboard.press(width <= 260 ? "Home" : "End");
  }
  // A repository's file opens from its Changes screen (the panel lists no repository files).
  await drawer.locator(".brow .bmain").click();
  await drawer.locator("nsb-branch-changes button.file", { hasText: "client.rs" }).click();
  await page.locator("nsb-workspace nsb-editor-view .cm-content").first().waitFor();
  await page.waitForTimeout(1200);
  await page.locator("nsb-workspace .ws").screenshot({ path: `design/parity/${file}` });
}

/** The light theme, as Settings sets it: the terminals repaint too. */
async function lightTheme(page: Page): Promise<void> {
  await page.evaluate(() => {
    document.documentElement.dataset.theme = "light";
    window.dispatchEvent(new CustomEvent("nsb-theme", { detail: "light" }));
  });
}

test.describe("parity", () => {
  test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");

  test("parity_startup_sketch", async ({ page }) => {
    await page.setViewportSize({ width: 1240, height: 900 });
    await sketch(page, "start-first", "startup-first-sketch.png");
    await sketch(page, "start-update", "startup-update-sketch.png");
    await sketch(page, "start-fail", "startup-fail-sketch.png");
  });

  test("parity_update_sketch", async ({ page }) => {
    await page.setViewportSize({ width: 1240, height: 900 });
    await sketch(page, "upd", "update-ready-sketch.png");
    await sketch(page, "upd-deb", "update-deb-sketch.png");
  });

  test("parity_update_app", async ({ page }) => {
    // As sketch 7d: About → Updates with 0.4.1 ready and its notification.
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => {
      window.__NSB_UPDATE__ = "ready";
      window.localStorage.setItem("nsb.settings.section", "about");
    });
    await openScreen(page, "settings");
    await expect(page.locator("nsb-app-toaster")).toContainText("Nanosandbox 0.4.1 is ready");
    await page.waitForTimeout(600);
    await page.locator("nsb-shell").screenshot({ path: "design/parity/update-ready-app.png" });
  });

  test("parity_update_deb_app", async ({ page }) => {
    // As sketch 7e (light): a .deb install learns 0.4.1 is available.
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => {
      window.__NSB_UPDATE__ = "available";
      window.localStorage.setItem("nsb.settings.section", "about");
    });
    await openScreen(page, "settings");
    const card = page.locator("nsb-settings-about").getByRole("region", { name: "Updates" });
    await expect(card.locator(".cmd")).toBeVisible();
    await lightTheme(page);
    // The sketch draws no toast here: dismiss it.
    await page.locator("nsb-app-toaster nsb-toast").first().evaluate((t) => t.remove());
    await page.waitForTimeout(600);
    await page.locator("nsb-shell").screenshot({ path: "design/parity/update-deb-app.png" });
  });

  test("parity_startup_first_app", async ({ page }) => {
    // As sketch 6b: the stub holds the install at 40 MB of 92 MB.
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => {
      window.__NSB_STARTUP__ = "first";
    });
    await openScreen(page, "first");
    const install = page.locator('nsb-shell nsb-startup nsb-step[data-step="install"]');
    await expect(install).toContainText("Copying files · 40 MB of 92 MB");
    await page.waitForTimeout(600);
    await page.locator("nsb-shell").screenshot({ path: "design/parity/startup-first-app.png" });
  });

  test("parity_startup_update_app", async ({ page }) => {
    // As sketch 6c (light): installed and checked, the runtime starting.
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => {
      window.__NSB_STARTUP__ = "update";
    });
    await openScreen(page, "first");
    const start = page.locator('nsb-shell nsb-startup nsb-step[data-step="start"]');
    await expect(start).toHaveAttribute("status", "running");
    await lightTheme(page);
    await page.waitForTimeout(600);
    await page.locator("nsb-shell").screenshot({ path: "design/parity/startup-update-app.png" });
  });

  test("parity_startup_fail_app", async ({ page }) => {
    // As sketch 6d: step 1 failed (no access to /dev/kvm), Show details open.
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => {
      window.__NSB_STARTUP__ = "fail";
    });
    await openScreen(page, "first");
    const screen = page.locator("nsb-shell nsb-startup");
    await screen.getByRole("button", { name: "Show details" }).click();
    await page.waitForTimeout(600);
    await page.locator("nsb-shell").screenshot({ path: "design/parity/startup-fail-app.png" });
  });

  test("parity_panel_sketch", async ({ page }) => {
    await panelSketch(page, "panel-sketch.png");
  });

  test("parity_panel_app", async ({ page }) => {
    await panelApp(page, "panel-app.png");
  });

  test("parity_panel_narrow_app", async ({ page }) => {
    await panelApp(page, "panel-narrow-app.png", 260);
  });

  test("parity_panel_env_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 640 });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator(".bar").getByRole("button", { name: /^Env/ }).click();
    // As sketch 1d: a pick saved (pending), the other OPENAI_API_KEY replaced.
    const picker = drawer.locator("nsb-entry-picker");
    await picker.getByRole("checkbox", { name: /^Use personal-openai / }).click();
    await picker.getByRole("checkbox", { name: /^Use work-openai / }).click();
    await expect(drawer.locator("nsb-panel-env .pending")).toBeVisible();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-env-app.png" });
  });

  /** A panel section's Add button → its sheet (on Installed) → tick `name` → Add. */
  async function panelAdd(section: ReturnType<Page["locator"]>, button: string, sheetTag: string, name: string): Promise<void> {
    await section.getByRole("button", { name: button }).click();
    const sheet = section.locator(sheetTag);
    await sheet.getByRole("checkbox", { name: `Select ${name}`, exact: true }).click();
    await sheet.locator("nsb-button.add").click();
    await sheet.getByRole("dialog").waitFor({ state: "hidden" });
    // The pointer over a notification holds it.
    await section.page().mouse.move(300, 400);
    // Its "Picked …" notification would cover the changes bar: wait until it hides.
    await expect(section.page().locator("nsb-app-toaster nsb-toast")).toHaveCount(0, { timeout: 8000 });
  }

  // Sketch 3f: the panel's sections, only the sandbox's items with a remove
  // button each; two skills and one MCP server staged (release-notes
  // removed, sql-conventions and postgres added: the shared changes bar);
  // 3g: Apply on the running sandbox (one restart dialog over "Restart to
  // load changes").
  async function panelSkillsApp(page: Page, file: string, apply: boolean): Promise<void> {
    await page.setViewportSize({ width: 1180, height: 720 });
    // As the sketch, the sandbox also has sentry.
    await page.addInitScript(() => (window.__NSB_MCP_SANDBOX_PICKS__ = { picked: ["0000000000000d02"], excluded: [] }));
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    const section = drawer.locator("nsb-sandbox-skills");
    await section.getByRole("button", { name: "Remove release-notes from claude-a3f9c1", exact: true }).click();
    await panelAdd(section, "Add skills", "nsb-skill-add-sheet", "sql-conventions");
    await panelAdd(drawer.locator("nsb-sandbox-mcp"), "Add servers", "nsb-mcp-add-sheet", "postgres");
    if (apply) {
      await drawer.locator(".changes.unapplied").getByRole("button", { name: "Apply" }).click();
      await page.getByRole("dialog", { name: /^Restart claude-a3f9c1/ }).waitFor();
    }
    await page.waitForTimeout(1200);
    await page.screenshot({ path: `design/parity/${file}` });
  }

  test("parity_panel_skills_app", async ({ page }) => {
    await panelSkillsApp(page, "panel-skills-app.png", false);
  });

  // Sketch 3k: twelve conversations (the newest ten, Show all), the other
  // sections folded, Delete on "Fix the flaky upload test" asking first.
  test("parity_panel_sessions_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => (window.__NSB_MANY_SESSIONS__ = 12));
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    const sessions = drawer.locator("nsb-sandbox-sessions");
    await expect(sessions.locator(".it")).toHaveCount(10);
    for (const [sel, name] of [
      ["nsb-sandbox-skills", /^Skills/],
      ["nsb-sandbox-mcp", /^MCP servers/],
      ["section.files.chgs", /^Changes/]
    ] as const)
      await drawer.locator(`${sel} nsb-disclosure`).getByRole("button", { name }).first().click();
    await sessions.getByRole("button", { name: "Delete Fix the flaky upload test" }).click();
    await page.getByRole("alertdialog", { name: "Delete this conversation?" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-sessions-app.png" });
  });

  test("parity_panel_skills_restart_app", async ({ page }) => {
    await panelSkillsApp(page, "panel-skills-restart-app.png", true);
  });

  test("parity_ws_tabs_app", async ({ page }) => {
    await openScreen(page, "ws");
    await page.waitForTimeout(1200);
    await page.screenshot({ path: "design/parity/ws-tabs-app.png" });
  });

  test("parity_ws_tabs_sketch", async ({ page }) => {
    await sketch(page, "tabs", "ws-tabs-sketch.png");
  });

  // The app at the sketch window's size: 1180 × 300 (default), × 330 (menu).
  test("parity_toolbar_default_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 300 });
    await openScreen(page, "ws");
    await page.waitForTimeout(1200);
    await page.screenshot({ path: "design/parity/toolbar-default-app.png" });
  });

  test("parity_toolbar_menu_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 330 });
    await openScreen(page, "ws");
    await page.waitForTimeout(1200);
    await page.locator("nsb-ws-bar .proj").click();
    await page.locator("nsb-window-controls").hover();
    await page.waitForTimeout(300);
    await page.screenshot({ path: "design/parity/toolbar-menu-app.png" });
  });

  test("parity_toolbar_sketches", async ({ page }) => {
    await toolbarSketch(page, 0, "toolbar-default-sketch.png");
    await toolbarSketch(page, 1, "toolbar-menu-sketch.png");
  });

  // Sketch 1g · Windows title bar: the 42 px bar with the caption buttons at its right end,
  // sketch (`#win-title`, its window's top strip) and app (platform forced to Windows).
  test("parity_win_title_app", async ({ page }) => {
    await forceWindows(page);
    await page.setViewportSize({ width: 1180, height: 300 });
    await openScreen(page, "ws");
    await page.waitForTimeout(1200);
    await page.screenshot({ path: "design/parity/win-title-app.png", clip: { x: 0, y: 0, width: 1180, height: 42 } });
  });

  test("parity_win_title_sketch", async ({ page }) => {
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "win-title"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({
      content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}.win{border:0!important;border-radius:0!important;box-shadow:none!important}"
    });
    await page.waitForTimeout(600);
    const win = page.locator(".screen.on .win");
    const box = (await win.boundingBox())!;
    await page.screenshot({ path: "design/parity/win-title-sketch.png", clip: { x: box.x, y: box.y, width: box.width, height: 42 } });
  });

  // The Workspace pane's start-up steps (goose, mid-pull), sketch and app.
  test("parity_pane_loading_sketch", async ({ page }) => {
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "ws"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({ content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}" });
    await page.waitForTimeout(600);
    await page.locator(".screen.on .pane.loading").screenshot({ path: "design/parity/pane-loading-sketch.png" });
  });

  test("parity_pane_loading_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws-grid");
    await page.waitForTimeout(1200);
    await page.locator('nsb-pane[aria-label^="goose"]').screenshot({ path: "design/parity/pane-loading-app.png" });
  });

  // The start-up states (sketch 1c): starting, starting with the log open,
  // a failed create, a stopped sandbox; the app draws each pane alone.
  test("parity_pane_states_sketch", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "ws-start"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({ content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}" });
    await page.waitForTimeout(600);
    await page.locator(".screen.on .grid").screenshot({ path: "design/parity/pane-states-sketch.png" });
  });

  test("parity_pane_log_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws-grid");
    const pane = page.locator('nsb-pane[aria-label^="goose"]');
    await pane.getByRole("button", { name: "Show log" }).click();
    await page.waitForTimeout(800);
    await pane.screenshot({ path: "design/parity/pane-log-app.png" });
  });

  // Sketch 1d: the agent the terminal started is not ready yet ("Starting Codex"
  // with its latest line, Show terminal), sketch and app (the pane only).
  test("parity_pane_agent_sketch", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "ws-agent"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({ content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}" });
    await page.waitForTimeout(600);
    await page.locator(".screen.on .pane.loading").screenshot({ path: "design/parity/pane-agent-sketch.png" });
  });

  test("parity_pane_agent_app", async ({ page }) => {
    await page.addInitScript(() => {
      window.__NSB_SLOW_AGENT__ = 60_000;
      window.__NSB_STOPPED_PANE__ = true;
    });
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws-grid");
    const pane = page.locator('nsb-pane[aria-label^="codex"]');
    await pane.getByRole("button", { name: "Start", exact: true }).click();
    await pane.locator('.st[data-step="agent-ready"]').waitFor({ timeout: 10_000 });
    await page.waitForTimeout(1500);
    await pane.screenshot({ path: "design/parity/pane-agent-app.png" });
  });

  // Sketch 1e: a stop and a restart under way (the core's steps), sketch and app.
  test("parity_pane_stopping_sketch", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "ws-stop"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({ content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}" });
    await page.waitForTimeout(600);
    await page.locator(".screen.on .grid").screenshot({ path: "design/parity/pane-stopping-sketch.png" });
  });

  test("parity_pane_stopping_app", async ({ page }) => {
    await page.addInitScript(() => {
      window.__NSB_SLOW_STOP__ = 60_000;
    });
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws");
    const ws = page.locator("nsb-workspace");
    const pane = ws.locator('nsb-pane[aria-label^="claude"]');
    await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
    await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^Stop / }).click();
    await ws.locator('nsb-dialog.confirm[heading="Stop claude-a3f9c1?"]').getByRole("button", { name: "Stop" }).click();
    await pane.locator(".loading .head").waitFor();
    await page.waitForTimeout(1200);
    await pane.screenshot({ path: "design/parity/pane-stopping-app.png" });
  });

  test("parity_pane_paused_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws");
    const ws = page.locator("nsb-workspace");
    const pane = ws.locator('nsb-pane[aria-label^="claude"]');
    await pane.locator(".xterm").waitFor();
    await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
    await setStates(page, { "claude-a3f9c1": "paused" });
    await pane.locator(".paused .head").waitFor();
    await page.waitForTimeout(600);
    await pane.screenshot({ path: "design/parity/pane-paused-app.png" });
  });

  test("parity_pane_stopped_app", async ({ page }) => {
    await page.addInitScript(() => {
      window.__NSB_STOPPED_PANE__ = true;
    });
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws-grid");
    const pane = page.locator('nsb-pane[aria-label^="codex"]');
    await pane.getByRole("button", { name: "Recreate" }).waitFor();
    await page.waitForTimeout(600);
    await pane.screenshot({ path: "design/parity/pane-stopped-app.png" });
  });

  // 1h: a sandbox that ended without a word (the computer restarted): the pane, and
  // the drawer's Last run card.
  test("parity_unseen_sketch", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "ws-unseen"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({ content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}" });
    await page.waitForTimeout(600);
    await page.locator(".screen.on .pane.loading").screenshot({ path: "design/parity/pane-unseen-sketch.png" });
  });

  test("parity_unseen_app", async ({ page }) => {
    await page.addInitScript(() => {
      window.__NSB_STOPPED_PANE__ = "unseen";
    });
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws-grid");
    const pane = page.locator('nsb-pane[aria-label^="codex"]');
    await pane.getByRole("button", { name: "Recreate" }).waitFor();
    await page.waitForTimeout(600);
    await pane.screenshot({ path: "design/parity/pane-unseen-app.png" });
  });

  test("parity_unseen_drawer_app", async ({ page }) => {
    await page.addInitScript(() => {
      window.__NSB_STOPPED_PANE__ = "unseen";
      window.sessionStorage.setItem("nsb-stub.sandboxes_drawer_width", "420");
    });
    await drawerOn(page, "opencode-91aa4e");
    await page.locator("nsb-sandbox-overview").getByRole("region", { name: "Last run" }).waitFor();
    await page.mouse.move(0, 0);
    await page.waitForTimeout(800);
    await page.locator("nsb-sandbox-drawer").screenshot({ path: "design/parity/sb-dr-unseen-app.png" });
  });

  // A pane's saved conversations (sketch 1f): the sheet over the Workspace.
  test("parity_conversations_sketch", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "ws-conv"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({ content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}" });
    await page.waitForTimeout(600);
    await page.locator(".screen.on .win").screenshot({ path: "design/parity/conversations-sketch.png" });
  });

  test("parity_conversations_app", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws-grid");
    const pane = page.locator('nsb-pane[aria-label^="claude"]').first();
    await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
    await pane.getByRole("button", { name: "More", exact: true }).click();
    await pane.getByRole("menuitem", { name: "Conversations" }).click();
    await expect(pane.locator("nsb-conversations nsb-row")).toHaveCount(4);
    await page.waitForTimeout(400);
    await page.screenshot({ path: "design/parity/conversations-app.png" });
  });

  test("parity_settings_sketch", async ({ page }) => {
    await sketch(page, "set", "settings-sketch.png");
  });

  test("parity_settings_shortcuts_sketch", async ({ page }) => {
    await sketch(page, "set", "settings-shortcuts-sketch.png", "shortcuts");
  });

  test("parity_env_sketch", async ({ page }) => {
    await sketch(page, "env", "env-sketch.png");
  });

  // The other screens whose icons and labels the SVG-icon pass touched.
  const SKETCHES: [string, string][] = [
    ["ws", "ws-sketch.png"],
    ["sb", "sb-sketch.png"],
    ["vol", "vol-sketch.png"],
    ["vol", "img-sketch.png"],
    ["vol-new", "vol-new-sketch.png"],
    ["vol-versions", "vol-versions-sketch.png"],
    ["new-home", "new-home-sketch.png"],
    ["img-pull", "img-pull-sketch.png"],
    ["new", "new-sketch.png"],
    ["new-env", "new-env-sketch.png"],
    ["new-res", "new-res-sketch.png"],
    ["panel-env", "panel-env-sketch.png"],
    ["panel-skills", "panel-skills-sketch.png"],
    ["panel-skills-restart", "panel-skills-restart-sketch.png"],
    ["panel-sessions", "panel-sessions-sketch.png"],
    ["panel-nofolder", "panel-nofolder-sketch.png"],
    ["panel-nofolder-saved", "panel-nofolder-saved-sketch.png"],
    ["panel-nofolder-remove", "panel-nofolder-remove-sketch.png"],
    ["sb-remove-unsaved", "sb-remove-unsaved-sketch.png"],
    ["panel-repos", "panel-repos-sketch.png"],
    ["panel-folder-git", "panel-folder-git-sketch.png"],
    ["panel-file", "panel-file-sketch.png"],
    ["pal", "pal-sketch.png"],
    ["save-failed", "save-failed-sketch.png"],
    ["unsaved-work", "unsaved-work-sketch.png"],
    ["saved-work", "saved-work-sketch.png"],
    ["recreate-own-disk", "recreate-own-disk-sketch.png"],
    ["ends-with-run", "ends-with-run-sketch.png"],
    ["first", "first-sketch.png"]
  ];
  for (const [id, file] of SKETCHES) {
    test(`parity_sketch_${file}`, async ({ page }) => {
      await sketch(page, id, file);
    });
  }

  // Kill whose project work can't be saved (2c⁗).
  test("parity_save_failed_app", async ({ page }) => {
    await openScreen(page, "ws");
    await page.evaluate(() => (window.__NSB_UNSAVED__ = "web: the clone was kept at ~/.nanosandbox/clones/5f1c/a3f9c1e0 because the project repo cannot be opened. Its pane and its clone were kept. Kill it again to try once more, or close the pane and keep the clone."));
    const ws = page.locator("nsb-workspace");
    await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
    await page.getByRole("menuitem", { name: "Kill" }).click();
    await ws.locator("nsb-dialog.confirm").getByRole("button", { name: "Kill" }).click();
    await page.getByRole("alertdialog", { name: "Close claude without saving its work?" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/save-failed-app.png" });
  });

  // Remove of a sandbox whose work is only on its disk (Windows, 2c⁗′).
  test("parity_unsaved_work_app", async ({ page }) => {
    await openScreen(page, "sb");
    await page.evaluate(() => (window.__NSB_DISK_ONLY__ = "opencode-91aa4e"));
    const view = page.locator("nsb-sandboxes");
    await view.getByRole("row", { name: /opencode-91aa4e/ }).waitFor();
    await view.evaluate((el: HTMLElementTagNameMap["nsb-sandboxes"]) => el.requestAction("opencode-91aa4e", "remove"));
    await page.getByRole("alertdialog", { name: "Delete opencode-91aa4e?" }).waitFor();
    await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete", exact: true }).click();
    const dialog = page.getByRole("alertdialog", { name: "opencode-91aa4e's work is only on its disk" });
    await dialog.waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/unsaved-work-app.png" });
    // Cancel keeps it.
    await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Cancel" }).click();
    await view.getByRole("row", { name: /opencode-91aa4e/ }).waitFor();
  });

  // The same sandbox when its last save was complete: Remove still asks (2c⁗″),
  // and Recreate says what the new one won't have (2c⁗‴).
  test("parity_saved_work_app", async ({ page }) => {
    await openScreen(page, "sb");
    const name = "opencode-91aa4e";
    await page.evaluate((n) => (window.__NSB_DISK_SAVED__ = n), name);
    const view = page.locator("nsb-sandboxes");
    await view.getByRole("row", { name: /opencode-91aa4e/ }).click();
    await page.getByRole("button", { name: /^More actions/ }).click();
    await page.getByRole("menuitem", { name: "Recreate" }).click();
    await page.getByRole("alertdialog", { name: `Recreate ${name}?` }).waitFor();
    const recreate = view.locator("nsb-dialog.confirm");
    await expect(recreate).toContainText("refs/nanosb/a1b2c3d4 (commit 0123456789ab)");
    await expect(recreate).toContainText("conversations and sign-ins stay");
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/recreate-own-disk-app.png" });
    await page.getByRole("button", { name: "Cancel" }).click();
    await view.evaluate((el: HTMLElementTagNameMap["nsb-sandboxes"], n) => el.requestAction(n, "remove"), name);
    await page.getByRole("alertdialog", { name: `Delete ${name}?` }).waitFor();
    await view.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete", exact: true }).click();
    await page.getByRole("alertdialog", { name: `Delete ${name} and its disk?` }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/saved-work-app.png" });
  });

  // Stop of a sandbox whose files end with its run (v0.3.0, 2c⁗⁗).
  test("parity_ends_with_run_app", async ({ page }) => {
    await page.addInitScript(() => (window.__NSB_ENDS__ = "web-preview"));
    await openScreen(page, "sb");
    const view = page.locator("nsb-sandboxes");
    await view.getByRole("row", { name: /web-preview/ }).waitFor();
    await view.evaluate((el: HTMLElementTagNameMap["nsb-sandboxes"]) => el.requestAction("web-preview", "stop"));
    await page.getByRole("alertdialog", { name: "Stop web-preview?" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/ends-with-run-app.png" });
  });

  // New sandbox with the Model suggestions open (the kit combobox; the
  // native datalist this replaced was narrow, unthemed and cut the names).
  test("parity_new_model_open_app", async ({ page }) => {
    await openScreen(page, "new");
    await page.waitForTimeout(1200);
    await page.getByRole("dialog", { name: "Launch an agent" }).getByRole("combobox", { name: "Model" }).click();
    await page.waitForTimeout(400);
    await page.screenshot({ path: "design/parity/new-model-open-app.png" });
  });

  // Sketch 3e: Resources (Standard, a 2 hour timeout), a
  // Goose alone with no key (Open Provider keys, Launch off).
  test("parity_new_res_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "first");
    await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
    const sheet = page.getByRole("dialog", { name: "Launch an agent" });
    await sheet.getByRole("radio", { name: /Goose/ }).click();
    await sheet.getByRole("radiogroup", { name: "Mode" }).getByRole("radio", { name: "Non-interactive" }).click();
    await sheet.getByRole("textbox", { name: "Task" }).fill("bump deps and run the tests");
    await sheet.getByRole("textbox", { name: "Name", exact: true }).fill("deps-bump");
    await sheet.getByRole("radio", { name: "Standard", exact: true }).click();
    await sheet.getByRole("radio", { name: "2 h", exact: true }).click();
    await page.locator("nsb-new-agent").evaluate((el) => {
      const resources = el.shadowRoot?.querySelector<HTMLElement>("section.grp.resources");
      const body = el.shadowRoot?.querySelector<HTMLElement>(".body");
      if (resources && body) body.scrollTop = resources.offsetTop - body.offsetTop;
    });
    await page.waitForTimeout(600);
    await page.screenshot({ path: "design/parity/new-res-app.png" });
  });

  // The volumes of the form, and an image of the user's own.
  test("parity_new_volumes_and_custom_image_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 900 });
    await openScreen(page, "ws-grid");
    await page.locator("nsb-ws-bar").getByRole("button", { name: "New sandbox" }).first().click();
    const sheet = page.getByRole("dialog", { name: "Launch an agent" });
    await sheet.getByRole("combobox", { name: "Extra volume" }).click();
    await sheet.getByRole("option", { name: "scratch", exact: true }).click();
    await sheet.getByRole("radiogroup", { name: "Keep the files?" }).scrollIntoViewIfNeeded();
    await page.waitForTimeout(600);
    await page.screenshot({ path: "design/parity/new-volumes-app.png" });
    await sheet.getByRole("radio", { name: "Custom image" }).click();
    await sheet.getByRole("textbox", { name: "Image", exact: true }).fill("ghcr.io/myorg/my-agent:latest");
    await page.waitForTimeout(600);
    await page.screenshot({ path: "design/parity/new-custom-app.png" });
  });

  // The versions of a shared volume in use (5b′).
  test("parity_vol_versions_app", async ({ page }) => {
    await openScreen(page, "vol");
    await page.getByRole("button", { name: "More for nanosandbox" }).click();
    await page.getByRole("menuitem", { name: "Versions" }).click();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/vol-versions-app.png" });
  });

  // The project's home is in use (3e′): the pane of a start that wants an answer.
  test("parity_pane_home_app", async ({ page }) => {
    await openScreen(page, "ws-grid");
    await page.locator("nsb-rail").evaluate((el) =>
      el.dispatchEvent(new CustomEvent("nsb-new-agent", { detail: { project: "~/devdone-labs/nanosandbox", home_volume: "auto" }, bubbles: true, composed: true }))
    );
    await page.waitForTimeout(800);
    await page.evaluate(() => { window.__NSB_HOME__ = { by: "claude-a3f9c1" }; });
    await page.getByRole("button", { name: "Launch", exact: true }).click();
    await page.waitForTimeout(1200);
    await page.screenshot({ path: "design/parity/pane-home-app.png" });
  });

  // Sketch screen 5d: the app's one toaster over the Volumes page (a success,
  // a disk-full error with its action, "+1 more"). The notifications go in
  // through the app's own notify() / notifyError() (same module instances
  // as the page's, served by vite).
  test("parity_notify_sketch", async ({ page }) => {
    await sketch(page, "notify", "notify-sketch.png");
  });

  test("parity_notify_app", async ({ page }) => {
    await openScreen(page, "vol");
    await page.locator("nsb-volumes").getByRole("row", { name: /pg-data/ }).waitFor();
    await page.evaluate(async ([noticesUrl, errorsUrl]) => {
      const { notify }: typeof import("../src/notices") = await import(noticesUrl);
      const { notifyError }: typeof import("../src/errors") = await import(errorsUrl);
      notifyError("Could not remove scratch", { code: "Conflict", message: "invalid_state: volume 'scratch' is busy" });
      notify({ tone: "success", title: "Volume npm-cache created", detail: "Managed by Nanosandbox" });
      notifyError("Could not start claude-3cf3", {
        code: "Conflict",
        message: "invalid_state: host disk too full (785 MiB free, need at least 2048 MiB); free disk space"
      });
      notify({ tone: "success", title: "Volume pgdata created" });
    }, ["/src/notices.ts", "/src/errors.ts"]);
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/notify-app.png" });
  });

  // Images with a pull of the claude image running (the stalled stub pull)
  // and its dialog closed: the progress shows in that image's row.
  test("parity_app_img-app.png", async ({ page }) => {
    await openScreen(page, "img-pull");
    const dialog = page.locator("nsb-images nsb-dialog.pull");
    await dialog.getByRole("status").waitFor();
    await dialog.getByRole("button", { name: "Close" }).click();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/img-app.png" });
  });

  const APPS: [StubScreen, string][] = [
    ["ws-grid", "ws-app.png"],
    ["sb", "sb-app.png"],
    ["vol", "vol-app.png"],
    ["vol-new", "vol-new-app.png"],
    ["img-pull", "img-pull-app.png"],
    ["img-nocap", "img-nocap-app.png"],
    ["new", "new-app.png"],
    ["first", "first-app.png"],
    ["secrets", "secrets-app.png"],
    ["import", "import-app.png"]
  ];
  for (const [screen, file] of APPS) {
    test(`parity_app_${file}`, async ({ page }) => {
      await openScreen(page, screen, screen === "sb" ? "overview" : null);
      await page.waitForTimeout(1200);
      await page.screenshot({ path: `design/parity/${file}` });
    });
  }

  // The palette (sketch 4) with a command typed.
  test("parity_pal_app", async ({ page }) => {
    await openScreen(page, "pal");
    await page.waitForTimeout(1200);
    await page.screenshot({ path: "design/parity/pal-app.png" });
  });

  // Artifacts: the page (dark and light), Upload, and the panel's section.
  test("parity_artifacts_app", async ({ page }) => {
    await openScreen(page, "artifacts");
    await page.locator("nsb-artifacts").getByRole("row").nth(1).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/artifacts-app.png" });
    await lightTheme(page);
    await page.waitForTimeout(400);
    await page.screenshot({ path: "design/parity/artifacts-light-app.png" });
  });

  test("parity_panel_artifacts_app", async ({ page }) => {
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator("nsb-sandbox-artifacts").getByRole("button", { name: "Choose artifacts" }).waitFor();
    for (const name of [/^Sessions/, /^Skills/]) await drawer.getByRole("button", { name }).first().click();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-artifacts-app.png" });
  });

  // Secrets store (sketch 5f), Add secret (5g) and the delete-in-use confirm (5h).
  test("parity_secrets_sketch", async ({ page }) => {
    await sketch(page, "sec", "secrets-sketch.png");
  });

  test("parity_secrets_add_sketch", async ({ page }) => {
    await sketch(page, "sec-add", "secrets-add-sketch.png");
  });

  test("parity_secrets_delete_sketch", async ({ page }) => {
    await sketch(page, "sec-del", "secrets-delete-sketch.png");
  });

  test("parity_secrets_add_app", async ({ page }) => {
    await openScreen(page, "secrets");
    const view = page.locator("nsb-secrets");
    await view.getByRole("button", { name: "Edit work-openai" }).waitFor();
    await view.getByRole("button", { name: "Add secret" }).click();
    await view.getByLabel("Name", { exact: true }).fill("work-openai-2");
    await view.getByLabel("Variable", { exact: true }).fill("OPENAI_API_KEY");
    await view.getByLabel("Value", { exact: true }).fill("sk-12345678");
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/secrets-add-app.png" });
  });

  test("parity_secrets_delete_app", async ({ page }) => {
    await openScreen(page, "secrets");
    const view = page.locator("nsb-secrets");
    await view.getByRole("button", { name: "Delete GITHUB_TOKEN" }).click();
    await page.getByRole("alertdialog", { name: "Delete GITHUB_TOKEN?" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/secrets-delete-app.png" });
  });

  // Skills (sketch 5i), Add skills (5j), the editor (5k) and Catalogs (5l).
  for (const [id, file] of [
    ["sk", "skills-sketch.png"],
    ["sk-del", "skills-delete-sketch.png"],
    ["sk-add", "skills-add-sketch.png"],
    ["sk-edit", "skills-edit-sketch.png"],
    ["sk-cat", "skills-catalogs-sketch.png"]
  ] as const) {
    test(`parity_${file.replace(/\.png$/, "").replace(/-/g, "_")}`, async ({ page }) => {
      await sketch(page, id, file);
    });
  }

  // MCP servers (sketch 5m), Add servers (5n), the dialog (5o), Catalogs (5p) and the panel's folded sections (3h).
  for (const [id, file] of [
    ["mcp", "mcp-sketch.png"],
    ["mcp-add", "mcp-add-sketch.png"],
    ["mcp-edit", "mcp-edit-sketch.png"],
    ["mcp-cat", "mcp-catalogs-sketch.png"],
    ["panel-mcp", "panel-mcp-sketch.png"],
    ["panel-mcp-connecting", "panel-mcp-connecting-sketch.png"],
    ["panel-mcp-refresh", "panel-mcp-refresh-sketch.png"],
    ["mcp-del", "mcp-delete-sketch.png"]
  ] as const) {
    test(`parity_${file.replace(/\.png$/, "").replace(/-/g, "_")}`, async ({ page }) => {
      await sketch(page, id, file);
    });
  }

  test("parity_mcp_app", async ({ page }) => {
    // As sketch 5m: sentry Connecting with Cancel (in the Connection column), legacy-docs's check could not tell.
    await page.addInitScript(() => {
      window.__NSB_MCP_CHECK__ = { "legacy-docs": "unknown" };
      window.__NSB_MCP_AUTH__ = { sentry: "signing_in" };
    });
    await openScreen(page, "mcp");
    await page.locator("nsb-mcp").getByText("legacy-docs").waitFor();
    await page.locator("nsb-mcp").getByRole("button", { name: "Cancel connecting sentry" }).waitFor();
    await page.locator("nsb-mcp").getByRole("button", { name: "Check legacy-docs again" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/mcp-app.png" });
  });

  // As sketch 5o: Edit sentry, a server that signs in with OAuth in the app.
  test("parity_mcp_edit_app", async ({ page }) => {
    await openScreen(page, "mcp");
    const view = page.locator("nsb-mcp");
    await view.getByRole("button", { name: "Edit sentry" }).click();
    const dialog = view.locator("nsb-mcp-dialog.editor");
    await dialog.getByRole("dialog", { name: "Edit sentry" }).waitFor();
    await dialog.getByRole("button", { name: "Test connection" }).click();
    await dialog.locator(".result.ok").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/mcp-edit-app.png" });
  });

  // As sketch 5m′: Delete a server a sandbox uses.
  test("parity_mcp_delete_app", async ({ page }) => {
    await page.addInitScript(() => (window.__NSB_MCP_USAGE__ = { sentry: ["claude-a3f9c1"] }));
    await openScreen(page, "mcp");
    await page.locator("nsb-mcp").getByRole("button", { name: "Delete sentry" }).click();
    await page.getByRole("alertdialog", { name: "Delete sentry?" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/mcp-delete-app.png" });
  });

  test("parity_panel_mcp_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    // As sketch 3h, the agent is Codex (the SSE server shows its warning icon), the
    // sandbox has sentry and legacy-docs besides github and leaves out both default skills.
    await page.addInitScript(() => {
      window.__NSB_MCP_AGENT__ = "codex";
      window.__NSB_MCP_SANDBOX_PICKS__ = { picked: ["0000000000000d02", "0000000000000d04"], excluded: [] };
      window.__NSB_SKILL_SANDBOX_PICKS__ = { picked: [], excluded: ["0000000000000c01", "0000000000000c02"] };
      // As the sketch: a sandbox with no saved conversation yet (Sessions empty).
      window.__NSB_NO_SESSIONS__ = true;
    });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    // As sketch 3h: Skills open and empty, Changes folded, one MCP server staged.
    await drawer.locator("nsb-sandbox-skills .empty").waitFor();
    await drawer.locator("section.files.chgs nsb-disclosure").getByRole("button", { name: /^Changes/ }).click();
    await panelAdd(drawer.locator("nsb-sandbox-mcp"), "Add servers", "nsb-mcp-add-sheet", "postgres");
    await drawer.locator(".changes.unapplied").waitFor();
    // sentry's check came back: its row ends in Connect.
    await drawer.getByRole("button", { name: "Connect sentry" }).waitFor();
    // The warning's tooltip open, as the sketch draws it.
    await drawer.locator('nsb-sandbox-mcp .it[data-id="0000000000000d04"] .warn-i').hover();
    await page.getByRole("tooltip", { name: "Codex can't use SSE servers" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-mcp-app.png" });
  });

  // As sketch 3h′: the same panel after Connect on sentry, the browser not back yet.
  test("parity_panel_mcp_connecting_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => {
      window.__NSB_MCP_AGENT__ = "codex";
      window.__NSB_MCP_SANDBOX_PICKS__ = { picked: ["0000000000000d02", "0000000000000d04"], excluded: [] };
      window.__NSB_SKILL_SANDBOX_PICKS__ = { picked: [], excluded: ["0000000000000c01", "0000000000000c02"] };
      // As the sketch: a sandbox with no saved conversation yet (Sessions empty).
      window.__NSB_NO_SESSIONS__ = true;
      window.__NSB_MCP_SIGN_IN_WAITS__ = true;
    });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator("nsb-sandbox-skills .empty").waitFor();
    await drawer.locator("section.files.chgs nsb-disclosure").getByRole("button", { name: /^Changes/ }).click();
    await panelAdd(drawer.locator("nsb-sandbox-mcp"), "Add servers", "nsb-mcp-add-sheet", "postgres");
    await drawer.locator(".changes.unapplied").waitFor();
    await drawer.getByRole("button", { name: "Connect sentry" }).click();
    await drawer.getByRole("button", { name: "Cancel connecting sentry" }).waitFor();
    await page.mouse.move(0, 0);
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-mcp-connecting-app.png" });
  });

  // As sketch 3h″: the same panel, sentry's kept sign-in could not be refreshed.
  test("parity_panel_mcp_refresh_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await page.addInitScript(() => {
      window.__NSB_MCP_AGENT__ = "codex";
      window.__NSB_MCP_SANDBOX_PICKS__ = { picked: ["0000000000000d02", "0000000000000d04"], excluded: [] };
      window.__NSB_SKILL_SANDBOX_PICKS__ = { picked: [], excluded: ["0000000000000c01", "0000000000000c02"] };
      // As the sketch: a sandbox with no saved conversation yet (Sessions empty).
      window.__NSB_NO_SESSIONS__ = true;
      window.__NSB_MCP_AUTH__ = { sentry: "refresh_failed" };
    });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator("nsb-sandbox-skills .empty").waitFor();
    await drawer.locator("section.files.chgs nsb-disclosure").getByRole("button", { name: /^Changes/ }).click();
    await panelAdd(drawer.locator("nsb-sandbox-mcp"), "Add servers", "nsb-mcp-add-sheet", "postgres");
    await drawer.locator(".changes.unapplied").waitFor();
    await drawer.getByRole("button", { name: "Try refreshing sentry again" }).waitFor();
    await page.mouse.move(0, 0);
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-mcp-refresh-app.png" });
  });

  // The panel's Changes screen (sketch 3i) and Create PR (3j).
  for (const [id, file] of [
    ["panel-changes", "panel-changes-sketch.png"],
    ["panel-pr", "panel-pr-sketch.png"],
    ["panel-pr-folder", "panel-pr-folder-sketch.png"]
  ] as const) {
    test(`parity_${file.replace(/\.png$/, "").replace(/-/g, "_")}`, async ({ page }) => {
      await sketch(page, id, file);
    });
  }

  test("parity_panel_changes_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator(".brow .bmain").click();
    const screen = drawer.locator("nsb-branch-changes");
    await screen.locator(".sum").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-changes-app.png" });
  });

  test("parity_panel_pr_folder_app", async ({ page }) => {
    await page.addInitScript(() => (window.__NSB_PR_DOUBTS__ = true));
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator(".brow").getByRole("button", { name: "Create PR" }).click();
    await drawer.locator("nsb-pr-dialog .confirm").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-pr-folder-app.png" });
  });

  // A sandbox with no project (3l) and after Save (3m).
  for (const [file, saved] of [
    ["panel-nofolder-app.png", false],
    ["panel-nofolder-saved-app.png", true]
  ] as const) {
    test(`parity_${file.replace(/\.png$/, "").replace(/-/g, "_")}`, async ({ page }) => {
      await page.addInitScript(() => {
        window.__NSB_NO_PROJECT__ = true;
        ["panel.sessions", "panel.skills", "panel.mcp"].forEach((k) => localStorage.setItem(`nsb-disclosure:${k}`, "closed"));
      });
      await page.setViewportSize({ width: 1180, height: 720 });
      await openScreen(page, "ws");
      const bar = page.locator("nsb-ws-bar");
      await bar.locator(".proj").click();
      await bar.getByRole("menuitem", { name: /All projects/ }).click();
      await page.locator("nsb-ws-tabs").getByText("claude").first().click();
      const row = page.locator("nsb-ws-drawer .brow.onlyin");
      await row.waitFor();
      if (saved) {
        await row.getByRole("button", { name: "Save" }).click();
        await page.locator("nsb-app-toaster").getByText("Saved todo-app").waitFor();
      }
      await page.mouse.move(0, 0);
      await page.waitForTimeout(800);
      await page.screenshot({ path: `design/parity/${file}` });
    });
  }

  // Changes per repository (3o, 3p) and a repository file in the editor drawer (3q, now 3t), at 1180 px and narrow.
  for (const [file, width, flag, panel] of [
    ["panel-repos-app.png", 1180, "repos", 0],
    ["panel-folder-git-app.png", 1180, "folder-git", 0],
    ["panel-repos-narrow-app.png", 1180, "repos", 260],
    ["panel-repos-light-app.png", 1180, "repos", 0]
  ] as const) {
    test(`parity_${file.replace(/\.png$/, "").replace(/-/g, "_")}`, async ({ page }) => {
      if (flag === "repos") await page.addInitScript(() => (window.__NSB_REPOS__ = true));
      if (flag === "folder-git") await page.addInitScript(() => (window.__NSB_FOLDER_GIT__ = true));
      // As the sketch: Sessions, Skills and MCP servers folded.
      await page.addInitScript(() => ["panel.sessions", "panel.skills", "panel.mcp"].forEach((k) => localStorage.setItem(`nsb-disclosure:${k}`, "closed")));
      await page.setViewportSize({ width, height: 720 });
      await openScreen(page, "ws");
      await page.locator("nsb-workspace nsb-ws-drawer .brow").first().waitFor();
      if (panel) {
        const split = page.getByRole("separator", { name: "Resize the sandbox panel" });
        await split.focus();
        await page.keyboard.press("Home");
      }
      if (file.includes("light")) await lightTheme(page);
      await page.mouse.move(0, 0);
      await page.waitForTimeout(800);
      await page.screenshot({ path: `design/parity/${file}` });
    });
  }
  for (const [file, width] of [
    ["panel-file-app.png", 1180],
    ["panel-file-narrow-app.png", 640],
    ["panel-file-light-app.png", 1180]
  ] as const) {
    test(`parity_${file.replace(/\.png$/, "").replace(/-/g, "_")}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 720 });
      await openScreen(page, "ws");
      const drawer = page.locator("nsb-workspace nsb-ws-drawer");
      await drawer.locator(".brow .bmain").click();
      await drawer.locator("nsb-branch-changes button.file", { hasText: "client.rs" }).click();
      await page.locator("nsb-workspace nsb-editor-view .cm-content").first().waitFor();
      if (file.includes("light")) await lightTheme(page);
      await page.waitForTimeout(800);
      await page.screenshot({ path: `design/parity/${file}` });
    });
  }

  test("parity_panel_pr_app", async ({ page }) => {
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator(".brow .bmain").click();
    await drawer.locator("nsb-branch-changes").getByRole("button", { name: "Create PR" }).click();
    await drawer.locator("nsb-pr-dialog nsb-dialog").getByText("opens a pull request with gh").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/panel-pr-app.png" });
  });

  test("parity_skills_app", async ({ page }) => {
    await openScreen(page, "skills");
    await page.locator("nsb-skills nsb-chip.update").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/skills-app.png" });
  });

  // As sketch 5i′: Delete a skill two sandboxes use.
  test("parity_skills_delete_app", async ({ page }) => {
    await page.addInitScript(() => (window.__NSB_SKILL_USAGE__ = { "code-review": ["claude-a3f9c1", "codex-7be210"] }));
    await openScreen(page, "skills");
    await page.locator("nsb-skills").getByRole("button", { name: "Delete code-review" }).click();
    await page.getByRole("alertdialog", { name: "Delete code-review?" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/skills-delete-app.png" });
  });

  test("parity_skills_add_app", async ({ page }) => {
    await openScreen(page, "skills");
    const view = page.locator("nsb-skills");
    await view.getByRole("button", { name: "Add skills" }).click();
    const sheet = view.locator("nsb-skill-add-sheet");
    await sheet.locator('.item[data-key="catalog:acme/brainstorming"] nsb-checkbox').click();
    await sheet.locator('.item[data-key="catalog:public/docx"] nsb-checkbox').click();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/skills-add-app.png" });
  });

  test("parity_skills_edit_app", async ({ page }) => {
    await openScreen(page, "skills");
    const view = page.locator("nsb-skills");
    await view.getByRole("button", { name: "Edit code-review" }).click();
    await view.getByRole("dialog", { name: "Edit code-review" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/skills-edit-app.png" });
  });

  test("parity_skills_catalogs_app", async ({ page }) => {
    await openScreen(page, "skills");
    const view = page.locator("nsb-skills");
    await view.getByRole("button", { name: "Catalogs" }).click();
    await view.locator('nsb-skill-catalogs .item[data-id="public"]').waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/skills-catalogs-app.png" });
  });

  // The table's states (sketch 2a), with Restart pressed and held on one row.
  test("parity_sb_busy_sketch", async ({ page }) => {
    await sketch(page, "sb-busy", "sb-busy-sketch.png");
  });

  test("parity_sb_busy_app", async ({ page }) => {
    await openScreen(page, "sb");
    const view = page.locator("nsb-sandboxes");
    await view.getByRole("row", { name: /pg-test/ }).waitFor();
    await view.evaluate((el: HTMLElementTagNameMap["nsb-sandboxes"]) => (el.selected = null));
    await setStates(page, { "codex-7be210": "stopping", "web-preview": "paused", "pg-test": "pausing" });
    await page.evaluate(() => (window.__NSB_HOLD_ACTIONS__ = true));
    await view.getByRole("button", { name: "Restart opencode-91aa4e" }).click();
    await view.getByRole("button", { name: "Restarting opencode-91aa4e" }).waitFor();
    await page.mouse.move(0, 0);
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/sb-busy-app.png" });
  });

  // Bulk delete (sketch 2b): three rows ticked, the selection bar, the confirm.
  test("parity_sb_bulk_sketch", async ({ page }) => {
    await sketch(page, "sb-bulk", "sb-bulk-sketch.png");
  });

  test("parity_sb_bulk_app", async ({ page }) => {
    await openScreen(page, "sb");
    const view = page.locator("nsb-sandboxes");
    await view.getByRole("row", { name: /pg-test/ }).waitFor();
    await view.evaluate((el: HTMLElementTagNameMap["nsb-sandboxes"]) => {
      el.selected = null;
      el.picked = ["opencode-91aa4e", "web-preview", "pg-test"];
    });
    await view.getByRole("group", { name: "Selection" }).getByRole("button", { name: "Delete" }).click();
    await page.getByRole("alertdialog", { name: "Delete 3 sandboxes?" }).waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/sb-bulk-app.png" });
  });

  // The Sandboxes drawer (sketches 2c–2c‴).
  for (const id of ["sb-dr-stop", "sb-dr-run", "sb-dr-menu"]) {
    test(`parity_${id.replace(/-/g, "_")}_sketch`, async ({ page }) => {
      await sketch(page, id, `${id}-sketch.png`);
    });
  }

  test("parity_sb_dr_states_sketch", async ({ page }) => {
    await page.addInitScript(() => window.localStorage.setItem("nsb-sketch", "sb-dr-states"));
    await page.goto("/design/sketches/index.html");
    await page.addStyleTag({ content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}" });
    await page.waitForTimeout(600);
    await page.locator(".screen.on .drstrip").screenshot({ path: "design/parity/sb-dr-states-sketch.png" });
  });

  /** The Sandboxes screen with the drawer on `name` (default width 440). */
  async function drawerOn(page: Page, name: string): Promise<void> {
    // As the sketch: claude-a3f9c1 also uses sentry, which needs Connect (the MCP tab's dot).
    await page.addInitScript(() => (window.__NSB_MCP_SANDBOX_PICKS__ = { picked: ["0000000000000d02"], excluded: [] }));
    await openScreen(page, "sb");
    const view = page.locator("nsb-sandboxes");
    await view.getByRole("row", { name: /pg-test/ }).waitFor();
    await view.getByRole("row", { name: new RegExp(name) }).click();
    await page.locator("nsb-sandbox-drawer h3", { hasText: name }).waitFor();
  }

  // 2c: a stopped sandbox (opencode-91aa4e): Start, Last run, the file's log lines.
  test("parity_sb_dr_stop_app", async ({ page }) => {
    await drawerOn(page, "opencode-91aa4e");
    await page.locator("nsb-sandbox-overview").getByRole("region", { name: "Last run" }).waitFor();
    await page.mouse.move(0, 0);
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/sb-dr-stop-app.png" });
  });

  // 2c′: running, usage sparklines (a few metrics ticks), the splitter's grip hovered.
  test("parity_sb_dr_run_app", async ({ page }) => {
    await drawerOn(page, "claude-a3f9c1");
    await page.waitForTimeout(4000);
    const split = (await page.getByRole("separator", { name: "Resize details" }).boundingBox())!;
    await page.mouse.move(split.x + split.width / 2, split.y + split.height / 2);
    await page.waitForTimeout(600);
    await page.screenshot({ path: "design/parity/sb-dr-run-app.png" });
  });

  // 2c″: the ••• menu open (⌘. or a click).
  test("parity_sb_dr_menu_app", async ({ page }) => {
    await drawerOn(page, "claude-a3f9c1");
    await page.locator("nsb-sandbox-drawer").getByRole("button", { name: /^More actions/ }).click();
    await page.getByRole("menu", { name: "Actions for claude-a3f9c1" }).waitFor();
    await page.waitForTimeout(600);
    await page.screenshot({ path: "design/parity/sb-dr-menu-app.png" });
  });

  // 2c‴: two of the cells in the app at 420 px: Starting (goose-c41d08) and a long name.
  test("parity_sb_dr_states_app", async ({ page }) => {
    await page.addInitScript(() => window.sessionStorage.setItem("nsb-stub.sandboxes_drawer_width", "420"));
    await drawerOn(page, "goose-c41d08");
    await page.mouse.move(0, 0);
    await page.waitForTimeout(600);
    await page.locator("nsb-sandbox-drawer").screenshot({ path: "design/parity/sb-dr-starting-app.png" });
    // Stopping, past its grace: every action off but Kill.
    await setStates(page, { "codex-7be210": "stopping" }, true);
    await page.locator("nsb-sandboxes").evaluate((el) => ((el as HTMLElementTagNameMap["nsb-sandboxes"]).selected = "codex-7be210"));
    await page.locator("nsb-sandbox-drawer h3", { hasText: "codex-7be210" }).waitFor();
    await page.waitForTimeout(600);
    await page.locator("nsb-sandbox-drawer").screenshot({ path: "design/parity/sb-dr-stopping-app.png" });
    const long = "opencode-91aa4e-feature-branch";
    await page.locator("nsb-shell").evaluate((el, n) => {
      const shell = el as HTMLElement & { sandboxes: { name: string }[] };
      shell.sandboxes = shell.sandboxes.map((r) => (r.name === "claude-a3f9c1" ? { ...r, name: n } : r));
    }, long);
    await page.locator("nsb-sandboxes").evaluate((el, n) => ((el as HTMLElementTagNameMap["nsb-sandboxes"]).selected = n), long);
    await page.locator("nsb-sandbox-drawer h3", { hasText: long }).waitFor();
    await page.waitForTimeout(600);
    await page.locator("nsb-sandbox-drawer").screenshot({ path: "design/parity/sb-dr-long-app.png" });
  });

  // 2 · the drawer's Logs tab.
  test("parity_sb_logs_app", async ({ page }) => {
    await drawerOn(page, "claude-a3f9c1");
    await page.locator("nsb-sandbox-drawer").getByRole("tab", { name: "Logs" }).click();
    await page.locator("nsb-sandbox-drawer").getByRole("log").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/sb-logs-app.png" });
  });

  // Runtime banners and confirms (sketch 7b / 7c).
  test("parity_runtime_sketches", async ({ page }) => {
    await sketch(page, "rt-attn", "runtime-attention-sketch.png");
  });

  test("parity_runtime_old_sketch", async ({ page }) => {
    await sketch(page, "rt-old", "runtime-outdated-sketch.png");
  });

  test("parity_runtime_attention_app", async ({ page }) => {
    await openScreen(page, "sb");
    await page.evaluate(() => window.__NSB_RUNTIME__?.fail());
    const banner = page.locator("nsb-shell .banner");
    await banner.getByText("Details").click();
    await banner.getByRole("button", { name: "Repair installation" }).click();
    await page.locator("nsb-shell nsb-dialog.runtime-confirm").getByRole("dialog").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/runtime-attention-app.png" });
  });

  test("parity_runtime_outdated_app", async ({ page }) => {
    await openScreen(page, "sb");
    await page.locator("nsb-statusbar nsb-button.rt").waitFor();
    await page.evaluate(() => window.__NSB_RUNTIME__?.setRunning(3));
    await page.evaluate(() => window.__NSB_RUNTIME__?.setClients(1));
    await page.evaluate(() => window.__NSB_RUNTIME__?.outdated("0.2.9"));
    await page.locator("nsb-shell .banner.warn").getByRole("button", { name: "Restart runtime" }).click();
    await page.locator("nsb-shell nsb-dialog.runtime-confirm").getByRole("dialog").waitFor();
    await page.waitForTimeout(800);
    await page.screenshot({ path: "design/parity/runtime-outdated-app.png" });
  });

  // Outputs, Changes and the editor drawer (3r–3v): each sketch draws a dark
  // and a light window; the app is captured in both themes (3v: Preview
  // dark, Edit with an edit not saved light).
  const EDITOR_SCENES = ["panel-outputs", "panel-editor-output", "panel-editor-repo", "panel-editor-conflict", "panel-editor-md"];
  for (const id of EDITOR_SCENES) {
    test(`parity_${id.replace(/-/g, "_")}_sketch`, async ({ page }) => {
      await page.setViewportSize({ width: 1240, height: 900 });
      await page.addInitScript((s: string) => window.localStorage.setItem("nsb-sketch", s), id);
      await page.goto("/design/sketches/index.html");
      await page.addStyleTag({
        content: ".sk-nav,.sk-note{display:none!important}.sk-stage{padding:0!important}.win{border:0!important;border-radius:0!important;box-shadow:none!important;margin-top:0!important}"
      });
      await page.waitForTimeout(600);
      const wins = page.locator(".screen.on .win");
      await wins.nth(0).screenshot({ path: `design/parity/${id}-sketch.png` });
      await wins.nth(1).screenshot({ path: `design/parity/${id}-light-sketch.png` });
    });
  }
  /** The ws screen as 3r–3v draw it: Sessions, Skills and MCP servers folded. */
  async function editorScene(page: Page, id: string, theme: "dark" | "light"): Promise<void> {
    await page.addInitScript(() => ["panel.sessions", "panel.skills", "panel.mcp"].forEach((k) => localStorage.setItem(`nsb-disclosure:${k}`, "closed")));
    await page.setViewportSize({ width: 1180, height: 720 });
    await openScreen(page, "ws");
    const drawer = page.locator("nsb-workspace nsb-ws-drawer");
    await drawer.locator(".brow").first().waitFor();
    const view = page.locator("nsb-workspace nsb-editor-view");
    if (id === "panel-editor-output" || id === "panel-editor-conflict" || id === "panel-editor-md") {
      // report.md opens in Preview (3v); 3s and 3u show it in Edit.
      await drawer.getByRole("button", { name: /^report\.md/ }).click();
      await view.locator(".md h1").waitFor();
      if (id !== "panel-editor-md" || theme === "light") {
        await view.getByRole("radio", { name: "Edit" }).click();
        await view.locator(".cm-content").first().waitFor();
      }
    }
    if (id === "panel-editor-md" && theme === "light") {
      await view.locator(".cm-content").click();
      await page.keyboard.press("ControlOrMeta+End");
      await page.keyboard.type(" ");
    }
    if (id === "panel-editor-output") {
      // As the sketch: an edit not saved yet (the dot, Save as the primary button).
      await view.locator(".cm-content").click();
      await page.keyboard.press("ControlOrMeta+End");
      await page.keyboard.type(" ");
    }
    if (id === "panel-editor-repo") {
      await drawer.locator(".brow .bmain").click();
      await drawer.locator("nsb-branch-changes button.file", { hasText: "client.rs" }).click();
      await view.locator("nsb-commit-bar").getByRole("textbox", { name: "Commit message" }).fill("Add a retry to the supervisor connect");
    }
    if (id === "panel-editor-conflict") {
      await view.locator(".cm-content").click();
      await page.keyboard.press("ControlOrMeta+End");
      await page.keyboard.type("Mine.");
      await page.evaluate(() => window.__NSB_AGENT_WRITES__?.("report.md", "# Quarterly report\n\nRewritten by the agent.\n"));
      await view.locator(".edbn").waitFor();
      await page.keyboard.press("ControlOrMeta+s");
      await view.locator("nsb-dialog.conflict").getByRole("button", { name: "Overwrite" }).waitFor();
    }
  }
  for (const id of EDITOR_SCENES) {
    for (const theme of ["dark", "light"] as const) {
      const file = theme === "dark" ? `${id}-app.png` : `${id}-light-app.png`;
      test(`parity_${file.replace(/\.png$/, "").replace(/-/g, "_")}`, async ({ page }) => {
        await editorScene(page, id, theme);
        if (theme === "light") await lightTheme(page);
        await page.mouse.move(0, 0);
        await page.waitForTimeout(800);
        await page.screenshot({ path: `design/parity/${file}` });
      });
    }
  }
});
