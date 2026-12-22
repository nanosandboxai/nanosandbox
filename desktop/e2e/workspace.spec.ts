import { expect, test, type Page } from "@playwright/test";
import { openScreen } from "./support/app";

/** The sandbox of the pane whose xterm has the keyboard focus, or null. */
function focusedPane(page: Page): Promise<string | null> {
  return page.evaluate(() => {
    let el: Element | null = document.activeElement;
    let pane: string | null = null;
    while (el) {
      if (el.tagName === "NSB-PANE") pane = (el as HTMLElement & { pane: { sandbox: string } | null }).pane?.sandbox ?? null;
      const inner: Element | null = el.shadowRoot?.activeElement ?? null;
      if (!inner) break;
      el = inner;
    }
    return el?.classList.contains("xterm-helper-textarea") ? pane : null;
  });
}

test("tabs_default_and_switch_to_grid", async ({ page }) => {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  // Tabs is the default: one tab per visible pane (web-preview is hidden), claude active.
  const strip = ws.getByRole("tablist", { name: "Panes" });
  await expect(strip.getByRole("tab")).toHaveText([/claude\s*a3f9c1/, /codex\s*7be210/, /goose\s*c41d08/, /opencode\s*91aa4e/]);
  await expect(strip.getByRole("tab", { selected: true })).toContainText("claude");
  await expect(ws.getByRole("button", { name: "Tabs", pressed: true })).toBeVisible();
  // One pane is shown, full size; the others stay mounted.
  const panes = ws.locator("nsb-pane");
  await expect(panes).toHaveCount(5);
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(1);

  // Clicking a tab shows its pane (and the drawer follows it).
  await strip.getByRole("tab", { name: /codex/ }).click();
  await expect(strip.getByRole("tab", { selected: true })).toContainText("codex");
  // The shown pane is codex's; in Tabs its header leaves the name to the tab.
  await expect(ws.locator("nsb-pane:visible")).toContainText("nanosb/7be210");
  await expect(ws.locator("nsb-pane:visible").locator(".ph .n")).toHaveCount(0);
  await expect(ws.locator("nsb-ws-drawer .summary")).toContainText("codex");
  await expect(ws.locator("nsb-ws-drawer .summary")).toContainText("7be210");

  // Ctrl+Tab goes to the next tab, Ctrl+Shift+Tab back — and the keyboard
  // lands in the shown tab's terminal, so typing (even "/") goes to its shell.
  await page.keyboard.press("Control+Tab");
  await expect(strip.getByRole("tab", { selected: true })).toContainText("goose");
  await expect.poll(() => focusedPane(page)).toBe("goose-c41d08");
  await page.keyboard.press("Control+Shift+Tab");
  await expect(strip.getByRole("tab", { selected: true })).toContainText("codex");
  await expect.poll(() => focusedPane(page)).toBe("codex-7be210");
  await page.keyboard.type("/ls");
  await expect(page.getByRole("dialog", { name: "Command palette" })).toHaveCount(0);

  // Grid: every visible pane tiles, no tab strip.
  await ws.getByRole("button", { name: "Grid", exact: true }).click();
  await expect(strip).toBeHidden();
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(4);
  await expect(ws.getByRole("button", { name: "Grid", pressed: true })).toBeVisible();

  // Tabs comes back to the tab strip.
  await ws.getByRole("button", { name: "Tabs", exact: true }).click();
  await expect(ws.getByRole("button", { name: "Tabs", pressed: true })).toBeVisible();
  await expect(strip).toBeVisible();
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(1);
});

test("grid_screen_tiles_the_panes", async ({ page }) => {
  await openScreen(page, "ws-grid");
  const ws = page.locator("nsb-workspace");
  await expect(ws.locator("nsb-pane:visible")).toHaveCount(4);
  await expect(ws.getByRole("tablist", { name: "Panes" })).toHaveCount(0);
});

