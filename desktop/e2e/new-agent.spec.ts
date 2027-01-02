import { expect, test } from "@playwright/test";
import { addSource, capture, chooseGets, getsBox, openScreen, pickProject, posixPage, typeModel, refuses } from "./support/app";
import { pressAction } from "./support/keys";

test("submit_shows_loading_pane", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet).toBeVisible();
  // The sheet starts in the most recent project, in its folder.
  await expect(sheet.locator("nsb-select#project")).toContainText("nanosandbox");
  await addSource(sheet, "Git repositories", "~/devdone-labs/nanosandbox");
  await sheet.getByRole("radio", { name: /Codex/ }).click();

  await sheet.getByRole("button", { name: /Launch/ }).click();
  await expect(sheet).toBeHidden();
  // The new pane lists its start-up steps as they run (the supervisor's boot
  // phases in between): only the steps done and the running one, in order;
  // then its terminal attaches.
  const pane = page.locator('nsb-pane[aria-label^="codex"]');
  await expect(pane).toHaveCount(1);
  const order = [
    "Cloning project",
    "Preparing sandbox",
    "Checking resources",
    "Image",
    "Root filesystem",
    "Network",
    "Starting microVM",
    "Guest boot",
    "Starting agent",
    "Attaching terminal"
  ];
  const listed = pane.locator(".startup .st > span:first-of-type");
  const active = pane.locator(".startup .st.now > span:first-of-type");
  const seen: string[] = [];
  await expect(async () => {
    const label = (await active.textContent({ timeout: 200 }).catch(() => null)) ?? null;
    if (label && seen.at(-1) !== label) {
      seen.push(label);
      // Never a step still to come: the list ends at the running step.
      const shown = await listed.allTextContents();
      expect(shown).toEqual(order.slice(0, order.indexOf(label) + 1));
    }
    expect(seen.at(-1)).toBe("Attaching terminal");
  }).toPass({ intervals: [50], timeout: 10_000 });
  const at = seen.map((l) => order.indexOf(l));
  expect(at.every((v, i) => i === 0 || v > at[i - 1]), `in order: ${seen.join(" → ")}`).toBe(true);
  expect(seen.length).toBeGreaterThan(4);
  // The terminal attaches: the steps go, the agent's output shows.
  await expect(pane.locator(".startup")).toHaveCount(0);
  await expect
    .poll(() => pane.locator("nsb-terminal").evaluate((el) => (el as unknown as { bufferText(): string }).bufferText()))
    .toContain("agent ready");
});

test("show_log_expands_the_boot_log_of_a_starting_pane", async ({ page }) => {
  await openScreen(page, "ws-grid");
  const pane = page.locator('nsb-pane[aria-label^="goose"]');
  await expect(pane.locator(".startup .st.now")).toContainText("Image");
  await expect(pane.locator(".startup .st.now .det")).toHaveText("pulling ghcr.io/nanosandboxai/goose:1.12 45/120 MB");
  await pane.getByRole("button", { name: "Show log" }).click();
  await expect(pane.getByRole("log", { name: "Boot log" })).toContainText("3 to download");
  await pane.getByRole("button", { name: "Hide log" }).click();
  await expect(pane.getByRole("log", { name: "Boot log" })).toHaveCount(0);
});

test("a_branch_has_no_spaces", async ({ page }) => {
  await posixPage(page);
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await addSource(sheet, "Git repositories", "/Users/me/my project");
  await sheet.getByLabel("Name of the new branch").fill("my branch");
  await expect(sheet.getByLabel("Name of the new branch")).toHaveValue("mybranch");
  await sheet.getByRole("button", { name: "Remove my project" }).click();
  await expect(sheet.getByLabel("Name of the new branch")).toHaveCount(0);
});

test("cmd_n_opens_and_escape_closes_the_sheet", async ({ page }) => {
  await openScreen(page, "first");
  // The shell is mounted (fonts load first).
  await expect(page.getByRole("button", { name: "New sandbox", exact: true }).first()).toBeVisible();
  await pressAction(page, "new-sandbox");
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});

