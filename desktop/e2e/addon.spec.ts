// What an add-on shows in the app, on the test-only IPC stub.
import { PANEL_SECTIONS, SECTION_ORDER } from "../src/panel-sections";
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { AddOnView } from "../src/ipc/bindings/AddOnView";
import type { AddOnTerminalEvent } from "../src/ipc/bindings/AddOnTerminalEvent";
import type { AddOnSandbox } from "../src/ipc/bindings/AddOnSandbox";
import { capture, openScreen, pickProject, refuses } from "./support/app";

const nothing: AddOnView = { name: "Acme Lab", account: null, menu: [], foot: null, dialog: null, places: [] };
const signedOut: AddOnView = { ...nothing, menu: [{ item: "in", label: "Sign in to Acme Lab", icon: "plug", off: null }] };
const signedIn: AddOnView = {
  ...nothing,
  account: { name: "Dana Doe", detail: "dana@example.test" },
  menu: [{ item: "out", label: "Sign out of Acme Lab", icon: "plug", off: null }],
  foot: { label: "Hours left", value: "12.40", short: "12", tone: "info", note: null, item: null }
};
const waiting: AddOnView = {
  ...signedOut,
  dialog: { title: "Finish in your browser", text: "The app goes on by itself.", buttons: [{ item: "again", label: "Open the page again" }], close: "cancel" }
};

async function appWith(page: Page, view: AddOnView | null, slim = false) {
  await page.addInitScript(
    ([v, s]) => {
      window.localStorage.setItem("menu.slim", String(s));
      if (v) window.__NSB_ADDON__ = v;
    },
    [view, slim] as const
  );
  await openScreen(page, "ws");
  const menu = page.locator("nsb-rail");
  return { menu, account: menu.getByRole("button", { name: "Account and settings" }), box: page.locator("nsb-addon-box") };
}

const show = (page: Page, view: AddOnView | null) => page.evaluate((v) => window.__NSB_ADDON_SHOW__?.(v), view);
const chosen = (page: Page) => page.evaluate(() => window.__NSB_ADDON_CHOSEN__ ?? []);

test("without_an_addon_the_app_shows_nothing_of_one", async ({ page }) => {
  const { menu, account, box } = await appWith(page, null);
  await account.click();
  await expect(menu.getByRole("menuitem")).toHaveText([/Settings/, /Keyboard shortcuts/, /Command palette/, /About Nanosandbox/]);
  await expect(box).toHaveCount(0);
  await expect(page.locator("nsb-dialog.addon")).toHaveJSProperty("open", false);
});

test("a_choice_goes_to_the_addon_and_its_answer_is_shown", async ({ page }) => {
  const { menu, account, box } = await appWith(page, signedOut);
  await account.click();
  await menu.getByRole("menuitem", { name: "Sign in to Acme Lab" }).click();
  await expect.poll(() => chosen(page)).toEqual(["in"]);

  await show(page, waiting);
  const dialog = page.getByRole("dialog", { name: "Finish in your browser" });
  await expect(dialog).toBeVisible();
  // The buttons are the host's own children, slotted into the dialog.
  const host = page.locator("nsb-dialog.addon");
  await expect(host).toContainText("From the add-on Acme Lab");
  await host.getByRole("button", { name: "Open the page again" }).click();
  await expect.poll(() => chosen(page)).toEqual(["in", "again"]);
  await page.keyboard.press("Escape");
  await expect.poll(() => chosen(page)).toEqual(["in", "again", "cancel"]);

  await show(page, signedIn);
  await expect(dialog).toBeHidden();
  await expect(account).toContainText("Dana Doe");
  await expect(box).toContainText("12.40");
  // Taking the dialog away is not the person closing it.
  expect(await chosen(page)).toHaveLength(3);

  await show(page, null);
  await expect(box).toHaveCount(0);
  await expect(account).toContainText("Account");
});

test("a_dialog_can_always_be_closed_and_stays_closed", async ({ page }) => {
  const stuck: AddOnView = { ...signedOut, dialog: { title: "Stuck", text: "No way out.", buttons: [], close: null } };
  const { account } = await appWith(page, stuck);
  const dialog = page.getByRole("dialog", { name: "Stuck" });
  await expect(dialog).toBeVisible();
  await page.locator("nsb-dialog.addon").getByRole("button", { name: "Close" }).click();
  await expect(dialog).toBeHidden();
  await show(page, { ...stuck, account: { name: "Dana Doe", detail: null } });
  await expect(account).toContainText("Dana Doe");
  await expect(dialog).toBeHidden();
  // Another one opens again.
  await show(page, waiting);
  await expect(page.getByRole("dialog", { name: "Finish in your browser" })).toBeVisible();
  expect(await chosen(page)).toEqual([]);
});

test("a_notification_names_the_addon", async ({ page }) => {
  const { box } = await appWith(page, signedIn);
  await expect(box).toBeVisible();
  await page.evaluate(() => window.__NSB_ADDON_NOTIFY__?.({ name: "Acme Lab", tone: "success", title: "Signed in", detail: null }));
  await expect(page.locator("nsb-app-toaster")).toContainText("Signed in");
  await expect(page.locator("nsb-app-toaster")).toContainText("Acme Lab");
});

test("the_slim_menu_keeps_the_box_inside_its_width", async ({ page }) => {
  const { menu, account, box } = await appWith(page, signedIn, true);
  await expect(box).toHaveText(/12\s*$/);
  const rail = (await menu.boundingBox())!;
  for (const part of [box, account]) {
    const at = (await part.boundingBox())!;
    expect(at.x).toBeGreaterThanOrEqual(rail.x);
    expect(at.x + at.width).toBeLessThanOrEqual(rail.x + rail.width);
  }
});

const box = (part: Partial<AddOnSandbox>): AddOnSandbox => ({
  id: "a1", name: "claude-1a2b3c4d", agent: "claude", state: "running", project: "webshop", branch: "main",
  started_ms: Date.now() - 20 * 60_000, ends_ms: Date.now() + 100.5 * 60_000, note: null, paused: false, steps: [], problem: null, facts: [], can: ["stop", "remove"], ...part
});
const withPlace = (off: string | null, ...sandboxes: AddOnSandbox[]): AddOnView => ({ ...signedIn, places: [{ id: "lab", name: "Acme Lab", icon: "plug", off, sandboxes }] });