test("panel_splitter_resizes_the_drawer_and_keeps_the_width", async ({ page }) => {
  await page.setViewportSize({ width: 1400, height: 860 });
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const drawer = ws.locator("nsb-ws-drawer");
  const split = ws.getByRole("separator", { name: "Resize the sandbox panel" });
  const width = async () => Math.round((await drawer.boundingBox())?.width ?? 0);
  const screen = ws.locator("nsb-pane:visible .xterm-screen");
  await expect(screen).toBeVisible();
  const termBefore = (await screen.boundingBox())?.width ?? 0;

  // Default 340 px, the splitter between the panes and the panel.
  await expect(split).toHaveAttribute("aria-valuenow", "340");
  await expect(split).toHaveAttribute("aria-valuemin", "260");
  await expect(split).toHaveAttribute("aria-valuemax", "560");
  expect(await width()).toBe(340);

  // Dragging left widens the panel; the terminal refits narrower and still renders.
  const box = await split.boundingBox();
  if (!box) throw new Error("no splitter box");
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + 4, y);
  await page.mouse.down();
  await page.mouse.move(box.x + 4 - 60, y, { steps: 4 });
  await page.mouse.move(box.x + 4 - 120, y, { steps: 4 });
  await page.mouse.up();
  await expect(split).toHaveAttribute("aria-valuenow", "460");
  expect(await width()).toBe(460);
  await expect.poll(async () => (await screen.boundingBox())?.width ?? 0).toBeLessThan(termBefore - 60);
  await expect(screen).toBeVisible();

  // Keyboard: ← widens (the panel is right of the line), → narrows, 16 px a step; End = max.
  await split.focus();
  await page.keyboard.press("ArrowLeft");
  await expect(split).toHaveAttribute("aria-valuenow", "476");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  await expect(split).toHaveAttribute("aria-valuenow", "444");
  await page.keyboard.press("End");
  await expect(split).toHaveAttribute("aria-valuenow", "560");
  await page.keyboard.press("Home");
  await expect(split).toHaveAttribute("aria-valuenow", "260");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("ArrowLeft");
  await expect(split).toHaveAttribute("aria-valuenow", "292");
  expect(await width()).toBe(292);

  // The width survives a reload (workspace.json), in Grid too.
  await page.reload();
  await expect(split).toHaveAttribute("aria-valuenow", "292");
  expect(await width()).toBe(292);
  await ws.getByRole("button", { name: "Grid", exact: true }).click();
  await expect(split).toBeVisible();
  expect(await width()).toBe(292);

  // Double-click resets to 340.
  await split.dblclick();
  await expect(split).toHaveAttribute("aria-valuenow", "340");
  expect(await width()).toBe(340);

  // Hiding the sandbox panel (the bar's panel icon) removes the splitter.
  await ws.getByRole("button", { name: "Sandbox panel", exact: true }).click();
  await expect(split).toHaveCount(0);
  await expect(drawer).toHaveCount(0);
});

// A narrow window caps the panel at half the Workspace: End reaches the cap
// but the saved width stays the wider one, so widening the window brings it
// back.
test("panel_splitter_keeps_the_saved_width_on_a_narrow_window", async ({ page }) => {
  await page.setViewportSize({ width: 1400, height: 860 });
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const split = ws.getByRole("separator", { name: "Resize the sandbox panel" });
  await split.focus();
  await page.keyboard.press("End");
  await expect(split).toHaveAttribute("aria-valuenow", "560");

  await page.setViewportSize({ width: 900, height: 860 });
  await expect.poll(async () => Number(await split.getAttribute("aria-valuemax"))).toBeLessThan(560);
  const max = Number(await split.getAttribute("aria-valuemax"));
  await split.focus();
  await page.keyboard.press("End");
  await expect(split).toHaveAttribute("aria-valuenow", String(max));
  expect(await page.evaluate(() => window.sessionStorage.getItem("nsb-stub.drawer_width"))).toBe("560");

  await page.setViewportSize({ width: 1400, height: 860 });
  await expect(split).toHaveAttribute("aria-valuenow", "560");

  // ... and after a reload.
  await page.reload();
  await expect(split).toHaveAttribute("aria-valuenow", "560");
});

