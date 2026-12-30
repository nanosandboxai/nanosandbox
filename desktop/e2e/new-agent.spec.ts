import { expect, test } from "@playwright/test";
import { capture, openScreen, posixPage } from "./support/app";
import { pressAction } from "./support/keys";

test("submit_shows_loading_pane", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  // The sheet starts in the most recent project and previews the /add line.
  // `~` is expanded: the shared parser needs an absolute --project.
  await expect(sheet.locator(".cmdline")).toContainText("$ /add claude --model claude-opus-4 --project /Users/me/devdone-labs/nanosandbox");
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(sheet.locator(".cmdline")).toContainText("/add codex --model gpt-5");

  await sheet.getByRole("button", { name: /Create/ }).click();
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

test("a_value_with_spaces_shows_a_note_instead_of_a_broken_line", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  // A branch can't hold a space (the field leaves it out); a project path can.
  await sheet.getByLabel("Branch").fill("my branch");
  await expect(sheet.getByLabel("Branch")).toHaveValue("mybranch");
  await sheet.getByRole("combobox", { name: "Project" }).fill("/Users/me/my project");
  await sheet.getByRole("combobox", { name: "Project" }).press("Tab");
  const note = sheet.getByRole("note");
  await expect(note).toContainText("Can't be expressed as a single /add line: project contains spaces");
  await expect(note.getByRole("button", { name: /copy/ })).toBeDisabled();
  await expect(sheet.locator("code")).toHaveCount(0);
});

test("cmd_n_opens_and_escape_closes_the_sheet", async ({ page }) => {
  await openScreen(page, "first");
  // The shell is mounted (fonts load first).
  await expect(page.getByRole("button", { name: "New sandbox", exact: true }).first()).toBeVisible();
  await pressAction(page, "new-sandbox");
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});

// One control width: every form control of the sheet fills the same field
// column in every group (Resources opened), so they share a left and a right edge.
test("new_sandbox_form_controls_share_one_left_and_right_edge", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  await sheet.getByRole("button", { name: "Edit resources" }).click();
  const boxes = await page.locator("nsb-new-agent").evaluate((el) =>
    [...(el.shadowRoot?.querySelectorAll(".form > nsb-combobox, .form > .pick, .form > nsb-text-field, .form > nsb-segmented, .form > .unit, .form > nsb-select") ?? [])].map((c) => {
      const r = c.getBoundingClientRect();
      return [r.left, r.right];
    })
  );
  // Model · Start with, Project (field + Choose folder), Project as, Branch · Mode, Name, Permissions · Size, vCPUs, Memory, Timeout (number + unit).
  expect(boxes).toHaveLength(12);
  for (const [left, right] of boxes) {
    expect(Math.abs(left - boxes[0][0])).toBeLessThanOrEqual(1);
    expect(Math.abs(right - boxes[0][1])).toBeLessThanOrEqual(1);
  }
});

// The Model field is the kit combobox: a themed list at least the field's
// width with whole names (the native datalist cut them to "claude-"), typing
// filters, ↓ + Enter picks, Esc closes the list before the sheet.
test("model_suggestions_are_a_kit_combobox", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const model = sheet.getByRole("combobox", { name: "Model" });
  await expect(model).toHaveValue("claude-opus-4");
  await model.click();
  const list = sheet.getByRole("listbox", { name: "Model" });
  await expect(list.getByRole("option")).toHaveText(["claude-opus-4", "claude-sonnet-4-5", "claude-sonnet-4-5-20250929"]);
  const fit = await list.evaluate((l) => {
    // Layout widths (offsetWidth): the list scales in while it opens.
    const field = (l.getRootNode() as ShadowRoot).querySelector<HTMLElement>(".field");
    const cut = [...l.querySelectorAll<HTMLElement>(".lbl")].filter((x) => x.scrollWidth > x.clientWidth).length;
    return { list: (l as HTMLElement).offsetWidth, field: field?.offsetWidth ?? 0, cut };
  });
  expect(fit.cut).toBe(0);
  expect(fit.list).toBeGreaterThanOrEqual(fit.field);
  // Esc closes the list, not the sheet.
  await page.keyboard.press("Escape");
  await expect(list).toBeHidden();
  await expect(sheet).toBeVisible();

  await model.fill("2025");
  await expect(list.getByRole("option")).toHaveText(["claude-sonnet-4-5-20250929"]);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(model).toHaveValue("claude-sonnet-4-5-20250929");
  await expect(sheet.locator(".cmdline")).toContainText("--model claude-sonnet-4-5-20250929");
  // With the list closed, Esc closes the sheet.
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});