// One control width: every form control of the sheet fills the same field
// column in every group so they share a left and a right edge.
test("new_sandbox_form_controls_share_one_left_and_right_edge", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet).toBeVisible();
  await expect(sheet.getByRole("combobox", { name: "Volume", exact: true })).toBeVisible();
  const boxes = await page.locator("nsb-new-agent").evaluate((el) =>
    [...(el.shadowRoot?.querySelectorAll(".form > nsb-combobox, .form > nsb-source-list, .form > nsb-text-field, .form > nsb-segmented, .form > nsb-select") ?? [])].map((c) => {
      const r = c.getBoundingClientRect();
      return [r.left, r.right];
    })
  );
  // Project, Works with (the switch and its list), Name, Model, Mode, Permissions, Keep the files?, Volume and its name, Size, Lands after.
  expect(boxes).toHaveLength(12);
  for (const [left, right] of boxes) {
    expect(Math.abs(left - boxes[0][0])).toBeLessThanOrEqual(1);
    expect(Math.abs(right - boxes[0][1])).toBeLessThanOrEqual(1);
  }
});

// The agent's default, another one by its name, then the known ones, each with its whole name.
test("the_model_is_the_agents_default_a_known_one_or_another", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const model = sheet.getByRole("combobox", { name: "Model" });
  await expect(model).toContainText("The agent's default");
  await model.click();
  await expect(sheet.getByRole("option")).toHaveText(["The agent's default", "Another model", "claude-opus-4", "claude-sonnet-4-5", "claude-sonnet-4-5-20250929"]);
  // Esc closes the list, not the sheet.
  await page.keyboard.press("Escape");
  await expect(sheet.getByRole("option")).toHaveCount(0);
  await expect(sheet).toBeVisible();
  await model.click();
  await sheet.getByRole("option", { name: "claude-sonnet-4-5", exact: true }).click();
  await expect(model).toContainText("claude-sonnet-4-5");
  await expect(sheet.getByRole("textbox", { name: "Name of the model" })).toHaveCount(0);
  await typeModel(sheet, "claude-next-9");
  await expect(model).toContainText("Another model");
  await sheet.getByRole("button", { name: "Launch", exact: true }).click();
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0]?.model)).toBe("claude-next-9");
});

test("a_sandbox_starts_with_the_ticked_folders", async ({ page }) => {
  await posixPage(page);
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const list = sheet.locator("nsb-source-list[pick]");
  const box = (name: string) => list.getByRole("checkbox", { name, exact: true });
  // The one folder of a project is ticked.
  await expect(box("nanosandbox")).toBeChecked();
  await expect(sheet.getByLabel("Name of the new branch")).toHaveCount(0);
  // Of several, the ones of its last sandbox are.
  await pickProject(sheet, "web-shop");
  await expect(box("webshop-api")).toBeChecked();
  await expect(box("webshop")).not.toBeChecked();
  await box("webshop").click();
  // One only for this sandbox: it can be taken out again.
  await addSource(sheet, "Folders", "/Users/me/notes");
  await expect(list.getByRole("listitem")).toHaveText([/webshop\s*From Web shop/, /webshop-api\s*From Web shop/, /notes\s*Only for this sandbox/]);
  await expect(list.getByRole("button", { name: /^Remove/ })).toHaveCount(1);
  await expect(sheet.locator(".help.sources")).toContainText("changes these files directly");
  await capture(page, "new-folders-app");
  await sheet.getByRole("button", { name: "Launch", exact: true }).click();
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0])).toMatchObject({
    project: null,
    project_mode: "folder",
    sources: { project: "web-shop", folders: ["~/devdone-labs/webshop", "~/devdone-labs/webshop-api", "/Users/me/notes"], repositories: [] }
  });
  const pane = page.locator('nsb-pane[aria-label^="claude"]');
  await expect(pane).toHaveCount(1);
  // Nothing is cloned: no Cloning project step.
  await expect(pane.locator(".startup .st > span:first-of-type").first()).toHaveText("Preparing sandbox");
  await expect(pane.locator(".startup")).not.toContainText("Cloning project");
});

test("the_sheet_has_no_step_labels", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet).toBeVisible();
  // No stepper in the sheet's head or foot (a skill's description may say "Review").
  for (const part of ["header", "footer"]) {
    await expect(sheet.locator(`:scope > ${part}`)).not.toContainText("Configure");
    await expect(sheet.locator(`:scope > ${part}`)).not.toContainText("Review");
  }
});