// The sandbox panel (panel-variants.html C): the changed files with +/−
// counts; a click shows the file beside the panel (sketch 3q), a second
// click, Close or Esc closes it and the focus goes back to the row.
test("panel_opens_a_changed_file_beside_it", async ({ page }) => {
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  const row = drawer.getByRole("button", { name: /client\.rs/ });
  await expect(row).toContainText("+18 −2");
  const term = page.locator("nsb-workspace .col");
  const before = await term.boundingBox();
  await row.click();
  await expect(row).toHaveAttribute("aria-pressed", "true");
  const view = page.locator("nsb-workspace nsb-file-view");
  await expect(view.locator(".code")).toContainText("retry(3, || UnixStream::connect(&self.sock))");
  await expect(view.locator(".l.m").first()).toContainText("UnixStream::connect(&self.sock)");
  await expect(view.locator(".l.p").first().locator("i").nth(1)).toHaveText("41");
  // The terminal keeps its size.
  expect(await term.boundingBox()).toEqual(before);
  await expect(drawer.locator(".diffprev")).toHaveCount(0);
  // Changes only is remembered.
  await view.getByRole("radio", { name: "Changes only" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_VIEWS__?.at(-1))).toEqual({ path: "crates/host/src/supervisor/client.rs", whole: false });
  // Esc in the terminal is the agent's: it reaches it and the view stays.
  await page.locator("nsb-pane[data-id=\"1\"] .xterm").click({ position: { x: 40, y: 40 } });
  await page.evaluate(() => (window.__NSB_PTY_INPUT__ = []));
  await page.keyboard.press("Escape");
  await expect.poll(() => page.evaluate(() => window.__NSB_PTY_INPUT__)).toEqual([27]);
  await expect(view).toHaveCount(1);
  // A second click closes it.
  await row.click();
  await expect(view).toHaveCount(0);
  // Esc closes it and the focus goes back to the row.
  await row.click();
  await expect(view).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(view).toHaveCount(0);
  await expect(row).toBeFocused();
  await row.click();
  await expect.poll(() => page.evaluate(() => window.__NSB_FILE_VIEWS__?.at(-1)?.whole)).toBe(false);
  await view.getByRole("button", { name: "Close" }).click();
  await expect(view).toHaveCount(0);
  // The summary card: name, model, branch, meters from the metrics feed (no count chips).
  const summary = drawer.locator(".summary");
  await expect(summary).toContainText("claude");
  await expect(summary).toContainText("nanosb/a3f9c1");
  await expect(summary.locator(".meters")).toContainText("RAM 812 MB / 4.0 GB");
  await expect(summary.locator(".counts")).toHaveCount(0);
  // The sandbox's MCP servers, its own section: the store's (github, a default) and its sandbox.yml's (fs, read-only).
  const picker = drawer.locator(".body > nsb-sandbox-mcp nsb-mcp-picker");
  await expect(picker.locator(".it[data-id]")).toContainText(["github"]);
  await expect(picker.locator(".it.yml")).toContainText("fs");
});

// A window too narrow for both: the file view covers the panel, with a back arrow.
test("file_view_covers_the_panel_on_a_narrow_window", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 720 });
  await openScreen(page, "ws");
  const drawer = page.locator("nsb-workspace nsb-ws-drawer");
  await drawer.getByRole("button", { name: /client\.rs/ }).click();
  const view = page.locator("nsb-workspace nsb-file-view");
  await expect(view).toHaveAttribute("cover", "");
  const [v, d] = await Promise.all([view.boundingBox(), drawer.boundingBox()]);
  expect(Math.round(v!.x)).toBe(Math.round(d!.x));
  await view.getByRole("button", { name: "Back to the sandbox panel" }).click();
  await expect(view).toHaveCount(0);
});

// Narrow panel (< 300 px): the actions bar shows icons only, each named.
test("panel_actions_bar_is_icons_only_when_narrow", async ({ page }) => {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const split = ws.getByRole("separator", { name: "Resize the sandbox panel" });
  await split.focus();
  await page.keyboard.press("Home");
  await expect(split).toHaveAttribute("aria-valuenow", "260");
  const bar = ws.locator("nsb-ws-drawer").getByRole("toolbar", { name: "Sandbox actions" });
  for (const name of ["Diff", "Upload", "Env"]) await expect(bar.getByRole("button", { name, exact: true })).toBeVisible();
  await expect(bar.locator("nsb-button[icon-only]")).toHaveCount(3);
  // At 300 px the labels come back and the three buttons still fit the bar.
  await ws.evaluate((el: HTMLElement & { drawerWidth: number }) => (el.drawerWidth = 300));
  await expect(bar.locator("nsb-button[icon-only]")).toHaveCount(0);
  const fits = async () => {
    const box = await bar.boundingBox();
    const last = await bar.locator("nsb-button").last().boundingBox();
    return (last?.x ?? 0) + (last?.width ?? 0) <= (box?.x ?? 0) + (box?.width ?? 0);
  };
  expect(await fits()).toBe(true);
  for (const label of ["Diff", "Upload", "Env"]) {
    const b = bar.getByRole("button", { name: label, exact: true });
    expect(await b.evaluate((n) => n.scrollWidth <= n.clientWidth + 1)).toBe(true);
  }
});