test("a_folder_that_is_not_a_git_repository_is_used_as_a_folder", async ({ page }) => {
  // POSIX paths, as the stub's home is (a Windows page asks for a drive letter).
  await posixPage(page);
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  // A git project: Git repo, with a branch.
  const as = sheet.getByRole("radiogroup", { name: "Project as" });
  await expect(as.getByRole("radio", { name: "Git repo" })).toHaveAttribute("aria-checked", "true");
  await expect(sheet.getByLabel("Branch")).toBeVisible();

  const project = sheet.getByRole("combobox", { name: "Project", exact: true });
  await project.fill("/Users/me/notes");
  await project.press("Tab");
  await expect(as.getByRole("radio", { name: "Folder" })).toHaveAttribute("aria-checked", "true");
  await expect(as.getByRole("radio", { name: "Git repo" })).toHaveAttribute("aria-disabled", "true");
  await expect(sheet.getByLabel("Branch")).toHaveCount(0);
  await expect(sheet.locator(".form > .help")).toHaveText("The agent edits files in this folder directly. Nothing is copied, and there is no branch to review.");
  await expect(sheet.getByRole("note")).toContainText("/add always works in a git clone of the project");

  await sheet.getByRole("button", { name: /Create/ }).click();
  await expect(sheet).toBeHidden();
  const pane = page.locator('nsb-pane[aria-label^="claude"]');
  await expect(pane).toHaveCount(1);
  // Nothing is cloned: no Cloning project step.
  await expect(pane.locator(".startup .st > span:first-of-type").first()).toHaveText("Preparing sandbox");
  await expect(pane.locator(".startup")).not.toContainText("Cloning project");
});

test("the_sheet_has_no_step_labels", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  // No stepper in the sheet's head or foot (a skill's description may say "Review").
  for (const part of ["header", "footer"]) {
    await expect(sheet.locator(`:scope > ${part}`)).not.toContainText("Configure");
    await expect(sheet.locator(`:scope > ${part}`)).not.toContainText("Review");
  }
});

test("choose_folder_fills_the_project_and_checks_it", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const project = sheet.getByRole("combobox", { name: "Project", exact: true });
  const as = sheet.getByRole("radiogroup", { name: "Project as" });
  // Start from a folder with no git repository (Folder).
  await project.fill("/Users/me/notes");
  await project.press("Tab");
  await expect(as.getByRole("radio", { name: "Folder" })).toHaveAttribute("aria-checked", "true");
  // The (stubbed) system folder picker answers a git repository.
  await sheet.getByRole("button", { name: "Choose folder" }).click();
  await expect(project).toHaveValue("/Users/me/code/new-project");
  await expect(as.getByRole("radio", { name: "Git repo" })).toHaveAttribute("aria-checked", "true");
  await expect(sheet.getByLabel("Branch")).toBeVisible();
  await expect(sheet.locator(".cmdline")).toContainText("--project /Users/me/code/new-project");
});

test("a_sandbox_starts_empty_without_a_folder_or_repository", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const start = sheet.getByRole("radiogroup", { name: "Start with" });
  await expect(start.getByRole("radio", { name: "Project" })).toBeChecked();
  await expect(sheet.locator(".cmdline")).toContainText("--project");
  await start.getByRole("radio", { name: "Empty sandbox" }).click();
  await expect(sheet.getByRole("combobox", { name: "Project", exact: true })).toHaveCount(0);
  await expect(sheet.getByLabel("Branch")).toHaveCount(0);
  await expect(sheet.locator(".cmdline")).not.toContainText("--project");
  await expect(sheet.getByRole("button", { name: "Create", exact: true })).toBeEnabled();
  await capture(page, "new-empty-app");
  // With a task it runs by itself, just as well.
  await sheet.getByRole("radio", { name: "Headless" }).click();
  await expect(sheet.getByRole("button", { name: "Create", exact: true })).toBeDisabled();
  await sheet.getByRole("textbox", { name: "Prompt" }).fill("Write a haiku");
  await page.keyboard.press("Tab");
  await expect(sheet.getByRole("button", { name: "Create", exact: true })).toBeEnabled();
  await expect(sheet.locator(".cmdline")).toContainText("haiku");
});