test("a_new_project_is_the_forms_project", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const dialog = sheet.locator("nsb-project-dialog");
  const create = async () => {
    await sheet.getByRole("combobox", { name: "Project" }).click();
    await sheet.getByRole("option", { name: "New project" }).click();
  };
  await create();
  // Esc closes the dialog, not the form, and the project is as it was.
  await page.keyboard.press("Escape");
  await expect(dialog.getByRole("textbox", { name: "Name" })).toHaveCount(0);
  await expect(sheet.locator("nsb-select#project")).toContainText("nanosandbox");
  await create();
  await dialog.getByRole("textbox", { name: "Name" }).fill("My new shop");
  await dialog.getByRole("button", { name: "Add folder" }).click();
  // The (stubbed) system folder picker answers a folder.
  await dialog.getByRole("button", { name: "Choose a folder" }).click();
  await expect(dialog.locator("nsb-source-list").getByRole("listitem")).toContainText("/Users/me/code/new-project");
  await capture(page, "project-new-app");
  await dialog.getByRole("button", { name: "Create project" }).click();
  await expect(sheet.locator("nsb-select#project")).toContainText("My new shop");
  await expect(sheet.locator("nsb-source-list[pick]").getByRole("checkbox", { name: "new-project" })).toBeChecked();
});

test("no_project_is_always_a_choice", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  await sheet.getByRole("combobox", { name: "Project" }).click();
  await expect(sheet.getByRole("option").first()).toHaveText("No project");
  await sheet.getByRole("option", { name: "No project" }).click();
  await expect(sheet.locator("nsb-source-list[pick]").getByRole("listitem")).toHaveCount(0);
  await expect(sheet.locator(".help.sources")).toContainText("or none to start empty");
  await expect(launch).toBeEnabled();
  await capture(page, "new-empty-app");
  // With a task it runs by itself, just as well.
  await sheet.getByRole("radio", { name: "Non-interactive" }).click();
  await refuses(sheet, launch, /^Task: /);
  // The first wrong field has the cursor.
  await expect(sheet.getByRole("textbox", { name: "Task" })).toBeFocused();
  await sheet.getByRole("textbox", { name: "Task" }).fill("Write a haiku");
  await page.keyboard.press("Tab");
  await expect(launch).toBeEnabled();
});

test("an_own_time_is_hours_and_minutes", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  const lands = sheet.getByRole("radiogroup", { name: "Lands after" });
  await expect(lands.getByRole("radio")).toHaveText(["No limit", "30 min", "1 h", "2 h", "4 h", "8 h", "Own time"]);
  await expect(lands.getByRole("radio", { name: "No limit" })).toBeChecked();
  await expect(sheet.getByRole("spinbutton")).toHaveCount(0);
  await lands.getByRole("radio", { name: "Own time" }).click();
  const [hours, minutes] = ["Hours", "Minutes"].map((name) => sheet.getByRole("spinbutton", { name }));
  // Letters never get in.
  await hours.fill("");
  await hours.pressSequentially("ab");
  await expect(hours).toHaveValue("");
  await minutes.fill("");
  await expect(sheet.getByRole("alert")).toContainText("Type hours, minutes, or both");
  await refuses(sheet, launch, /^Lands after: Type hours, minutes, or both/);
  await minutes.fill("45");
  await expect(launch).toBeEnabled();
  await launch.click();
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0]?.timeout_secs)).toBe(2700);
});

// A create that failed (here after its supervisor came up) is retried in
// its pane: Retry is the primary action (never Start), and the new create
// walks its steps and connects.
test("a_failed_create_is_retried_in_its_pane", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await typeModel(sheet, "stub/fail-once");
  await sheet.getByRole("button", { name: /Launch/ }).click();
  await expect(sheet).toBeHidden();
  const pane = page.locator('nsb-pane[aria-label^="claude"]');
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".head")).toHaveText("Could not start", { timeout: 10_000 });
  await expect(view.locator(".foot nsb-button")).toHaveText(["Retry", "Hide log", "Close pane"]);
  await expect(view.getByRole("button", { name: "Start", exact: true })).toHaveCount(0);
  await view.getByRole("button", { name: "Retry" }).click();
  await expect(pane.locator(".loading")).toHaveCount(0, { timeout: 15_000 });
  await expect(pane.locator(".ph .chip.e")).toHaveCount(0);
  expect(await page.evaluate(() => window.__NSB_RETRIES__)).toHaveLength(1);
});