// A pane restored on a sandbox whose VM could not start: what happened in
// plain words with Start (never a terminal error line or a reconnect loop);
// Start shows the start's steps one by one, centred, then the terminal.
test("a_stopped_sandbox_offers_start_and_start_shows_its_steps", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_STOPPED_PANE__ = true;
  });
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "ws-grid");
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".head")).toHaveText("Failed");
  await expect(view.locator(".msg")).toHaveText("The VM could not start: libkrunfw.5.dylib could not be loaded.");
  // The chip: short state words, the detail in its tooltip.
  const chip = pane.locator(".ph .chip.e");
  await expect(chip).toHaveText("Failed");
  await expect(chip).toHaveAttribute("title", /Couldn't find or load libkrunfw\.5\.dylib/);
  await expect(view.locator('.foot nsb-button:not([slot="trigger"])')).toHaveText(["Start", "Recreate", "Show log", "Close pane"]);
  await expect(view.getByRole("button", { name: "More ways to start" })).toBeVisible();
  // Its terminal never opens (no "is not running" line, no reconnect loop).
  expect(await pane.locator("nsb-terminal").evaluate((el) => (el as HTMLElement & { active: boolean }).active)).toBe(false);
  // The menu offers Start, not Reconnect.
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await expect(pane.getByRole("menuitem")).toHaveText(["Start", "Copy output", "Kill"]);
  await pane.getByRole("button", { name: "More", exact: true }).click();

  // The steps stay where they are when the log opens below them.
  const steps = view.locator(".startup");
  const before = await steps.boundingBox();
  await view.getByRole("button", { name: "Show log" }).click();
  await expect(view.locator(".logrow .bootlog")).toBeVisible();
  const after = await steps.boundingBox();
  expect(after?.y).toBe(before?.y);

  // Start: the steps appear one at a time, then the terminal connects.
  await view.getByRole("button", { name: "Start", exact: true }).click();
  await expect(view.locator(".st")).toHaveCount(1);
  await expect(view.locator(".st").first()).toContainText("Checking resources");
  // The stub adds a step every 400 ms; under load a retry can skip a count,
  // so check that more arrive, still with one running step.
  await expect.poll(() => view.locator(".st").count()).toBeGreaterThan(1);
  await expect(view.locator(".st.now")).toHaveCount(1);
  await expect(pane.locator(".ph .chip").first()).toHaveText("Starting");
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 10_000 });
  await expect(pane.locator(".ph .chip.e")).toHaveCount(0);
});

// The state view is one centred column: the heading, the steps, the reason,
// the actions and the log share one left edge and one width (≤ 560 px).
test("the_state_view_is_one_column_with_its_log", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_STOPPED_PANE__ = true;
  });
  await page.setViewportSize({ width: 1400, height: 900 });
  await openScreen(page, "ws-grid");
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".head")).toHaveText("Failed");
  // A heading, not a step: no step icon.
  await expect(view.locator(".head svg")).toHaveCount(0);
  await view.getByRole("button", { name: "Show log" }).click();
  await expect(view.locator(".logrow .bootlog")).toBeVisible();
  const box = async (sel: string) => {
    const b = await view.locator(sel).first().boundingBox();
    if (!b) throw new Error(`no ${sel}`);
    return b;
  };
  const column = await box(".startup");
  expect(column.width).toBeLessThanOrEqual(560);
  for (const sel of [".head", ".msg", ".foot", ".logrow", ".bootlog"]) {
    const b = await box(sel);
    expect(Math.abs(b.x - column.x), `${sel} left edge`).toBeLessThanOrEqual(1);
    expect(Math.abs(b.width - column.width), `${sel} width`).toBeLessThanOrEqual(1);
  }
  // Centred in the pane.
  const outer = await view.boundingBox();
  if (!outer) throw new Error("no state view");
  const left = column.x - outer.x;
  const right = outer.x + outer.width - (column.x + column.width);
  expect(Math.abs(left - right)).toBeLessThanOrEqual(2);
  // The log scrolls inside its box, never wider than the column.
  expect(await view.locator(".bootlog").evaluate((el) => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
});