test("a_places_sandboxes_are_in_the_same_list", async ({ page }) => {
  const stopped = box({ id: "a2", name: "lab-two", state: "stopped", note: "Uses another key", can: ["start", "remove"] });
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({}), stopped));
  await openScreen(page, "sb");
  const list = page.locator("nsb-sandboxes");
  const one = list.locator('tr[data-name="lab/a1"]');
  const two = list.locator('tr[data-name="lab/a2"]');
  await expect(one).toContainText("Acme Lab");
  // Under its agent and project stands nothing while all is well. When it ends is a tooltip of how long it is up.
  await expect(one.locator(".line")).toHaveCount(0);
  await expect(one.locator('td[title^="Ends in 1h"]')).toHaveCount(1);
  // Its whole name is shown beside the place.
  expect(await one.locator("b").evaluate((b) => b.scrollWidth <= b.clientWidth)).toBe(true);
  await expect(two).toContainText("Uses another key");
  await expect(one.getByRole("checkbox", { name: "Select claude-1a2b3c4d in Acme Lab" })).toBeEnabled();
  // A click opens no details: those are this computer's.
  await one.click();
  await expect(list.locator("nsb-sandbox-drawer")).toHaveCount(0);

  await list.getByRole("searchbox").fill("acme lab");
  await expect(list.locator("tbody tr")).toHaveCount(2);
  await list.getByRole("radio", { name: "Stopped" }).click();
  await expect(list.locator("tbody tr")).toHaveCount(1);
  await expect(two).toBeVisible();
  await list.getByRole("radio", { name: "All" }).click();

  const acts = () => page.evaluate(() => window.__NSB_ADDON_ACTS__ ?? []);
  // A stop is confirmed first: files that are only in the sandbox can be lost.
  await one.getByRole("button", { name: "Stop claude-1a2b3c4d" }).click();
  const stop = page.getByRole("alertdialog", { name: "Stop claude-1a2b3c4d in Acme Lab?" });
  await expect(stop).toBeVisible();
  expect(await acts()).toEqual([]);
  await list.locator("nsb-dialog.confirm").getByRole("button", { name: "Stop", exact: true }).click();
  await expect.poll(acts).toEqual(["lab/a1 stop"]);
  await expect(stop).toBeHidden();

  // So is a remove, and a refusal stays in the dialog.
  await page.evaluate(() => (window.__NSB_ADDON_REFUSES__ = "Not now."));
  await two.getByRole("button", { name: "Delete lab-two" }).click();
  const confirm = list.locator("nsb-dialog.confirm");
  await expect(page.getByRole("alertdialog", { name: "Delete lab-two from Acme Lab?" })).toBeVisible();
  expect(await acts()).toHaveLength(1);
  await confirm.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(confirm).toContainText("Not now.");
  await confirm.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(page.getByRole("alertdialog", { name: "Delete lab-two from Acme Lab?" })).toBeHidden();
  expect(await acts()).toEqual(["lab/a1 stop", "lab/a2 remove", "lab/a2 remove"]);

  // They are selected and deleted together with this computer's.
  await list.getByRole("searchbox").fill("");
  await list.getByRole("checkbox", { name: "Select opencode-91aa4e" }).click();
  await two.getByRole("checkbox").click();
  await one.focus();
  await page.keyboard.press("Space");
  const bar = list.getByRole("group", { name: "Selection" });
  await expect(bar).toContainText("3 selected");
  await bar.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByRole("alertdialog", { name: "Delete 3 sandboxes?" })).toBeVisible();
  await expect(confirm).toContainText("On this computer");
  await expect(confirm).toContainText("In Acme Lab");
  await expect(confirm).toContainText("files that are only in it can be lost");
  await confirm.getByRole("button", { name: "Stop and delete" }).click();
  await expect(page.locator("nsb-app-toaster, nsb-toaster").first()).toContainText("3 sandboxes removed");
  expect((await acts()).slice(3)).toEqual(["lab/a1 remove", "lab/a2 remove"]);

  // A place that takes no new ones: what runs there can still be stopped.
  await show(page, withPlace("No new ones today.", box({})));
  await expect(two).toHaveCount(0);
  await expect(one.getByRole("button", { name: "Stop claude-1a2b3c4d" })).toBeEnabled();
});