test("resources_fields_block_letters_and_show_the_range", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const create = sheet.getByRole("button", { name: /Create/ });
  await expect(create).toBeEnabled();
  await sheet.getByRole("button", { name: "Edit resources" }).click();
  const cpus = sheet.getByRole("spinbutton", { name: "vCPUs" });
  // Letters never get in.
  await cpus.fill("");
  await cpus.pressSequentially("ab");
  await expect(cpus).toHaveValue("");
  // 0 and 999 (the stub host has 10 CPUs): the range shows once left, Create is off.
  for (const v of ["0", "999"]) {
    await cpus.fill(v);
    await cpus.press("Tab");
    await expect(sheet.locator("nsb-text-field#cpus")).toContainText("Use a value from 1 to 10");
    await expect(cpus).toHaveAttribute("aria-invalid", "true");
    await expect(create).toBeDisabled();
  }
  await cpus.fill("4");
  await expect(create).toBeEnabled();
  await expect(sheet.locator("nsb-text-field#cpus")).not.toContainText("Use a value");
  // Memory: 0.5 GB steps.
  const memory = sheet.getByRole("spinbutton", { name: "Memory (GB)" });
  await memory.fill("1.25");
  await memory.press("Tab");
  await expect(sheet.locator("nsb-text-field#memory")).toContainText("Use steps of 0.5");
  await expect(create).toBeDisabled();
  await memory.fill("2.5");
  await expect(create).toBeEnabled();
  // A decimal comma is the separator (2,5 GB, not 25); a second one is refused.
  await memory.fill("");
  await memory.pressSequentially("2,5,");
  await expect(memory).toHaveValue("2.5");
  await expect(sheet.locator("nsb-text-field#memory")).toContainText("Some characters were left out (digits and one . only)");
  await expect(create).toBeEnabled();
  // A model outside the agent's list is passed as written, with a note.
  const model = sheet.getByRole("combobox", { name: "Model" });
  await model.fill("claude-next-9");
  await model.press("Tab");
  await expect(sheet.locator("nsb-combobox#model")).toContainText("Not in this agent's model list. It's passed to the agent as written.");
  await expect(create).toBeEnabled();
  // A branch never gets a space.
  const branch = sheet.getByRole("textbox", { name: "Branch" });
  await branch.pressSequentially("feat x");
  await expect(branch).toHaveValue("featx");
});