// Stop from the sandbox panel: the pane says Stopping, then Stopped, never
// Failed, though its terminal's stream ends before the sandbox has stopped
// (as the core reports it: Stopping, the stream's end, then Stopped).
test("stop_never_shows_the_pane_as_failed", async ({ page }) => {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const pane = ws.locator('nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".xterm")).toBeVisible();
  // Its terminal has attached (pty_open goes back to Attaching terminal first, as the core does).
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  // Every chip and headline the pane shows, sampled each frame.
  await page.evaluate(() => {
    const seen: string[] = [];
    (window as unknown as { __seen: string[] }).__seen = seen;
    const deep = (root: Document | ShadowRoot, sel: string): Element[] => {
      const out = [...root.querySelectorAll(sel)];
      for (const el of root.querySelectorAll("*")) if (el.shadowRoot) out.push(...deep(el.shadowRoot, sel));
      return out;
    };
    const sample = () => {
      const p = deep(document, 'nsb-pane[aria-label^="claude"]')[0];
      for (const el of p?.shadowRoot?.querySelectorAll(".ph .chip.state, .startup .head") ?? []) {
        const t = el.textContent?.trim() ?? "";
        if (t && seen.at(-1) !== t) seen.push(t);
      }
      requestAnimationFrame(sample);
    };
    sample();
  });
  await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
  await page.getByRole("menuitem", { name: "Stop" }).click();
  await ws.locator('nsb-dialog.confirm[heading="Stop claude-a3f9c1?"]').getByRole("button", { name: "Stop" }).click();
  await expect(pane.locator(".ph .chip.state")).toHaveText("Stopping");
  await expect(pane.locator(".ph .chip.state.e")).toHaveCount(0);
  await expect(pane.locator(".startup .head")).toHaveText("Stopped");
  // The terminal's last line is plain: no "disconnected", no error.
  const text = () => pane.locator("nsb-terminal").evaluate((el) => (el as unknown as { bufferText(): string }).bufferText());
  await expect.poll(text).toContain("[sandbox stopped]");
  expect(await text()).not.toContain("disconnected");
  const seen = await page.evaluate(() => (window as unknown as { __seen: string[] }).__seen);
  expect(seen).not.toContain("Failed");
  expect(seen).toEqual(expect.arrayContaining(["Stopping", "Stopped"]));
});

// Restart from the sandbox panel: the pane says Restarting (never Failed)
// while the VM reboots, then its terminal reattaches by itself (the core:
// Restarting, the stream's end, then Attaching terminal once it runs).
test("restart_reattaches_the_terminal_and_never_shows_failed", async ({ page }) => {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const pane = ws.locator('nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".xterm")).toBeVisible();
  // Its terminal has attached (pty_open goes back to Attaching terminal first, as the core does).
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  await page.evaluate(() => {
    const seen: string[] = [];
    (window as unknown as { __seen: string[] }).__seen = seen;
    const deep = (root: Document | ShadowRoot, sel: string): Element[] => {
      const out = [...root.querySelectorAll(sel)];
      for (const el of root.querySelectorAll("*")) if (el.shadowRoot) out.push(...deep(el.shadowRoot, sel));
      return out;
    };
    const sample = () => {
      const p = deep(document, 'nsb-pane[aria-label^="claude"]')[0];
      for (const el of p?.shadowRoot?.querySelectorAll(".ph .chip.state, .startup .head") ?? []) {
        const t = el.textContent?.trim() ?? "";
        if (t && seen.at(-1) !== t) seen.push(t);
      }
      requestAnimationFrame(sample);
    };
    sample();
  });
  await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
  await page.getByRole("menuitem", { name: "Restart" }).click();
  await expect(pane.locator(".ph .chip.state")).toHaveText("Restarting");
  const text = () => pane.locator("nsb-terminal").evaluate((el) => (el as unknown as { bufferText(): string }).bufferText());
  await expect.poll(text).toContain("agent ready");
  // The new run starts on a clean terminal: nothing from the earlier session is left.
  expect(await text()).not.toContain("[reconnecting…]");
  expect((await text()).trim()).toBe("nanosb-e2e: agent ready");
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  const seen = await page.evaluate(() => (window as unknown as { __seen: string[] }).__seen);
  expect(seen).not.toContain("Failed");
  expect(seen).toContain("Restarting");
});

/** Records every chip and headline the `name` pane shows, sampled each frame. */
async function recordStates(page: Page, name: string): Promise<() => Promise<string[]>> {
  await page.evaluate((name) => {
    const seen: string[] = [];
    (window as unknown as { __seen: string[] }).__seen = seen;
    const deep = (root: Document | ShadowRoot, sel: string): Element[] => {
      const out = [...root.querySelectorAll(sel)];
      for (const el of root.querySelectorAll("*")) if (el.shadowRoot) out.push(...deep(el.shadowRoot, sel));
      return out;
    };
    const sample = () => {
      const p = deep(document, `nsb-pane[aria-label^="${name}"]`)[0];
      for (const el of p?.shadowRoot?.querySelectorAll(".ph .chip.state, .startup .head") ?? []) {
        const t = el.textContent?.trim() ?? "";
        if (t && seen.at(-1) !== t) seen.push(t);
      }
      requestAnimationFrame(sample);
    };
    sample();
  }, name);
  return () => page.evaluate(() => (window as unknown as { __seen: string[] }).__seen);
}

// A restart whose boot fails: the pane goes from Restarting to the failed
// sandbox (with Start), never back to Live over a dead terminal.
test("a_failed_restart_shows_the_failure_not_live", async ({ page }) => {
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  await ws.getByRole("tablist", { name: "Panes" }).getByRole("tab", { name: /codex/ }).click();
  const pane = ws.locator('nsb-pane[aria-label^="codex"]');
  await expect(pane.locator(".xterm")).toBeVisible();
  // Its terminal has attached (pty_open goes back to Attaching terminal first, as the core does).
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  const seen = await recordStates(page, "codex");
  await ws.locator("nsb-ws-drawer").getByRole("button", { name: /^More actions for / }).click();
  await page.getByRole("menuitem", { name: "Restart" }).click();
  await expect(pane.locator(".ph .chip.state").first()).toHaveText("Restarting");
  await expect(pane.locator(".startup .head")).toHaveText("Failed");
  await expect(pane.locator(".foot nsb-button").first()).toHaveText("Start");
  const states = await seen();
  expect(states[0]).toBe("Restarting");
  expect(states).not.toContain("Live");
});

// While the sandbox restarts nothing else can be asked of it (the core's
// state, the same as the table's): Stop and Kill are off and say why, in the
// panel and the pane, until it runs again.
test("a_restarting_sandbox_takes_no_stop_until_it_runs", async ({ page }) => {
  await page.addInitScript(() => {
    window.__NSB_SLOW_RESTART__ = true;
  });
  await openScreen(page, "ws");
  const ws = page.locator("nsb-workspace");
  const pane = ws.locator('nsb-pane[aria-label^="claude"]');
  await expect(pane.locator(".xterm")).toBeVisible();
  await expect(pane.locator(".ph .chip.state")).toHaveCount(0);
  const drawer = ws.locator("nsb-ws-drawer");
  const more = drawer.getByRole("button", { name: /^More actions for / });
  await more.click();
  await page.getByRole("menuitem", { name: "Restart" }).click();
  await expect(pane.locator(".ph .chip.state").first()).toHaveText("Restarting");
  await more.click();
  for (const name of ["Restart", "Stop", "Kill"]) {
    const item = page.getByRole("menuitem", { name, exact: true });
    await expect(item).toHaveAttribute("aria-disabled", "true");
    await expect(item).toHaveAttribute("title", "claude-a3f9c1 is restarting");
  }
  await page.keyboard.press("Escape");
  await pane.getByRole("button", { name: "More", exact: true }).click();
  await expect(pane.getByRole("menuitem", { name: "Kill" })).toBeDisabled();
  await expect(pane.getByRole("menuitem", { name: "Kill" })).toBeEnabled({ timeout: 10_000 });
});