test("a_new_sandbox_can_run_in_a_place", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null));
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Launch agent", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  const forms = () => page.evaluate(() => window.__NSB_ADDON_FORMS__ ?? []);
  await expect(sheet.locator(".grp.run")).toBeVisible();
  expect(await forms(), "nothing is told before the place is picked").toEqual([]);

  await sheet.getByRole("radio", { name: "Acme Lab" }).click();
  const size = sheet.getByRole("radiogroup", { name: "Size" });
  await expect(size.getByRole("radio", { name: "Small" })).toBeChecked();
  // One that is off is shown, and a click does nothing.
  const off = size.getByRole("radio", { name: "Huge" });
  await expect(off).toBeDisabled();
  await off.click({ force: true });
  await expect(size.getByRole("radio", { name: "Small" })).toBeChecked();
  await expect(sheet).toContainText("It costs money until it ends.");
  await expect(sheet).toContainText("Only on this computer, so not in the new sandbox: 1 commit that isn't pushed.");
  await expect(sheet.locator(".grp.run")).toHaveCount(0);
  expect((await forms())[0]).toMatchObject({ place: "lab", agent: "claude", project: expect.stringContaining("nanosandbox"), values: {} });

  await expect(sheet, "a place that says no number takes one").toContainText("Choose one, or none to start empty.");

  // The name stands right under the project, and what is wrong with it beside it.
  const labels = await sheet.locator(".form > label").allTextContents();
  expect(labels.slice(0, labels.indexOf("Agent") + 1)).toEqual(["Project", "Name", "Runs on", "Git repositories", "New branch", "Agent"]);
  const name = sheet.getByRole("textbox", { name: "Name", exact: true });
  await name.fill("My Shop");
  await expect(sheet.locator("nsb-text-field#place-name")).toContainText("Small letters, digits and dashes, at most 63");
  await refuses(sheet, sheet.getByRole("button", { name: "Launch", exact: true }), "Name: Small letters, digits and dashes, at most 63");
  await name.fill("");
  await sheet.getByRole("textbox", { name: "New branch" }).fill("copy");
  await expect(sheet.getByRole("button", { name: "Launch with a copy", exact: true })).toBeEnabled();
  await sheet.getByRole("textbox", { name: "New branch" }).fill("lab/one");

  // A value can bring another field; the place says what can't be.
  await size.getByRole("radio", { name: "Large" }).click();
  await sheet.getByRole("switch", { name: "Keep it running" }).click();
  const create = sheet.getByRole("button", { name: "Launch", exact: true });
  await sheet.getByRole("radio", { name: /Goose/i }).click();
  await expect(sheet.getByRole("alert")).toContainText("Goose isn't available in Acme Lab.");
  await expect(create).toBeDisabled();
  await sheet.getByRole("radio", { name: /Codex/ }).click();
  await expect(sheet.getByRole("switch", { name: "Keep it running" })).toBeChecked();

  // A refusal stays in the sheet; the next try is another one.
  const creates = () => page.evaluate(() => window.__NSB_ADDON_CREATES__ ?? []);
  await create.click();
  await expect.poll(async () => (await creates()).length).toBe(1);
  await page.evaluate(() => window.__NSB_ADDON_PROGRESS__?.("Getting a machine…"));
  await expect(sheet.getByRole("status")).toContainText("Getting a machine…");
  await page.evaluate(() => window.__NSB_ADDON_ANSWER__?.("No machine is free."));
  await expect(sheet.getByRole("alert")).toContainText("No machine is free.");
  await create.click();
  await expect.poll(async () => (await creates()).length).toBe(2);
  await page.evaluate(() => window.__NSB_ADDON_ANSWER__?.(null));
  await expect(sheet).toBeHidden();
  await expect(page.locator("nsb-app-toaster")).toContainText("The new sandbox is in Acme Lab");
  const [one, two] = await creates();
  expect(one.wanted).toMatchObject({ agent: "codex", values: { size: "l", branch: "lab/one", keep: true } });
  expect(one.request).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  expect(two.request).not.toBe(one.request);
});

test("a_place_says_which_repositories_it_can_read", async ({ page }) => {
  await page.addInitScript((v) => ((window.__NSB_ADDON__ = v), (window.__NSB_ADDON_MOST__ = 2)), withPlace(null));
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Launch agent", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await sheet.getByRole("radio", { name: "Acme Lab" }).click();
  await pickProject(sheet, "web-shop");
  // Only repositories: a folder of this computer is nowhere else.
  await expect(sheet.getByRole("radio", { name: "Folders" })).toHaveCount(0);
  const list = sheet.locator("nsb-source-list[pick]");
  // The place's own word goes before what this computer knows (billing is private here).
  await expect(list.getByRole("listitem")).toHaveText([/acme\/shop.*Public/s, /acme\/billing.*Public/s]);
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  await expect(launch).toBeEnabled();

  const add = async (address: string) => {
    await list.getByRole("button", { name: "Add repository" }).click();
    await list.getByRole("combobox", { name: "Git repository" }).fill(address);
    await list.getByRole("button", { name: "Add", exact: true }).click();
  };
  await list.getByRole("checkbox", { name: "acme/shop" }).click();
  await sheet.getByRole("combobox", { name: "Start branch of acme/shop" }).click();
  await page.getByRole("option", { name: "next" }).click();
  // One it can't read keeps Launch off until it is unticked.
  await add("https://github.com/acme/private-notes");
  await expect(list.getByRole("listitem").nth(2)).toContainText("No access");
  await expect(list.getByRole("alert")).toContainText("Not found or no access.");
  await expect(launch).toBeDisabled();
  await sheet.getByRole("button", { name: "Check acme/private-notes again" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_FORMS__?.at(-1)?.again)).toBe(true);
  // Access is given on the place's page; back from there it is looked at again.
  await capture(page, "place-give-login");
  await sheet.getByRole("button", { name: "Give login for acme/private-notes" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_CHOSEN__)).toEqual(["login-0"]);
  const looks = () => page.evaluate(() => (window.__NSB_ADDON_FORMS__ ?? []).filter((f) => f.again).length);
  const before = await looks();
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect.poll(looks).toBe(before + 1);
  await list.getByRole("checkbox", { name: "acme/private-notes" }).click();
  await expect(sheet.getByRole("button", { name: "Check acme/private-notes again" })).toHaveCount(0);
  await expect(sheet.getByRole("button", { name: /^Give login/ })).toHaveCount(0);
  await expect(launch).toBeEnabled();
  // One that only this computer has can't be ticked, and doesn't stand in the way.
  await add("/Users/dana/devdone-labs/nanosandbox");
  const here = list.getByRole("checkbox", { name: "nanosandbox" });
  await expect(here).toBeDisabled();
  await expect(here).not.toBeChecked();
  await expect(list).toContainText("Only on this computer, so it can't be used there");

  await list.getByRole("checkbox", { name: "acme/billing" }).click();
  await expect(launch).toBeEnabled();
  await launch.click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_CREATES__?.[0]?.wanted)).toMatchObject({
    project: "web-shop",
    repositories: [
      { address: "https://github.com/acme/shop.git", ticked: true, branch: "next" },
      { address: expect.stringContaining("acme/billing"), ticked: true, branch: "main" }
    ]
  });
});

test("a_place_that_is_off_says_why", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace("Sign in first."));
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Launch agent", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await expect(sheet.getByRole("radio", { name: "Acme Lab" })).toBeDisabled();
  await expect(sheet).toContainText("Acme Lab: Sign in first.");
  await expect(sheet.locator(".grp.run")).toBeVisible();
});