// "What it gets", as in the web app: a box for each kind with the chosen ones; Choose has all of
// them, and nothing in its drawer counts before "Use these". What is made from here is chosen.
// Create sends the picks (ids only, never a value), and the panel's Env sheet shows them.
test("create_a_sandbox_picking_a_stored_secret", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const box = getsBox(sheet, "Secrets & variables");
  const chosen = box.getByRole("listitem");
  await expect(box).toContainText("3 of 6");
  await expect(chosen).toHaveText([/GITHUB_TOKEN.*secret/s, /NODE_ENV/, /HTTP_PROXY/]);
  const drawer = sheet.locator("nsb-gets nsb-sheet");
  const open = sheet.getByRole("dialog", { name: "Secrets & variables for this sandbox" });
  const choose = () => sheet.getByRole("button", { name: "Choose Secrets & variables" }).click();
  const tick = (name: string) => drawer.getByRole("checkbox", { name: `Use ${name}`, exact: true });
  await choose();
  await capture(page, "new-choose-app");
  // One without a value can't be chosen; a value is never on the page.
  await expect(tick("personal-openai")).toBeDisabled();
  await expect(drawer).toContainText("It has no value any more. Edit it to set one.");
  await expect(drawer).not.toContainText("development");
  await tick("work-openai").click();
  await expect(drawer).toContainText("4 of 6 selected");
  // Cancel, and Esc, leave it as it was; Esc closes only the drawer.
  await drawer.getByRole("button", { name: "Cancel" }).click();
  await expect(open).toBeHidden();
  await expect(box).toContainText("3 of 6");
  await choose();
  await expect(tick("work-openai")).not.toBeChecked();
  await page.keyboard.press("Escape");
  await expect(open).toBeHidden();
  await expect(sheet).toBeVisible();
  await chooseGets(sheet, "Secrets & variables", "work-openai");
  await box.getByRole("button", { name: "Leave out NODE_ENV" }).click();
  await expect(chosen).toHaveText([/GITHUB_TOKEN/, /work-openai/, /HTTP_PROXY/]);
  // A new one: a secret or a variable, and it is chosen here.
  await box.getByRole("button", { name: "New", exact: false }).click();
  const dialog = sheet.locator("nsb-store-dialog");
  await dialog.getByRole("radio", { name: "Variable" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("FEATURE_FLAG");
  await dialog.getByLabel("Value", { exact: true }).fill("on");
  await dialog.locator("nsb-button", { hasText: "Add variable" }).click();
  await expect(box).toContainText("4 of 7");
  await expect(chosen.filter({ hasText: "FEATURE_FLAG" })).toHaveCount(1);
  await sheet.getByRole("button", { name: "Load .env file" }).click();
  await expect(sheet.locator(".grp.own .file")).toContainText("/Users/me/devdone-labs/nanosandbox/.env");
  await sheet.getByRole("button", { name: /Launch/ }).click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs).toHaveLength(1);
  expect(await page.evaluate(() => (window.__NSB_STORE_SAVES__ ?? []).length)).toBe(1);
  expect(reqs[0].picks.picked).toHaveLength(2);
  expect(reqs[0].picks.picked[0]).toBe("00000000000000a2");
  expect(reqs[0].picks.excluded).toEqual(["00000000000000b1"]);
  expect(reqs[0].env_file).toBe("/Users/me/devdone-labs/nanosandbox/.env");
  expect(JSON.stringify(reqs[0])).not.toContain("development");
  // The Workspace panel's Env sheet: the new sandbox's choices.
  await expect(page.locator('nsb-pane[aria-label^="claude"]')).toHaveCount(1);
  await page.locator("nsb-ws-drawer").getByRole("toolbar", { name: "Sandbox actions" }).getByRole("button", { name: "Env", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Environment" })).toBeVisible();
  const panel = page.locator("nsb-ws-drawer nsb-entry-picker");
  await expect(panel.getByRole("checkbox", { name: /^Use work-openai / })).toBeChecked();
  await expect(panel.getByRole("checkbox", { name: /^Use FEATURE_FLAG / })).toBeChecked();
  await expect(panel.getByRole("checkbox", { name: /^Use NODE_ENV / })).not.toBeChecked();
});

test("variables_only_for_one_sandbox_are_sent_beside_the_request", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  const name = sheet.getByRole("textbox", { name: "Variable name" });
  const value = sheet.getByRole("textbox", { name: "Variable value" });
  await expect(value).toHaveAttribute("type", "password");
  await name.fill("DB_PASS");
  await refuses(sheet, launch, /^Only for this sandbox: /);
  await value.fill("hunter2");
  await expect(launch).toBeEnabled();
  await sheet.getByRole("button", { name: "Add another" }).click();
  // Lines of an env file, pasted at once.
  await name.nth(1).evaluate((el) => {
    const data = new DataTransfer();
    data.setData("text", "# from .env\nexport LEVEL=debug\nDB_PASS='hunter3'\n");
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, composed: true, cancelable: true }));
  });
  await expect(name).toHaveCount(2);
  await expect(value.nth(1)).toHaveValue("hunter3");
  await launch.click();
  await expect(sheet).toBeHidden();
  const [req, own] = await page.evaluate(() => [window.__NSB_CREATE_REQS__?.[0], window.__NSB_CREATE_OWN__?.[0]] as const);
  expect(own).toEqual([{ name: "LEVEL", value: "debug" }, { name: "DB_PASS", value: "hunter3" }]);
  expect(req?.own_env).toEqual(["LEVEL", "DB_PASS"]);
  expect(JSON.stringify(req)).not.toContain("hunter");
  // The sandbox's own list names them, without a value.
  await page.locator("nsb-ws-drawer").getByRole("toolbar", { name: "Sandbox actions" }).getByRole("button", { name: "Env", exact: true }).click();
  const env = page.locator("nsb-ws-drawer nsb-panel-env");
  await expect(env).toContainText("Only for this sandbox: LEVEL, DB_PASS");
  await expect(env).not.toContainText("hunter");
});