// A create that failed (here after its supervisor came up) is retried in
// its pane: Retry is the primary action (never Start), and the new create
// walks its steps and connects.
test("a_failed_create_is_retried_in_its_pane", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await sheet.getByRole("combobox", { name: "Model" }).fill("stub/fail-once");
  await sheet.getByRole("combobox", { name: "Model" }).press("Tab");
  await sheet.getByRole("button", { name: /Create/ }).click();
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

// The sheet's Environment row is the sandbox picker: defaults start ticked,
// a stored secret is picked, a default left out, New variable adds an entry
// to Environment and ticks it; Create sends the picks (ids only, never a
// value) and the panel's Env sheet shows what the new sandbox uses.
test("create_a_sandbox_picking_a_stored_secret", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const picker = sheet.locator("nsb-entry-picker");
  await expect(picker.locator(".group.secret .gh")).toContainText("Secrets 1 of 3");
  await expect(picker.locator(".group.env .gh")).toContainText("Environment 2 of 3");
  const box = (name: string) => picker.getByRole("checkbox", { name: new RegExp(`^Use ${name} `) });
  await expect(box("GITHUB_TOKEN")).toBeChecked();
  await expect(box("work-openai")).not.toBeChecked();
  // A secret's value is never on the page.
  await expect(picker.locator('tr[data-id="00000000000000a2"] td.value')).toHaveText("••••••••");
  await expect(picker.locator('tr[data-id="00000000000000a3"] td.value')).toHaveText("Value missing");
  await box("work-openai").click();
  await expect(box("work-openai")).toBeChecked();
  // The other key for that variable: it replaces work-openai here.
  await box("personal-openai").click();
  await expect(box("work-openai")).not.toBeChecked();
  await expect(picker.locator(".hint")).toHaveText("Replaces work-openai for this sandbox");
  await box("work-openai").click();
  await box("NODE_ENV").click();
  await expect(box("NODE_ENV")).not.toBeChecked();
  // New variable: the store dialog adds it to Environment and ticks it here.
  await picker.getByRole("button", { name: "New variable" }).click();
  const dialog = picker.locator("nsb-store-dialog");
  await expect(page.getByRole("dialog", { name: "Add variable" })).toBeVisible();
  await dialog.getByLabel("Name", { exact: true }).fill("FEATURE_FLAG");
  await dialog.getByLabel("Value", { exact: true }).fill("on");
  await dialog.locator("nsb-button", { hasText: "Add variable" }).click();
  await expect(page.getByRole("dialog", { name: "Add variable" })).toBeHidden();
  await expect(sheet).toBeVisible();
  await expect(box("FEATURE_FLAG")).toBeChecked();
  await picker.getByRole("button", { name: "Load .env file" }).click();
  await expect(picker.locator(".file")).toContainText("/Users/me/devdone-labs/nanosandbox/.env");
  await sheet.getByRole("button", { name: /Create/ }).click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs).toHaveLength(1);
  const added = await page.evaluate(() => (window.__NSB_STORE_SAVES__ ?? []).length);
  expect(added).toBe(1);
  expect(reqs[0].picks.picked).toHaveLength(2);
  expect(reqs[0].picks.picked[0]).toBe("00000000000000a2");
  expect(reqs[0].picks.excluded).toEqual(["00000000000000b1"]);
  expect(reqs[0].env_file).toBe("/Users/me/devdone-labs/nanosandbox/.env");
  expect(reqs[0]).not.toHaveProperty("env");
  expect(JSON.stringify(reqs[0])).not.toContain("development");
  // The Workspace panel's Env sheet: the same picker on the new sandbox's choices.
  await expect(page.locator('nsb-pane[aria-label^="claude"]')).toHaveCount(1);
  await page.locator("nsb-ws-drawer").getByRole("toolbar", { name: "Sandbox actions" }).getByRole("button", { name: "Env", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Environment" })).toBeVisible();
  const panel = page.locator("nsb-ws-drawer nsb-entry-picker");
  await expect(panel.getByRole("checkbox", { name: /^Use work-openai / })).toBeChecked();
  await expect(panel.getByRole("checkbox", { name: /^Use FEATURE_FLAG / })).toBeChecked();
  await expect(panel.getByRole("checkbox", { name: /^Use NODE_ENV / })).not.toBeChecked();
});

// The picker's layout: a heading row per group (Name, Variable, Value), the
// checkbox column on the group title's left edge, the row named "Secrets &
// variables", the Env file row on its own line, and the /add line and the
// buttons in view while the fields scroll.
test("the_picker_has_column_headings_and_one_left_edge", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet.locator("section.grp.env > h4")).toHaveText("Secrets & variables");
  const picker = sheet.locator("nsb-entry-picker");
  for (const g of [".group.secret", ".group.env"]) {
    await expect(picker.locator(`${g} thead th`)).toHaveText(["", "Name", "Variable", "Value"]);
    const title = await picker.locator(`${g} .gh h4`).boundingBox();
    const box = await picker.locator(`${g} tbody nsb-checkbox`).first().boundingBox();
    const table = await picker.locator(`${g} table`).boundingBox();
    if (!title || !box || !table) throw new Error("not laid out");
    expect(Math.abs(box.x - title.x), `${g} checkbox vs title`).toBeLessThanOrEqual(1);
    expect(Math.abs(table.x - title.x), `${g} table vs title`).toBeLessThanOrEqual(1);
    const size = await picker.locator(`${g} thead th`).nth(1).evaluate((el) => getComputedStyle(el).fontSize);
    expect(size).toBe("12px");
  }
  const file = picker.locator(".picker > .file");
  await expect(file.locator(".label")).toHaveText("Env file");
  await expect(file.getByRole("button", { name: "Load .env file" })).toBeVisible();
  const fileBox = await file.boundingBox();
  const lastTable = await picker.locator(".group.env table").boundingBox();
  if (!fileBox || !lastTable) throw new Error("not laid out");
  expect(fileBox.y).toBeGreaterThanOrEqual(lastTable.y + lastTable.height);
  // The /add line and the footer are whole and inside the sheet.
  const sheetBox = await page.locator("nsb-new-agent").boundingBox();
  const cmd = await sheet.locator(".cmdline").boundingBox();
  const vh = page.viewportSize()?.height ?? 0;
  if (!sheetBox || !cmd) throw new Error("not laid out");
  expect(sheetBox.y + sheetBox.height).toBeLessThanOrEqual(vh);
  expect(cmd.y + cmd.height).toBeLessThanOrEqual(sheetBox.y + sheetBox.height);
  await expect(sheet.getByRole("button", { name: /Create/ })).toBeInViewport();
});