test("a_places_agent_that_says_nothing_is_explained", async ({ page }) => {
  await page.clock.install();
  const now = await page.evaluate(() => Date.now());
  const steps = [{ id: "start", label: "Starting the machine", state: "done" as const, started_ms: now - 4000, elapsed_ms: 3000, detail: null, bytes_done: null, bytes_total: null }];
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: ["terminal", "stop"], steps })));
  await openScreen(page, "sb");
  const asked = () => page.evaluate(() => (window.__NSB_ADDON_TERMINAL__ ?? []).join("|"));
  const says = (event: AddOnTerminalEvent) => page.evaluate((e) => window.__NSB_ADDON_SAYS__?.(e), event);
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Open terminal of claude-1a2b3c4d" }).click();
  const wait = page.locator("nsb-place-terminal .loading");
  // The steps of its start stay, and the agent is the last one.
  await expect(wait.getByRole("heading")).toHaveText("Starting Claude");
  await expect(wait).toContainText("Starting the machine");
  await page.clock.runFor(100);
  await expect.poll(asked).toBe("open lab/a1");
  await says({ is: "live" });
  await page.clock.runFor(10_000);
  await expect(wait).toContainText("Waiting for its first output");
  await page.clock.runFor(11_000);
  await expect(wait).toContainText("nothing has come from it");
  await page.clock.resume();
  await wait.getByRole("button", { name: "Try again" }).click();
  await expect.poll(asked).toBe("open lab/a1|close|open lab/a1");
  // It could not be connected at all: the reason, and the same way out.
  await says({ is: "end", code: null, error: "The sandbox can't be reached." });
  await expect(wait).toContainText("The sandbox can't be reached.");
  await expect(wait.getByRole("button", { name: "Try again" })).toBeVisible();
});

test("a_places_sandbox_has_its_terminal", async ({ page }) => {
  // Without WebGL the letters are elements, which a test can read.
  await page.addInitScript(() => {
    const own = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, kind: string, ...rest: unknown[]) {
      return kind === "webgl2" ? null : Reflect.apply(own, this, [kind, ...rest]);
    } as typeof own;
  });
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: ["terminal", "stop"] })));
  await openScreen(page, "sb");
  const asked = () => page.evaluate(() => (window.__NSB_ADDON_TERMINAL__ ?? []).join("|"));
  const says = (event: AddOnTerminalEvent) => page.evaluate((e) => window.__NSB_ADDON_SAYS__?.(e), event);
  const open = page.locator("nsb-sandboxes").getByRole("button", { name: "Open terminal of claude-1a2b3c4d" });
  await open.click();
  // It has a tab in the Workspace, and the keyboard is in its terminal.
  const tab = page.getByRole("tab", { name: /claude-1a2b3c4d/ });
  await expect(tab).toHaveAttribute("aria-selected", "true");
  const status = page.locator("nsb-place-terminal .status");
  // Never an empty screen: how far it is stands there until there is something to read.
  const wait = page.locator("nsb-place-terminal .loading");
  await expect(wait).toContainText("Opening Claude");
  await expect(wait).toContainText("Connecting");
  await expect.poll(asked).toBe("open lab/a1");
  await page.keyboard.type("no");

  await says({ is: "live" });
  await expect(status).toBeHidden();
  await expect(wait).toContainText("Waiting for its first output");
  await page.keyboard.type("ls");
  await expect.poll(asked).toBe("open lab/a1|in l|in s");
  // A question of the program: answered when it is new, not when it was on a screen before.
  const question = btoa("\x1b[6n");
  await says({ is: "data", b64: question, replayed: true });
  await says({ is: "data", b64: btoa("\x1bP$qm\x1b\\"), replayed: true });
  await says({ is: "data", b64: question, replayed: false });
  await expect.poll(asked).toBe("open lab/a1|in l|in s|in \x1b[1;1R");
  // Its letters are drawn, over the pane's whole width.
  const cols = await page.evaluate(() => window.__NSB_ADDON_TERMINAL_SIZE__?.cols ?? 0);
  expect(cols).toBeGreaterThan(60);
  await says({ is: "data", b64: btoa("\r\nhello from the lab"), replayed: false });
  await expect(page.locator("nsb-place-terminal .xterm-rows")).toContainText("hello from the lab");
  await expect(wait).toHaveCount(0);
  // A link the program marks shows its real address before anything opens.
  await says({ is: "data", b64: btoa("\r\n\x1b]8;;https://other.example.test/x\x1b\\https://good.example\x1b]8;;\x1b\\"), replayed: false });
  await page.locator("nsb-place-terminal .xterm-rows").getByText("https://good.example").click({ force: true });
  const link = page.locator("nsb-place-terminal .link");
  await expect(link).toContainText("Open other.example.test? https://other.example.test/x");
  await link.getByRole("button", { name: "Don't open" }).click();
  await expect(link).toHaveCount(0);
  await page.locator("nsb-place-terminal .xterm-screen").click({ position: { x: 300, y: 200 } });
  // Esc and Tab are the program's.
  await page.keyboard.press("Escape");
  await page.keyboard.press("Tab");
  await expect.poll(asked).toMatch(/\|in \x1b\|in \t$/);

  await says({ is: "again" });
  await expect(status).toContainText("Not connected");
  await page.keyboard.type("lost");
  await says({ is: "live" });
  await page.keyboard.type("x");
  await expect.poll(asked).toMatch(/\|in \t\|in x$/);

  await says({ is: "end", code: null, error: "Another window shows it now." });
  await expect(status).toContainText("Another window shows it now.");
  await page.locator("nsb-place-terminal").getByRole("button", { name: "Open again" }).click();
  await expect.poll(asked).toMatch(/\|close\|open lab\/a1$/);
  // Another view of the app leaves it connected; closing its tab leaves it.
  await page.locator("nsb-rail").getByRole("button", { name: /Sandboxes/ }).first().click();
  await expect(open).toBeVisible();
  await expect.poll(asked).toMatch(/open lab\/a1$/);
  await open.click();
  await tab.hover();
  await tab.getByRole("button", { name: "Close claude-1a2b3c4d" }).click();
  await expect(tab).toHaveCount(0);
  await expect.poll(asked).toMatch(/open lab\/a1\|close$/);
});

const ALL: AddOnSandbox["can"] = ["terminal", "shell", "files", "changes", "logs", "pause", "extend", "stop", "remove", "page"];