/** The sheet's own box, its scrolling fields and the Create button. */
function sheetParts(page: import("@playwright/test").Page) {
  const host = page.locator("nsb-new-agent");
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  return { host, sheet, body: host.locator("div[role=dialog] > .body"), create: sheet.getByRole("button", { name: /Launch/ }) };
}

async function rect(loc: import("@playwright/test").Locator) {
  const b = await loc.boundingBox();
  if (!b) throw new Error("not laid out");
  return b;
}

/** Every error box and the footer lie whole inside the sheet (nothing clipped). */
async function chromeInside(page: import("@playwright/test").Page): Promise<void> {
  const { host } = sheetParts(page);
  const h = await rect(host);
  for (const sel of [".error", "footer"]) {
    for (const part of await host.locator(`div[role=dialog] > ${sel}`).all()) {
      const b = await rect(part);
      expect(b.y, `${sel} top`).toBeGreaterThanOrEqual(h.y - 0.5);
      expect(b.y + b.height, `${sel} bottom`).toBeLessThanOrEqual(h.y + h.height + 0.5);
    }
  }
}

// A short window (500 px): the fields keep a usable height (they never
// collapse), nothing of the sheet is clipped, and the window's scrim
// scrolls to the buttons. A focused control at the fields' bottom edge
// keeps its focus ring (2 px + 2 px offset) inside the scroller.
test("a_short_window_keeps_the_fields_usable_and_the_buttons_reachable", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 500 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const { body, create } = sheetParts(page);
  await expect(body).toBeVisible();
  expect((await rect(body)).height).toBeGreaterThanOrEqual(150);
  await chromeInside(page);
  await create.scrollIntoViewIfNeeded();
  await expect(create).toBeInViewport();
  // Focus ring room at the scroller's edges.
  const load = body.getByRole("button", { name: "Load .env file" });
  await load.focus();
  const b = await rect(body);
  const l = await rect(load);
  expect(l.y + l.height + 4).toBeLessThanOrEqual(b.y + b.height + 0.5);
  await body.evaluate((el) => (el.scrollTop = 0));
  const card = await rect(body.getByRole("radio").first());
  expect(card.y - 4).toBeGreaterThanOrEqual(b.y - 0.5);
});

// A long error (here many lines, set on the sheet as a failed Create would)
// scrolls in its own capped box: the fields keep their height and the
// buttons stay in the sheet.
test("a_long_error_scrolls_in_its_box_and_never_pushes_the_buttons_away", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const { body, create } = sheetParts(page);
  await expect(body).toBeVisible();
  await page.locator("nsb-new-agent").evaluate((el) => {
    (el as HTMLElement & { error: string | null }).error = Array.from({ length: 30 }, (_, i) => `Could not create the sandbox: line ${i + 1} of a long reason`).join("\n");
  });
  const error = page.locator("nsb-new-agent div[role=dialog] > .error");
  await expect(error).toBeVisible();
  const e = await rect(error);
  expect(e.height).toBeLessThanOrEqual(73);
  expect(await error.evaluate((el) => el.scrollHeight > el.clientHeight)).toBe(true);
  expect((await rect(body)).height).toBeGreaterThanOrEqual(150);
  await chromeInside(page);
  await expect(create).toBeInViewport();
});

