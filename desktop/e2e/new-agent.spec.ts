import { expect, test } from "@playwright/test";
import { openScreen } from "./support/app";

test("submit_shows_loading_pane", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  // The sheet starts in the most recent project and previews the /add line.
  // `~` is expanded: the shared parser needs an absolute --project.
  await expect(sheet.locator(".cmdline")).toContainText("$ /add claude --model claude-opus-4 --project /Users/me/devdone-labs/nanosandbox");
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(sheet.locator(".cmdline")).toContainText("/add codex --model gpt-5");

  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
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
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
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
  await expect(page.getByRole("button", { name: "New sandbox", exact: true })).toBeVisible();
  await page.keyboard.press("Meta+n");
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
});

// One control width: every form control of the sheet fills the same field
// column (the Resources trio together), so they share a left and a right edge.
test("new_sandbox_form_controls_share_one_left_and_right_edge", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  const boxes = await page.locator("nsb-new-agent").evaluate((el) =>
    [...(el.shadowRoot?.querySelectorAll(".form > nsb-combobox, .form > .pick, .form > nsb-text-field, .form > nsb-segmented, .form > .res, .form > nsb-select") ?? [])].map((c) => {
      const r = c.getBoundingClientRect();
      return [r.left, r.right];
    })
  );
  // Model, Project (field + Choose folder), Project as, Branch, Mode, Resources, Permissions.
  expect(boxes).toHaveLength(7);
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
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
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
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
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

  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  const pane = page.locator('nsb-pane[aria-label^="claude"]');
  await expect(pane).toHaveCount(1);
  // Nothing is cloned: no Cloning project step.
  await expect(pane.locator(".startup .st > span:first-of-type").first()).toHaveText("Preparing sandbox");
  await expect(pane.locator(".startup")).not.toContainText("Cloning project");
});

test("the_sheet_has_no_step_labels", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet).toBeVisible();
  await expect(sheet).not.toContainText("Configure");
  await expect(sheet).not.toContainText("Review");
});

test("choose_folder_fills_the_project_and_checks_it", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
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

test("resources_fields_block_letters_and_show_the_range", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const create = sheet.getByRole("button", { name: /Create & open terminal/ });
  await expect(create).toBeEnabled();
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
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await sheet.getByRole("combobox", { name: "Model" }).fill("stub/fail-once");
  await sheet.getByRole("combobox", { name: "Model" }).press("Tab");
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
  await expect(sheet).toBeHidden();
  const pane = page.locator('nsb-pane[aria-label^="claude"]');
  const view = pane.locator(".loading.centred");
  await expect(view.locator(".head")).toHaveText("Could not start", { timeout: 10_000 });
  await expect(view.locator(".foot nsb-button")).toHaveText(["Retry", "Hide log", "Close pane"]);
  await expect(view.getByRole("button", { name: "Start" })).toHaveCount(0);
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
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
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
  await sheet.getByRole("button", { name: /Create & open terminal/ }).click();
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

// Parity capture of the sheet's Environment section (NSB_PARITY=1; sketch 3c).
// The picker's layout: a heading row per group (Name, Variable, Value), the
// checkbox column on the group title's left edge, the row named "Secrets &
// variables", the Env file row on its own line, and the /add line and the
// buttons in view while the fields scroll.
test("the_picker_has_column_headings_and_one_left_edge", async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  await expect(sheet.locator(".form > label.top")).toHaveText("Secrets & variables");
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
    expect(size).toBe("11px");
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
  await expect(sheet.getByRole("button", { name: /Create & open terminal/ })).toBeInViewport();
});

test("parity_new_env", async ({ page }) => {
  test.skip(!process.env.NSB_PARITY, "set NSB_PARITY=1 to capture the parity screenshots");
  await page.setViewportSize({ width: 1180, height: 720 });
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const picker = page.getByRole("dialog", { name: "New sandbox" }).locator("nsb-entry-picker");
  await picker.getByRole("checkbox", { name: /^Use personal-openai / }).click();
  await picker.getByRole("checkbox", { name: /^Use work-openai / }).click();
  // The fields scroll inside the sheet: down to its last row, the Env file.
  await picker.locator(".picker > .file").scrollIntoViewIfNeeded();
  await page.waitForTimeout(600);
  await page.screenshot({ path: "design/parity/new-env-app.png" });
});

test("a_project_folder_that_cant_be_used_says_why_and_blocks_create", async ({ page }) => {
  await openScreen(page, "first");
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const project = sheet.getByRole("combobox", { name: "Project", exact: true });
  const create = sheet.getByRole("button", { name: /Create & open terminal/ });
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
  await page.getByRole("button", { name: "New sandbox", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "New sandbox" });
  const branch = sheet.getByRole("textbox", { name: "Branch" });
  const create = sheet.getByRole("button", { name: /Create & open terminal/ });
  await branch.fill("nanosb/a3f9c1");
  await branch.press("Tab");
  await expect(sheet.getByText("Branch nanosb/a3f9c1 is used by sandbox claude-a3f9c1", { exact: true })).toBeVisible();
  await expect(create).toBeDisabled();
  await branch.fill("main");
  await branch.press("Tab");
  await expect(sheet.getByText("Exists — the sandbox will use main-2", { exact: true })).toBeVisible();
  await expect(create).toBeEnabled();
});