test("a_places_sandbox_is_a_pane_of_the_workspace", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: ALL })));
  await openScreen(page, "sb");
  const row = page.locator('nsb-sandboxes tr[data-name="lab/a1"]');
  // The row has what opens it and what is done with it; the rest is in the Workspace.
  await expect(row.locator(".rowact button")).toHaveCount(4);
  await row.getByRole("button", { name: "Open terminal of" }).click();
  const pane = page.locator("nsb-place-pane");
  const looks = () => page.evaluate(() => (window.__NSB_ADDON_LOOKS__ ?? []).map((l) => JSON.stringify(l)));
  const asked = () => page.evaluate(() => (window.__NSB_ADDON_TERMINAL__ ?? []).join("|"));
  await expect.poll(asked).toBe("open lab/a1");
  expect(await looks(), "only the panel reads before a view is shown").toEqual(['{"do":"changes"}']);

  const view = (name: string) => pane.getByRole("button", { name, exact: true });
  await view("Files").click();
  await pane.getByRole("button", { name: "shop/" }).click();
  await pane.getByRole("button", { name: "README.md" }).click();
  await expect(pane.locator("pre:visible")).toHaveText("# Shop");
  await pane.getByRole("button", { name: "Back" }).click();
  await pane.getByRole("button", { name: "Home" }).click();
  await expect(pane.getByRole("button", { name: "a.log" })).toBeVisible();
  // Nothing in the pane or the panel is there to refresh it.
  await expect(page.getByRole("button", { name: /^Refresh/ })).toHaveCount(0);

  // Icons only, and what changed is in the panel.
  const views = pane.getByRole("group", { name: "Views" }).getByRole("button");
  await expect(views).toHaveText(["", "", "", ""]);
  expect(await views.evaluateAll((all) => all.map((b) => [b.getAttribute("aria-label"), b.getAttribute("title")]))).toEqual(["Agent", "Shell", "Files", "Logs"].map((v) => [v, v]));
  await view("Logs").click();
  await expect(pane.locator("pre:visible")).toHaveText("the lab started\n");
  await view("Shell").click();
  await expect.poll(asked).toBe("open lab/a1|open lab/a1 shell");

  // The panel says where it runs and until when, and acts on it.
  const panel = page.locator("nsb-place-panel");
  // Only the icon in Details says where it runs.
  await expect(panel).not.toContainText("Acme Lab");
  await panel.getByRole("button", { name: /^Details/ }).click();
  await expect(panel).toContainText("in 1h 40m");
  // Where it runs is an icon there and in its tab, whose own tooltip says it.
  const runs = panel.locator("[data-section=details] dd").first();
  await expect(panel.locator("[data-section=details] dt").first()).toHaveText("Runs in");
  await expect(runs).toHaveText("");
  await expect(runs.getByRole("img", { name: "Acme Lab" })).toBeVisible();
  await expect(runs.locator("[title]")).toHaveAttribute("title", "Acme Lab");
  const tab = page.locator("nsb-ws-tabs").getByRole("tab", { name: /claude-1a2b3c4d/ });
  await expect(tab.getByRole("img", { name: "Acme Lab" })).toBeVisible();
  await expect(tab).not.toContainText("Acme Lab");
  await expect(tab).toHaveAttribute("title", "claude-1a2b3c4d in Acme Lab · running");
  await expect(page.locator("nsb-ws-drawer")).toBeHidden();
  const more = async (name: string) => {
    await panel.getByRole("button", { name: "More actions for claude-1a2b3c4d" }).click();
    await panel.getByRole("menuitem", { name }).click();
  };
  await more("Add 1 hour");
  await panel.getByRole("button", { name: "Pause claude-1a2b3c4d" }).click();
  await more("Open web page");
  // Only a stop asks first, and Cancel leaves it running.
  await panel.getByRole("button", { name: "Stop claude-1a2b3c4d" }).click();
  await expect(page.getByRole("alertdialog", { name: "Stop claude-1a2b3c4d in Acme Lab?" })).toBeVisible();
  await page.locator("nsb-workspace nsb-dialog.confirm").getByRole("button", { name: "Cancel" }).click();
  const acts = () => page.evaluate(() => window.__NSB_ADDON_ACTS__ ?? []);
  await expect.poll(acts).toEqual(["lab/a1 extend", "lab/a1 pause", "lab/a1 page"]);

  // Paused, it has no views, and its terminals are left.
  await show(page, withPlace(null, box({ paused: true, note: "Paused", can: ["resume", "extend", "stop", "remove"] })));
  await expect(pane.getByRole("status")).toContainText("Paused");
  await expect.poll(asked).toMatch(/\|close\|close$/);
  await pane.getByRole("button", { name: "Resume" }).click();
  await expect.poll(async () => (await acts()).at(-1)).toBe("lab/a1 resume");

  // Gone from its place, it is gone here.
  await show(page, withPlace(null));
  await expect(pane).toHaveCount(0);
});

const READS: AddOnSandbox["can"] = ["sessions", "outputs", "artifacts", "gets", "usage", "restart"];