test("a_folder_that_cant_be_used_says_why_and_isnt_added", async ({ page }) => {
  // POSIX paths, as the stub's home is (a Windows page asks for a drive letter).
  await posixPage(page);
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const list = sheet.locator("nsb-source-list[pick]");
  await addSource(sheet, "Folders", "/nowhere");
  await expect(list).toContainText("No folder at this path");
  await expect(list.getByRole("listitem")).toHaveCount(1);
  // Esc closes the field, not the form.
  await list.getByRole("combobox").press("Escape");
  await expect(list.getByRole("combobox")).toHaveCount(0);
  await expect(sheet).toBeVisible();
  // A project's folder that is gone can't be ticked.
  await pickProject(sheet, "~/devdone-labs/old-demo");
  await expect(list.getByRole("checkbox", { name: "old-demo" })).toBeDisabled();
  await expect(list).toContainText("Folder not found");
});

test("a_branch_another_sandbox_is_on_blocks_create_and_an_existing_one_gets_a_note", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await addSource(sheet, "Git repositories", "~/devdone-labs/nanosandbox");
  const branch = sheet.getByRole("textbox", { name: "Name of the new branch" });
  const create = sheet.getByRole("button", { name: /Launch/ });
  await branch.fill("nanosb/a3f9c1");
  await branch.press("Tab");
  await expect(sheet.getByText("Branch nanosb/a3f9c1 is used by sandbox claude-a3f9c1", { exact: true })).toBeVisible();
  await refuses(sheet, create, "Branch: Branch nanosb/a3f9c1 is used by sandbox claude-a3f9c1");
  await branch.fill("main");
  await branch.press("Tab");
  await expect(sheet.getByText("Exists — the sandbox will use main-2", { exact: true })).toBeVisible();
  await expect(create).toBeEnabled();
});

// Phase 1 of the sheet review: a picked size survives an agent switch, the
// optional Name is checked against sandboxes in use, and Permissions speak plain words.
test("typed_values_name_time_and_permissions", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const create = sheet.getByRole("button", { name: /Launch/ });
  const large = sheet.getByRole("radio", { name: "Large", exact: true });
  await large.click();
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(large).toBeChecked();
  const name = sheet.getByRole("textbox", { name: "Name", exact: true });
  await expect(name).toHaveAttribute("placeholder", "optional, like api-refactor");
  await name.fill("claude-a3f9c1");
  await name.press("Tab");
  await expect(sheet.getByText("A sandbox named claude-a3f9c1 already exists", { exact: true })).toBeVisible();
  await refuses(sheet, create, "Name: A sandbox named claude-a3f9c1 already exists");
  await name.fill("review-1");
  await name.press("Tab");
  await expect(create).toBeEnabled();
  await sheet.getByRole("radio", { name: "2 h", exact: true }).click();
  await expect(sheet.getByRole("radiogroup", { name: "Permissions" }).getByRole("radio", { name: "Ask first" })).toBeChecked();
  await expect(sheet.locator(".help.permissions")).toHaveText("The agent asks before it edits files or runs commands.");
  await create.click();
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0])).toMatchObject({ agent: "codex", name: "review-1", timeout_secs: 7200, cpus: 4, memory_mb: 8192, permissions: null });
});

// A provider key that is missing is said only where a launch needs it, with the
// way to Settings → Provider keys. There is no Credentials section.
test("a_missing_key_is_said_above_the_buttons_with_the_way_to_the_keys", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  await expect(sheet.getByText("Credentials")).toHaveCount(0);
  // Goose has no key the app finds: it signs in inside the terminal, so nothing is said...
  await sheet.getByRole("radio", { name: /Goose/ }).click();
  await expect(launch).toBeEnabled();
  await expect(sheet.getByRole("alert")).toHaveCount(0);
  // ...but alone it needs one.
  await sheet.getByRole("radio", { name: "Non-interactive" }).click();
  await sheet.getByRole("textbox", { name: "Task" }).fill("fix the tests");
  const why = sheet.locator(".error.blockers");
  await expect(why).toContainText("Agent 'goose' is missing credentials");
  await expect(launch).toBeDisabled();
  await sheet.getByRole("button", { name: "Open Provider keys" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.locator("nsb-settings-keys")).toBeVisible();
  // The next New sandbox comes back with what was typed.
  await page.locator("nsb-rail").getByRole("button", { name: "Workspace" }).click();
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  await expect(sheet.getByRole("radio", { name: /Goose/ })).toHaveAttribute("aria-checked", "true");
  await expect(sheet.getByRole("textbox", { name: "Task" })).toHaveValue("fix the tests");
  await expect(sheet.getByRole("radiogroup", { name: "Permissions" })).toHaveCount(0);
});