/** The sheet's own box, its scrolling fields and the Create button. */
function sheetParts(page: import("@playwright/test").Page) {
  const host = page.locator("nsb-new-agent");
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  return { host, sheet, body: host.locator("div[role=dialog] > .body"), create: sheet.getByRole("button", { name: /Create/ }) };
}

async function rect(loc: import("@playwright/test").Locator) {
  const b = await loc.boundingBox();
  if (!b) throw new Error("not laid out");
  return b;
}

/** The /add line, every error box and the footer lie whole inside the sheet (nothing clipped). */
async function chromeInside(page: import("@playwright/test").Page): Promise<void> {
  const { host } = sheetParts(page);
  const h = await rect(host);
  for (const sel of [".cmdline", ".error", "footer"]) {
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

test("parity_new_env", async ({ page }) => {
  test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const picker = page.getByRole("dialog", { name: "New sandbox" }).locator("nsb-entry-picker");
  await picker.getByRole("checkbox", { name: /^Use personal-openai / }).click();
  await picker.getByRole("checkbox", { name: /^Use work-openai / }).click();
  // The fields scroll inside the sheet: down to its last group, Skills (the Env file above it).
  await page.getByRole("dialog", { name: "New sandbox" }).locator("section.grp.skills nsb-skill-picker .it").last().scrollIntoViewIfNeeded();
  await page.waitForTimeout(600);
  await page.screenshot({ path: "design/parity/new-env-app.png" });
});

test("a_project_folder_that_cant_be_used_says_why_and_blocks_create", async ({ page }) => {
  // POSIX paths, as the stub's home is (a Windows page asks for a drive letter).
  await posixPage(page);
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const project = sheet.getByRole("combobox", { name: "Project", exact: true });
  const create = sheet.getByRole("button", { name: /Create/ });
  await expect(create).toBeEnabled();
  for (const [path, why] of [
    ["/Users/me", "Choose a project folder inside your home folder, not the home folder itself"],
    ["/Users/me/.nanosandbox/clones/8f3a/a3f9c1", "This folder is a sandbox's working copy — choose the original project"],
    ["/Users/me/README.md", "No folder at this path"]
  ]) {
    await project.fill(path);
    await project.press("Tab");
    await expect(sheet.getByText(why, { exact: true })).toBeVisible();
    await expect(create).toBeDisabled();
  }
  // A usable folder again: the reason goes, Create is back.
  await project.fill("/Users/me/code/app");
  await project.press("Tab");
  await expect(sheet.getByText("No folder at this path")).toHaveCount(0);
  await expect(create).toBeEnabled();
});

test("a_branch_another_sandbox_is_on_blocks_create_and_an_existing_one_gets_a_note", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const branch = sheet.getByRole("textbox", { name: "Branch" });
  const create = sheet.getByRole("button", { name: /Create/ });
  await branch.fill("nanosb/a3f9c1");
  await branch.press("Tab");
  await expect(sheet.getByText("Branch nanosb/a3f9c1 is used by sandbox claude-a3f9c1", { exact: true })).toBeVisible();
  await expect(create).toBeDisabled();
  await branch.fill("main");
  await branch.press("Tab");
  await expect(sheet.getByText("Exists — the sandbox will use main-2", { exact: true })).toBeVisible();
  await expect(create).toBeEnabled();
});

// Phase 1 of the sheet review: typed resources survive an agent switch, the
// optional Name is checked against sandboxes in use, the timeout has a unit
// (the request still sends seconds), and Permissions speak plain words.
test("typed_values_name_timeout_unit_and_permissions", async ({ page }) => {
  await openScreen(page, "ws");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const create = sheet.getByRole("button", { name: /Create/ });
  await sheet.getByRole("button", { name: "Edit resources" }).click();
  // Edit focuses the first resource.
  const cpus = sheet.getByRole("spinbutton", { name: "vCPUs" });
  await expect(cpus).toBeFocused();
  await cpus.fill("3");
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(cpus).toHaveValue("3");
  const name = sheet.getByRole("textbox", { name: "Name" });
  await expect(name).toHaveAttribute("placeholder", "automatic (codex-…)");
  await name.fill("claude-a3f9c1");
  await name.press("Tab");
  await expect(sheet.getByText("A sandbox named claude-a3f9c1 already exists", { exact: true })).toBeVisible();
  await expect(create).toBeDisabled();
  await name.fill("review-1");
  await name.press("Tab");
  await expect(create).toBeEnabled();
  await expect(sheet.locator(".cmdline")).toContainText("--name review-1");
  const timeout = sheet.getByRole("spinbutton", { name: "Timeout", exact: true });
  await expect(timeout).toHaveAttribute("placeholder", "No timeout");
  await timeout.fill("2");
  await sheet.getByRole("combobox", { name: "Timeout unit" }).click();
  await page.getByRole("option", { name: "hours" }).click();
  await expect(sheet.locator(".cmdline")).toContainText("--timeout 7200");
  // vCPUs other than the agent's own have no /add flag: said under the line.
  await expect(sheet.locator(".cmdline .left-out")).toHaveText("Not in the /add line (no flag for it): vCPUs");
  const perm = sheet.getByRole("combobox", { name: "Permissions" });
  await expect(perm).toContainText("Ask first");
  await expect(sheet.locator("nsb-select#permissions")).toContainText("The agent asks before it edits files or runs commands.");
});

// Phase 2: the Credentials row says whether the agent has a key; one that
// needs a key and has none blocks Create with Create's own words and opens
// Settings → Provider keys. The sheet has no --use-env field.
test("credentials_row_and_no_environment_group", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const create = sheet.getByRole("button", { name: /Create/ });
  const creds = sheet.locator(".creds");
  await expect(creds).toHaveText("Uses ANTHROPIC_API_KEY saved in the app (Settings → Provider keys)");
  // Goose has no key the app finds: it signs in inside the terminal...
  await sheet.getByRole("radio", { name: /Goose/ }).click();
  await expect(creds).toHaveText("No key set. You sign in, or set a key, inside the terminal.");
  // ...but a headless run needs one.
  await sheet.getByRole("radiogroup", { name: "Mode" }).getByRole("radio", { name: "Headless (-p)" }).click();
  await sheet.getByRole("textbox", { name: "Prompt" }).fill("fix the tests");
  await expect(creds).toContainText("Needs one of: ANTHROPIC_API_KEY, GOOGLE_API_KEY, OPENAI_API_KEY, OPENROUTER_API_KEY");
  await expect(sheet.locator(".error.blockers")).toContainText("Agent 'goose' is missing credentials");
  await expect(create).toBeDisabled();
  // No field for --use-env names: the picker has its two groups and the env file.
  await expect(sheet.getByText("From this computer's environment")).toHaveCount(0);
  await expect(sheet.locator("nsb-entry-picker section.group")).toHaveCount(2);
  // Open Provider keys: Settings, on that section.
  await creds.getByRole("button", { name: "Open Provider keys" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.locator("nsb-settings-keys")).toBeVisible();
  // The next New sandbox comes back with what was typed.
  await page.locator("nsb-rail").getByRole("button", { name: "Workspace" }).click();
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  await expect(sheet.getByRole("radio", { name: /Goose/ })).toHaveAttribute("aria-checked", "true");
  await expect(sheet.getByRole("textbox", { name: "Prompt" })).toHaveValue("fix the tests");
  // Headless shows what applies and sends no --permissions.
  await expect(sheet.getByRole("combobox", { name: "Permissions" })).toContainText("Allow everything");
  await expect(sheet.locator(".cmdline")).not.toContainText("--permissions");
});

// A request prefilled with --use-env names (the palette's /add --use-env,
// Retry) still sends them; a name the app can't find blocks Create with a
// plain line above the buttons.
test("prefilled_use_env_names_are_sent_and_checked", async ({ page }) => {
  await openScreen(page, "new");
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet.locator(".cmdline")).toContainText("--use-env GITHUB_TOKEN");
  await expect(sheet.locator("#use-env")).toHaveCount(0);
  const create = sheet.getByRole("button", { name: /Create/ });
  await expect(create).toBeEnabled();
  await create.click();
  await expect(sheet).toBeHidden();
  const reqs = await page.evaluate(() => window.__NSB_CREATE_REQS__ ?? []);
  expect(reqs.at(-1)?.use_env).toEqual(["GITHUB_TOKEN"]);
});