test("a_places_panel_is_the_one_of_this_computers_sandboxes", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: [...ALL, ...READS], facts: [{ label: "Size", value: "2 CPUs, 4 GB" }, { label: "Rate", value: "$0.05 an hour" }] })));
  await openScreen(page, "ws");
  const headings = (panel: Locator) => panel.locator("nsb-disclosure").evaluateAll((all) => all.map((d) => ({ y: d.getBoundingClientRect().y, h: d.getAttribute("heading") })).sort((a, b) => a.y - b.y).map((d) => d.h));
  const icons = (panel: Locator) => panel.locator("nsb-icon-button.act").evaluateAll((all) => all.map((b) => b.getAttribute("tip")));
  const here = page.locator("nsb-ws-drawer");
  await expect(here.getByRole("button", { name: /^Details/ })).toBeVisible();
  const [sections, actions] = [await headings(here), await icons(here)];

  await openScreen(page, "sb");
  await expect(page.locator('nsb-sandboxes tr[data-name="lab/a1"]')).not.toContainText("an hour");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Open terminal of claude-1a2b3c4d" }).click();
  const panel = page.locator("nsb-place-panel");
  await expect(panel.getByRole("button", { name: /^Changes/ })).toBeVisible();
  const all = SECTION_ORDER.map((key) => PANEL_SECTIONS[key].name);
  expect(await headings(panel)).toEqual(all);
  expect(sections, "the same sections here").toEqual(all);
  expect(await icons(panel)).toEqual(actions);
  await expect(panel).toContainText("CPU 50 %");
  await expect(panel).toContainText("RAM 1.0 GB / 4.0 GB");
  await expect(panel).toContainText("Restart to load it");
  // What it costs is at the top of its panel, and in its details, but not in the list.
  await expect(panel.locator(".note.top")).toHaveText("$0.05 an hour");

  // What is opened from it is shown in the pane.
  const pane = page.locator("nsb-place-pane");
  await panel.getByRole("button", { name: "report.md" }).click();
  await expect(pane.locator("pre:visible")).toHaveText("# Shop");
  // A secret by its name, beside the variables and not among them.
  await expect(panel.locator("[data-section=secrets] .nm")).toHaveText("API_KEY");
  await expect(panel.locator("[data-section=variables]")).toContainText("No variables in this sandbox.");
  await expect(panel.getByRole("toolbar", { name: "Sandbox actions" })).toHaveCount(0);

  // Another conversation ends what the agent does, so it is asked first.
  const asked = () => page.evaluate(() => (window.__NSB_ADDON_TERMINAL__ ?? []).join("|"));
  await panel.getByRole("button", { name: "Switch claude-1a2b3c4d to Fix the cart" }).click();
  await expect(page.getByRole("alertdialog", { name: "Continue “Fix the cart”?" })).toBeVisible();
  expect(await asked()).toBe("open lab/a1");
  await page.locator("nsb-workspace nsb-dialog.confirm").getByRole("button", { name: "Continue" }).click();
  await expect.poll(asked).toBe("open lab/a1|close|open lab/a1 s1");
  await panel.getByRole("button", { name: "Delete Fix the cart" }).click();
  await panel.locator("nsb-dialog.confirm").getByRole("button", { name: "Delete" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_ACTS__)).toEqual(["lab/a1 forget s1"]);
  await panel.getByRole("button", { name: "Restart claude-1a2b3c4d" }).click();
  await expect(page.getByRole("alertdialog", { name: "Restart claude-1a2b3c4d?" })).toBeVisible();
});

test("the_changed_files_of_a_places_sandbox_are_in_its_panel_and_a_diff_beside_it", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: [...ALL, ...READS] })));
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Open terminal of claude-1a2b3c4d" }).click();
  const pane = page.locator("nsb-place-pane");
  const panel = page.locator("nsb-place-panel");
  const screen = panel.locator("nsb-place-changes");
  const asked = () => page.evaluate(() => (window.__NSB_ADDON_TERMINAL__ ?? []).join("|"));
  await expect.poll(asked).toBe("open lab/a1");

  // Its repository's row opens the list: the repository, its branch and the files.
  await panel.locator(".brow .bmain").click();
  await expect(screen.getByRole("heading", { name: "Changes" })).toBeVisible();
  await expect(panel.getByRole("button", { name: /^Sessions/ })).toBeHidden();
  await expect(screen.getByRole("region", { name: "shop" })).toContainText("⎇ lab/one");
  const file = screen.getByRole("button", { name: /cart\.ts/ });
  await expect(file).toContainText("+2 −1");
  await expect(file.getByLabel("Changed")).toHaveText("M");

  // A file's diff is beside the panel; what git wrote is text, never markup.
  await file.click();
  await expect(file).toHaveAttribute("aria-pressed", "true");
  await expect(pane.locator("pre:visible .del")).toHaveText("-old <b>line</b>\n");
  await expect(pane.locator("pre:visible .add")).toHaveCount(2);
  await expect(pane.locator("nsb-place-terminal")).toBeHidden();
  await expect(pane.locator('.vw[aria-pressed="true"]')).toHaveCount(0);
  // Back, a second click, Esc and a view close it. The terminal kept its connection.
  await pane.getByRole("button", { name: "Back" }).click();
  await expect(pane.locator("nsb-place-terminal")).toBeVisible();
  await expect(file).toBeFocused();
  await expect(file).toHaveAttribute("aria-pressed", "false");
  await file.click();
  await expect(pane.locator("pre:visible")).toBeVisible();
  await file.click();
  await expect(pane.locator("nsb-place-terminal")).toBeVisible();
  await file.click();
  await page.keyboard.press("Escape");
  await expect(pane.locator("nsb-place-terminal")).toBeVisible();
  await expect(screen).toBeVisible();
  await file.click();
  await pane.getByRole("button", { name: "Logs", exact: true }).click();
  await expect(pane.locator("pre:visible")).toHaveText("the lab started\n");
  await expect(file).toHaveAttribute("aria-pressed", "false");
  expect(await asked()).toBe("open lab/a1");

  // Esc goes back to the sections, and Review opens the same list.
  await file.focus();
  await page.keyboard.press("Escape");
  await expect(screen).toHaveCount(0);
  await expect(panel.getByRole("button", { name: /^Sessions/ })).toBeVisible();
  await panel.getByRole("button", { name: "Review changes" }).click();
  await expect(file).toBeVisible();
  await screen.getByRole("button", { name: "Back to the sandbox panel" }).click();
  await expect(screen).toHaveCount(0);
});

test("a_places_pane_stands_beside_this_computers", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: ALL })));
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Open terminal of claude-1a2b3c4d" }).click();
  const here = page.locator("nsb-pane:not([hidden])");
  const away = page.locator("nsb-place-pane:not([hidden])");
  await expect(away).toHaveCount(1);
  await expect(here).toHaveCount(0);
  const before = await page.locator("nsb-pane").count();
  expect(before).toBeGreaterThan(0);

  await page.locator("nsb-ws-bar").getByRole("button", { name: "Grid" }).click();
  await expect(here).not.toHaveCount(0);
  await expect(away).toHaveCount(1);
  await away.getByRole("button", { name: "Zoom" }).click();
  await expect(here).toHaveCount(0);
  await away.getByRole("button", { name: "Unzoom" }).click();
  await expect(here).not.toHaveCount(0);

  // The panel follows the pane that is clicked.
  await expect(page.locator("nsb-place-panel")).toBeVisible();
  await here.first().click({ position: { x: 200, y: 200 } });
  await expect(page.locator("nsb-place-panel")).toHaveCount(0);
  await expect(page.locator("nsb-ws-drawer")).toBeVisible();

  // Closing it closes none of this computer's.
  await away.getByRole("button", { name: "Close" }).click();
  await expect(away).toHaveCount(0);
  await expect(page.locator("nsb-pane")).toHaveCount(before);
});