// A request prefilled with --use-env names (the palette's /add --use-env,
// Retry) still sends them; a name the app can't find blocks Create with a
// plain line above the buttons.
test("prefilled_use_env_names_are_sent_and_checked", async ({ page }) => {
  await openScreen(page, "new");
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet.locator("#use-env")).toHaveCount(0);
  const create = sheet.getByRole("button", { name: /Launch/ });
  await expect(create).toBeEnabled();
  await create.click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs.at(-1)?.use_env).toEqual(["GITHUB_TOKEN"]);
});

// The fields in the web app's order; a size has no numbers; Tab walks them in
// order and Esc still closes the sheet.
test("the_form_has_the_web_apps_order_and_a_size_without_numbers", async ({ page, browserName }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const host = page.locator("nsb-new-agent");
  await expect(host.locator("section.grp > h4")).toHaveText(["What it gets", "Only for this sandbox"]);
  await expect(host.locator(".form > label")).toHaveText(["Project", "Name", "Works with", "Agent", "Model", "Mode", "Permissions", "Keep the files?", "Volume", "Name of the volume", "Size", "Lands after"]);
  await expect(sheet.locator("nsb-gets").getByRole("region").locator("header b")).toHaveText(["Skills", "MCP servers", "Secrets & variables", "Artifacts"]);
  const res = host.locator("section.grp.resources");
  await expect(res.locator(".form > label")).toHaveText(["Size", "Lands after"]);
  await expect(res.getByRole("radiogroup", { name: "Size" }).getByRole("radio")).toHaveText(["Small", "Standard", "Large"]);
  await expect(sheet.getByRole("radio", { name: "Small", exact: true })).toBeChecked();
  await sheet.getByRole("radio", { name: "Standard", exact: true }).click();
  await expect(res).toContainText("Most projects.");
  await expect(res).not.toContainText(/vCPU|GB/);
  // Tab follows the fields. WebKit (as Safari with "Press Tab to highlight each
  // item" off) skips buttons on Tab; Option+Tab reaches them.
  const tab = browserName === "webkit" ? "Alt+Tab" : "Tab";
  // (It is there once the core has said which volume would be made.)
  await expect(sheet.getByRole("textbox", { name: "Name of the volume" })).toBeVisible();
  await sheet.getByRole("radio", { name: "Ask first" }).focus();
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("radio", { name: "Yes, for the next sandbox" })).toBeFocused();
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("combobox", { name: "Volume", exact: true })).toBeFocused();
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("textbox", { name: "Name of the volume" })).toBeFocused();
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("combobox", { name: "Extra volume" })).toBeFocused();
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("radio", { name: "Standard", exact: true })).toBeFocused();
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("radio", { name: "No limit" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});

test("it_starts_with_what_the_projects_last_sandbox_got", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const chosen = getsBox(sheet, "Skills").getByRole("listitem");
  // No sandbox yet in the first project: what is given to all sandboxes.
  await expect(chosen.filter({ hasText: "release-notes" })).toHaveCount(1);
  await pickProject(sheet, "web-shop");
  await expect(chosen.filter({ hasText: "sql-conventions" })).toHaveCount(1);
  await expect(chosen.filter({ hasText: "release-notes" })).toHaveCount(0);
  await pickProject(sheet, "~/devdone-labs/nanosandbox");
  await expect(chosen.filter({ hasText: "release-notes" })).toHaveCount(1);
});