// Phase 3: titled groups top to bottom; Resources a one-line summary with
// Edit; Tab walks the groups in order and Esc still closes the sheet.
test("the_form_is_in_titled_groups_and_resources_open_with_edit", async ({ page, browserName }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const host = page.locator("nsb-new-agent");
  await expect(host.locator("section.grp > h4")).toHaveText(["Agent", "Project", "Run", "Resources", "Credentials", "Secrets & variables"]);
  // Skills and MCP servers: one title each, on the line of its Add button.
  await expect(sheet.getByRole("heading", { name: /^Skills/ })).toHaveCount(1);
  await expect(sheet.getByRole("heading", { name: /^MCP servers/ })).toHaveCount(1);
  const res = host.locator("section.grp.resources");
  await expect(res.locator(".rsum")).toContainText("2 vCPU · 2 GB · no timeout");
  await expect(sheet.getByRole("spinbutton", { name: "vCPUs" })).toBeHidden();
  await sheet.getByRole("radio", { name: "Standard", exact: true }).click();
  await expect(res.locator(".rsum")).toContainText("2 vCPU · 4 GB · no timeout");
  // Tab order follows the groups: Name, then Permissions, Size, then Edit.
  await sheet.getByRole("textbox", { name: "Name" }).focus();
  await page.keyboard.press("Tab");
  await expect(sheet.getByRole("combobox", { name: "Permissions" })).toBeFocused();
  // WebKit (as Safari with "Press Tab to highlight each item" off) skips
  // buttons on Tab; Option+Tab reaches them.
  const tab = browserName === "webkit" ? "Alt+Tab" : "Tab";
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("radio", { name: "Standard", exact: true })).toBeFocused();
  await page.keyboard.press(tab);
  await expect(sheet.getByRole("button", { name: "Edit resources" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(sheet.getByRole("spinbutton", { name: "vCPUs" })).toBeFocused();
  await expect(res.locator(".res-fields > label")).toHaveText(["vCPUs", "Memory", "Timeout"]);
  // Changed from the defaults: the fields stay open after another agent is picked.
  await sheet.getByRole("spinbutton", { name: "vCPUs" }).fill("4");
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(sheet.getByRole("spinbutton", { name: "vCPUs" })).toHaveValue("4");
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});

test("a_projects_last_sandbox_ticks_the_pickers_until_one_is_ticked_by_hand", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const picker = sheet.locator("nsb-skill-picker");
  const box = (name: string) => picker.locator(".it", { hasText: name }).locator("nsb-checkbox");
  // No saved setup for the first project: the store defaults, no line under Project.
  await expect(box("release-notes")).toHaveAttribute("checked", "");
  await expect(sheet.locator(".help.setup")).toHaveCount(0);
  // A project with one: its last sandbox's ticks, said under Project.
  const project = sheet.locator("nsb-combobox#project").locator("input");
  await project.fill("~/devdone-labs/webshop");
  await project.press("Enter");
  await expect(sheet.locator(".help.setup")).toHaveText("Skills, MCP servers, secrets and variables start as in your last sandbox in webshop.");
  await expect(box("sql-conventions")).toHaveAttribute("checked", "");
  await expect(box("release-notes")).not.toHaveAttribute("checked", "");
  // Back to a project with none: the defaults again.
  await project.fill("~/devdone-labs/nanosandbox");
  await project.press("Enter");
  await expect(sheet.locator(".help.setup")).toHaveCount(0);
  await expect(box("release-notes")).toHaveAttribute("checked", "");
});

test("ticking_a_remote_server_checks_it_and_create_names_what_it_needs", async ({ page }) => {
  await page.addInitScript(() => (window.__NSB_MCP_CHECK_DELAY_MS__ = 50));
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).first().click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const picker = sheet.locator("nsb-mcp-picker");
  // Nothing is checked until it is ticked.
  await expect(picker.locator(".it[data-id]")).toHaveCount(4);
  expect(await page.evaluate(() => window.__NSB_MCP_CHECKS__ ?? [])).toEqual([]);
  await picker.getByRole("checkbox", { name: "Use sentry", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_MCP_CHECKS__ ?? [])).toEqual(["0000000000000d02"]);
  await expect(picker.getByRole("button", { name: "Connect sentry" })).toBeVisible();
  await sheet.getByRole("button", { name: /Create/ }).click();
  await expect(sheet).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("sentry needs you to connect");
});