test("a_new_sandbox_in_a_place_gets_volumes_and_opens", async ({ page }) => {
  await page.addInitScript((v) => {
    window.__NSB_ADDON__ = v;
    window.__NSB_ADDON_MADE__ = "a9";
  }, withPlace(null));
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Launch agent", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await sheet.getByRole("radio", { name: "Acme Lab" }).click();
  const launch = sheet.getByRole("button", { name: "Launch", exact: true });
  const add = async (name: string | RegExp) => {
    await sheet.getByRole("combobox", { name: "Extra volume" }).click();
    await page.getByRole("option", { name }).click();
  };
  await add("data");
  const path = sheet.getByRole("textbox", { name: "Folder in the sandbox for data" });
  await expect(path).toHaveValue("/data");
  await path.fill("data");
  await expect(sheet).toContainText("Type a full path such as /data.");
  await refuses(sheet, launch, "data: Type a full path such as /data.");
  await path.fill("/files");
  // One that somebody writes to can only be read.
  await add(/^docs/);
  await expect(sheet).toContainText("this agent can only read it");
  await expect(launch).toBeEnabled();
  await launch.click();
  const creates = () => page.evaluate(() => window.__NSB_ADDON_CREATES__ ?? []);
  await expect.poll(async () => (await creates()).length).toBe(1);
  expect((await creates())[0].wanted.extras).toEqual([
    { name: "data", path: "/files", readonly: false },
    { name: "docs", path: "/data", readonly: true }
  ]);
  await page.evaluate(() => window.__NSB_ADDON_ANSWER__?.(null));
  await expect(sheet).toBeHidden();
  // The place lists it a moment later.
  await show(page, withPlace(null, box({ id: "a9", name: "lab-nine" })));
  await expect(page.locator('nsb-place-pane[data-key="lab/a9"], nsb-place-pane').first()).toContainText("lab-nine");
});

test("a_start_in_a_place_shows_its_steps_as_one_here_does", async ({ page }) => {
  const step = (id: string, label: string, state: "pending" | "active" | "done" | "failed", detail: string | null = null) =>
    ({ id, label, state, started_ms: state === "pending" ? null : Date.now() - 5000, elapsed_ms: state === "done" || state === "failed" ? 1200 : null, detail, bytes_done: null, bytes_total: null });
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: ALL })));
  await openScreen(page, "sb");
  await page.locator('nsb-sandboxes tr[data-name="lab/a1"]').getByRole("button", { name: "Open terminal of" }).click();
  const pane = page.locator("nsb-place-pane");

  const machine = step("machine", "Finding a machine", "done");
  await show(page, withPlace(null, box({ state: "starting", can: ["remove"], steps: [machine, step("image", "Getting the image", "active"), step("agent", "Preparing the agent", "pending")] })));
  const steps = pane.locator(".st");
  // Its agent and its name, every step in order, and the running one counts its time.
  await expect(pane.getByRole("heading", { name: "Starting Claude" })).toBeVisible();
  await expect(pane.locator(".top .who")).toHaveText("claude-1a2b3c4d");
  await expect(steps).toHaveCount(3);
  await expect(steps.nth(2)).not.toHaveClass(/now|done|fail/);
  await expect(pane.getByRole("status")).toHaveText("Starting Claude. Getting the image");
  await expect(steps.nth(0)).toHaveText(/Finding a machine\s*1\.2 s/);
  await expect(steps.nth(1)).toHaveClass(/now/);
  const time = await steps.nth(1).locator(".t").textContent();
  await expect.poll(() => steps.nth(1).locator(".t").textContent()).not.toBe(time);

  // What the place says of a long wait is one whole line under its step.
  const wait = "No room yet. It starts by itself as soon as there is some.";
  await show(page, withPlace(null, box({ state: "starting", can: ["remove"], agent: null, steps: [step("machine", "Finding a machine", "active", wait), step("image", "Getting the image", "pending")] })));
  await expect(steps.first().locator(".det")).toHaveText(wait);
  expect(await steps.first().locator(".det").evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
  await expect(pane.getByRole("heading", { name: "Starting sandbox" })).toBeVisible();
  await expect(pane.getByRole("status")).toHaveText(`Starting sandbox. Finding a machine. ${wait}`);

  // It runs already while its last steps get it ready.
  await show(page, withPlace(null, box({ can: ["stop"], steps: [machine, step("agent", "Preparing the agent", "active")] })));
  await expect(pane.getByRole("heading", { name: "Starting Claude" })).toBeVisible();

  // One that is stopped meanwhile is no start any more.
  await show(page, withPlace(null, box({ state: "stopping", can: ["remove"], steps: [machine, step("agent", "Preparing the agent", "pending")] })));
  await expect(pane.getByRole("heading", { name: "Stopping" })).toBeVisible();
  await expect(steps).toHaveCount(0);

  // A failed one says why, before the terminal that is there all the same.
  const code = step("code", "Copying the code", "failed", "the repository can't be read");
  await show(page, withPlace(null, box({ can: ["retry", ...ALL], steps: [machine, code] })));
  await expect(pane.getByRole("heading", { name: "Could not start" })).toBeVisible();
  await expect(steps).toHaveCount(2);
  await expect(steps.nth(1)).toContainText(/the repository can't be read/i);
  await pane.getByRole("button", { name: "Retry" }).click();
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_ACTS__ ?? [])).toEqual(["lab/a1 retry"]);
  await pane.getByRole("button", { name: "Show terminal" }).click();
  await expect(pane.locator("nsb-place-terminal")).toBeVisible();

  // One that ended says so, with its log a click away.
  await show(page, withPlace(null, box({ state: "error", problem: "No machine has room for it", can: ["logs", "remove"], steps: [] })));
  await expect(pane.getByRole("status")).toContainText("No machine has room for it");
  await pane.getByRole("button", { name: "Show log" }).click();
  await expect(pane.locator("pre:visible")).toHaveText("the lab started\n");
});