test("ticking_a_remote_server_checks_it_and_create_names_what_it_needs", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_MCP_CHECK_DELAY_MS__ = 50));
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const box = getsBox(sheet, "MCP servers");
  // Nothing is checked until it is chosen.
  await expect(box).toContainText("1 of 4");
  expect(await page.evaluate(() => window.__NSB_MCP_CHECKS__ ?? [])).toEqual([]);
  await chooseGets(sheet, "MCP servers", "sentry");
  await expect.poll(() => page.evaluate(() => window.__NSB_MCP_CHECKS__ ?? [])).toEqual(["0000000000000d02"]);
  await expect(box.getByRole("button", { name: "Connect sentry" })).toBeVisible();
  await sheet.getByRole("button", { name: /Launch/ }).click();
  await expect(sheet).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("sentry needs you to connect");
});

test("a_sandbox_starts_with_several_repositories", async ({ page }) => {
  await posixPage(page);
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await pickProject(sheet, "web-shop");
  await addSource(sheet, "Git repositories", "/Users/me/app");
  const list = sheet.locator("nsb-source-list[pick]");
  await list.getByRole("checkbox", { name: "acme/billing" }).click();
  await expect(list.getByRole("listitem").nth(2)).toContainText(/app\s*On this (Mac|computer)\s*Only for this sandbox/);
  await expect(sheet.locator(".help.sources")).toContainText("its own copy and branch of each one");
  // Each starts from its own branch, unless another one is chosen.
  const start = (name: string) => list.getByRole("combobox", { name: `Start branch of ${name}`, exact: true });
  await expect(start("acme/billing")).toContainText("main");
  await start("app").click();
  await page.getByRole("option", { name: "next" }).click();
  await expect(start("app")).toContainText("next");
  await capture(page, "new-repositories-app");
  await sheet.getByRole("button", { name: "Launch", exact: true }).click();
  await expect(sheet.locator(".doing")).toContainText("40%");
  await page.evaluate(() => window.__NSB_COPY_GO__?.());
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0])).toMatchObject({
    project: null,
    project_mode: "git",
    sources: {
      project: "web-shop",
      folders: [],
      repositories: [
        { address: "https://github.com/acme/billing.git", branch: null },
        { address: "/Users/me/app", branch: "next" }
      ]
    }
  });
});

test("a_repository_without_access_keeps_launch_off", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await addSource(sheet, "Git repositories", "https://github.com/acme/secret.git");
  const list = sheet.locator("nsb-source-list[pick]");
  await expect(list.getByRole("listitem").filter({ hasText: "acme/secret" })).toContainText("No access");
  await expect(list.getByRole("alert")).toContainText("Not found or no access.");
  await expect(sheet.locator(":scope > footer")).toContainText("One repository can't be used yet.");
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  await expect(launch).toBeDisabled();
  await expect(sheet.getByRole("button", { name: "Check acme/secret again" })).toBeVisible();
  await capture(page, "new-no-access-app");
  await list.getByRole("checkbox", { name: "acme/secret" }).click();
  await expect(launch).toBeEnabled();
});

test("a_repository_is_copied_to_this_computer_first", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await pickProject(sheet, "web-shop");
  await sheet.getByRole("radio", { name: "Git repositories" }).click();
  const list = sheet.locator("nsb-source-list[pick]");
  await expect(list.getByRole("listitem")).toHaveText([/acme\/shop.*Public/s, /acme\/billing.*Private/s]);
  await expect(sheet.getByLabel("Name of the new branch")).toHaveCount(0);
  await list.getByRole("checkbox", { name: "acme/billing" }).click();
  await expect(sheet.getByLabel("Name of the new branch")).toBeVisible();
  await capture(page, "new-git-app");
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  await launch.click();
  await expect(sheet.getByRole("status")).toContainText("Copying acme/billing to this computer: Copying the repository… 40%");
  // Cancel stops the copy, and closes only then.
  await sheet.locator("footer").getByRole("button", { name: "Cancel" }).click();
  await expect(sheet.locator(".doing")).toHaveCount(0);
  await expect(launch).toBeEnabled();
  await launch.click();
  await expect(sheet.locator(".doing")).toContainText("40%");
  await page.evaluate(() => window.__NSB_COPY_GO__?.());
  await expect(sheet).toBeHidden();
  expect(await page.evaluate(() => window.__NSB_CREATE_REQS__?.[0])).toMatchObject({
    project: expect.stringMatching(/projects\/billing$/),
    project_mode: "git",
    sources: { project: "web-shop", folders: [], repositories: [{ address: "https://github.com/acme/billing.git", branch: null }] }
  });
});