test("a_pull_request_is_made_from_a_places_sandbox", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: [...ALL, "pull_request"] })));
  await page.addInitScript(() => (window.__NSB_ADDON_PR__ = { problem: "The pull request is made under your own name. Acme Lab needs your login for it." }));
  await openScreen(page, "sb");
  await page.locator('nsb-sandboxes tr[data-name="lab/a1"]').getByRole("button", { name: "Open terminal of" }).click();
  const panel = page.locator("nsb-place-panel");
  await panel.getByRole("button", { name: "Create PR" }).click();
  const dialog = page.locator("nsb-place-pr-dialog");

  // Without a login there is only the way to it; what it holds is read again when the window is back.
  await expect(dialog.getByRole("note")).toContainText("needs your login");
  await expect(dialog.getByRole("button", { name: "Create PR" })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Give login" }).click();
  expect(await page.evaluate(() => window.__NSB_ADDON_CHOSEN__)).toEqual(["login-0"]);
  await page.evaluate(() => {
    window.__NSB_ADDON_PR__ = {};
    window.dispatchEvent(new Event("focus"));
  });

  await expect(dialog).toContainText("Acme Lab pushes to a new branch in git.example.test/acme/shop as dana and opens a pull request into main.");
  // What an agent wrote in a commit is text, never markup.
  await expect(dialog.getByRole("listitem").first()).toHaveText("Add a <b>cart</b>");
  await expect(dialog.getByRole("textbox", { name: "Title" })).toHaveValue("Add a <b>cart</b>");
  await expect(dialog.getByRole("textbox", { name: "Author", exact: true })).toHaveValue("Dana");
  const create = dialog.getByRole("button", { name: "Create PR" });
  await create.click();
  await expect(dialog.getByRole("textbox", { name: "Commit message" })).toHaveAttribute("aria-invalid", "true");
  expect(await page.evaluate(() => window.__NSB_ADDON_PRS__ ?? [])).toEqual([]);

  await dialog.getByRole("textbox", { name: "Commit message" }).fill("Round the total");
  await dialog.getByRole("textbox", { name: "Title" }).fill("A cart");
  await dialog.getByRole("textbox", { name: "New branch" }).fill("agent/cart");
  if (process.env.PR_PICTURE) await page.screenshot({ path: `${process.env.PR_PICTURE}/place-create-pr.png` });
  await page.evaluate(() => (window.__NSB_ADDON_REFUSES__ = "The repository already has a branch with the new name."));
  await create.click();
  await expect(dialog.getByRole("alert")).toHaveText("The repository already has a branch with the new name.");
  await dialog.getByRole("textbox", { name: "New branch" }).fill("agent/cart-2");
  await create.click();
  await expect(create).toBeHidden();
  const sent = await page.evaluate(() => window.__NSB_ADDON_PRS__?.at(-1));
  expect(sent).toEqual({ repository: "shop", branch: "agent/cart-2", title: "A cart", text: "", draft: false, commit: { message: "Round the total", name: "Dana", email: "dana@example.test" } });
  await expect(page.getByText("Pull request created for agent/cart-2")).toBeVisible();

  // It is known now: the panel opens it, and the Changes screen sends more to it.
  await expect(panel.getByRole("button", { name: "Open PR #7" })).toBeVisible();
  await expect(panel.getByRole("button", { name: "Create PR" })).toHaveCount(0);
  await page.locator("nsb-toaster nsb-toast, nsb-app-toaster nsb-toast").getByRole("button", { name: "Dismiss" }).click();
  await panel.getByRole("button", { name: "Review changes" }).click();
  await panel.getByRole("button", { name: "Push more" }).click();
  await expect(dialog).toContainText("Pull request #7 gets the new commits.");
  await dialog.getByRole("checkbox").click();
  await expect(dialog.getByRole("note")).toHaveText("There is nothing new to send.");
  await expect(dialog.getByRole("button", { name: "Push" })).toBeDisabled();
});

test("no_pull_request_is_offered_where_a_place_makes_none", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null, box({ can: ALL })));
  await openScreen(page, "sb");
  await page.locator('nsb-sandboxes tr[data-name="lab/a1"]').getByRole("button", { name: "Open terminal of" }).click();
  const panel = page.locator("nsb-place-panel");
  await expect(panel.getByRole("button", { name: /shop/ })).toBeVisible();
  await expect(panel.getByRole("button", { name: "Create PR" })).toHaveCount(0);
});

test("a_time_of_ones_own_in_a_place", async ({ page }) => {
  await page.addInitScript((v) => (window.__NSB_ADDON__ = v), withPlace(null));
  await page.addInitScript(() => (window.__NSB_ADDON_TIMES__ = true));
  await openScreen(page, "sb");
  await page.locator("nsb-sandboxes").getByRole("button", { name: "Launch agent", exact: true }).click();
  const sheet = page.getByRole("dialog", { name: "Launch an agent" });
  await sheet.getByRole("radio", { name: "Acme Lab" }).click();
  await sheet.getByRole("radio", { name: "Own time" }).click();
  const [hours, minutes] = [sheet.getByRole("spinbutton", { name: "Hours" }), sheet.getByRole("spinbutton", { name: "Minutes" })];
  await hours.fill("3");
  await expect(sheet.getByRole("alert")).toHaveText("Type 5 minutes to 2 h.");
  await hours.fill("1");
  await minutes.fill("45");
  await expect(sheet.getByRole("alert")).toHaveCount(0);
  const [h, m] = [await hours.boundingBox(), await minutes.boundingBox()];
  expect(h && m && Math.abs(h.y - m.y) < 1 && m.x > h.x, "beside each other").toBe(true);
  await expect.poll(() => page.evaluate(() => window.__NSB_ADDON_FORMS__?.at(-1)?.values)).toMatchObject({ time: "own", hours: "1", minutes: "45" });
});
