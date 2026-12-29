// The unified toolbar (Variant A of design/sketches/toolbar-variants.html):
// bar order, the project menu (rows, keyboard, Esc, outside click), the split
// New sandbox menu and the notifications bell. IPC through the test stub.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import { resetWindow } from "./support/window";
import { setPlatform } from "./fixtures";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";

vi.mock("@tauri-apps/api/window", async () => (await import("./support/window")).windowModule());
// The bell's store follows `app://notice`; here notices are added directly.
vi.mock("../src/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../src/ipc/client")>()),
  onNotice: async () => () => {},
  startupNotices: async () => []
}));

await import("../src/components/nsb-titlebar");
await import("../src/components/nsb-split-button");
const { NsbProjectSwitch, menuItems } = await import("../src/components/nsb-project-switch");
const { filterProjects, projectDetail, sandboxesLabel } = await import("../src/components/nsb-project-menu");
const { navIndex } = await import("../src/components/toolbar.styles");
const { noticeStore } = await import("../src/notices");

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

const CODE = "/Users/me/code";

function row(name: string, project: string | null): SandboxRow {
  return { name, image: "img", agent: null, model: null, state: "running", overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project, branch: null, labels: {}, started_at_ms: 0 };
}

async function mountBar() {
  const bar = document.createElement("nsb-titlebar");
  document.body.append(bar);
  await bar.updateComplete;
  return bar;
}

/** The Workspace's project button with its menu. */
async function mountSwitch(): Promise<InstanceType<typeof NsbProjectSwitch>> {
  const bar = document.createElement("nsb-project-switch");
  bar.pill = { path: `${CODE}/nanosandbox`, name: "nanosandbox", branch: "main" };
  bar.recent = [`${CODE}/nanosandbox`, `${CODE}/webshop`, `${CODE}/docs-site`].map((path, i) => ({ path, last_used_ms: 1000 - i }));
  bar.sandboxes = [row("a", `${CODE}/nanosandbox`), row("b", `${CODE}/nanosandbox`), row("c", `${CODE}/nanosandbox`), row("d", `${CODE}/webshop`)];
  document.body.append(bar);
  await bar.updateComplete;
  return bar;
}

async function openMenu(bar: InstanceType<typeof NsbProjectSwitch>): Promise<Lit> {
  await bar.toggleMenu();
  await bar.updateComplete;
  const menu = bar.shadowRoot?.querySelector<Lit>("nsb-project-menu");
  if (!menu) throw new Error("no project menu");
  await menu.updateComplete;
  return menu;
}

function rows(menu: Lit): string[] {
  return [...(menu.shadowRoot?.querySelectorAll('[role="menuitem"]') ?? [])].map((b) => (b.textContent ?? "").replace(/\s+/g, " ").trim());
}

function key(target: Element | null | undefined, k: string, shift = false): void {
  target?.dispatchEvent(new KeyboardEvent("keydown", { key: k, shiftKey: shift, bubbles: true, composed: true, cancelable: true }));
}

describe("toolbar", () => {
  beforeEach(() => {
    setPlatform("mac");
    resetWindow();
    noticeStore.reset();
    stubIpc({
      project_pills: (args) =>
        (args.paths as string[]).map((path) => ({ path, name: path.split("/").pop() ?? path, branch: path.endsWith("/webshop") ? "dev" : path.endsWith("docs-site") ? null : "main" }))
    });
  });
  afterEach(() => {
    clearIpc();
    document.body.replaceChildren();
  });

  it("lays_out_the_bar_in_the_sketch_order", async () => {
    const bar = await mountBar();
    const parts = [...(bar.shadowRoot?.children ?? [])].filter((c) => c.tagName !== "STYLE").map((c) => c.className || c.tagName.toLowerCase());
    expect(parts).toEqual(["side", "search", "side"]);
    const side = (i: number) => [...(bar.shadowRoot?.querySelectorAll(".side")[i]?.children ?? [])].map((c) => c.className || c.tagName.toLowerCase());
    expect([side(0), side(1)]).toEqual([
      ["nsb-window-controls", "drag"],
      ["drag", "nsb-notifications"]
    ]);
    // Empty space drags the window; controls do not.
    const drag = [...(bar.shadowRoot?.querySelectorAll("[data-tauri-drag-region]") ?? [])].map((e) => e.className);
    expect(drag).toEqual(["drag", "drag"]);
    const search = bar.shadowRoot?.querySelector(".search");
    expect(search?.querySelector(".kbd")?.textContent).toBe("⌘K");
  });

  it("project_menu_lists_counts_branches_and_navigates_by_keyboard", async () => {
    const bar = await mountSwitch();
    const picked: (string | null)[] = [];
    bar.addEventListener("nsb-select-project", (e) => picked.push((e as CustomEvent<string | null>).detail));
    const menu = await openMenu(bar);
    expect(ipcCalls.filter((c) => c.startsWith("project_"))).toEqual(["project_pills"]);
    expect(rows(menu)).toEqual(["All projects4 sandboxes", "nanosandbox⎇ main · 3", "webshop⎇ dev · 1", "docs-site—", "Open folder⌘O"]);
    expect(menu.shadowRoot?.querySelector(".gl")?.textContent).toBe("Recent");
    // The selected project is marked; focus starts in the filter.
    expect(menu.shadowRoot?.querySelector(".it.on")?.textContent).toContain("nanosandbox");
    // The kit filter field: its inner input (keys bubble out of it).
    const field = menu.shadowRoot?.querySelector("nsb-text-field");
    const input = field?.shadowRoot?.querySelector("input");
    expect(menu.shadowRoot?.activeElement).toBe(field);
    // ↓ from the selected row → webshop; Tab stays inside (next row); ⇧Tab back; Enter picks.
    key(input, "ArrowDown");
    await menu.updateComplete;
    expect(menu.shadowRoot?.querySelector(".it.act")?.textContent).toContain("webshop");
    key(input, "Tab");
    await menu.updateComplete;
    expect(menu.shadowRoot?.querySelector(".it.act")?.textContent).toContain("docs-site");
    key(input, "Tab", true);
    await menu.updateComplete;
    key(input, "Enter");
    await bar.updateComplete;
    expect(picked).toEqual([`${CODE}/webshop`]);
    expect(bar.shadowRoot?.querySelector("nsb-project-menu")).toBeNull();
  });

  it("project_menu_filters_and_closes_on_escape_or_outside_click", async () => {
    const bar = await mountSwitch();
    let menu = await openMenu(bar);
    const input = menu.shadowRoot?.querySelector("nsb-text-field")?.shadowRoot?.querySelector("input");
    if (!input) throw new Error("no filter");
    input.value = "WEBS";
    input.dispatchEvent(new Event("input"));
    await menu.updateComplete;
    expect(rows(menu)).toEqual(["All projects4 sandboxes", "webshop⎇ dev · 1", "Open folder⌘O"]);
    // ↑ from the first row wraps to Open folder
    const opened: string[] = [];
    bar.addEventListener("nsb-open-folder", () => opened.push("open"));
    key(input, "Home");
    key(input, "ArrowUp");
    key(input, "Enter");
    await bar.updateComplete;
    expect(opened).toEqual(["open"]);
    // Esc closes and gives focus back to the pill.
    menu = await openMenu(bar);
    key(menu.shadowRoot?.querySelector("nsb-text-field")?.shadowRoot?.querySelector("input"), "Escape");
    await bar.updateComplete;
    expect(bar.open).toBe(false);
    expect(bar.shadowRoot?.activeElement?.className).toBe("proj");
    // An outside click closes it.
    await openMenu(bar);
    bar.shadowRoot?.querySelector<HTMLElement>(".backdrop")?.click();
    await bar.updateComplete;
    expect(bar.shadowRoot?.querySelector("nsb-project-menu")).toBeNull();
  });

  it("split_button_opens_new_sandbox_or_import", async () => {
    const split = document.createElement("nsb-split-button");
    document.body.append(split);
    await split.updateComplete;
    const fired: string[] = [];
    for (const name of ["nsb-new-agent", "nsb-import"]) split.addEventListener(name, () => fired.push(name));
    const root = split.shadowRoot;
    root?.querySelector<HTMLButtonElement>(".btn.main")?.click();
    const main = root?.querySelector(".btn.main");
    expect(main?.textContent?.trim()).toBe("New sandbox");
    expect(main?.querySelector("svg")).not.toBeNull();
    const more = root?.querySelector<HTMLButtonElement>(".btn.more");
    more?.click();
    await vi.waitFor(() => expect(root?.querySelector('[role="menu"]')).not.toBeNull());
    const items = () => [...(root?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') ?? [])];
    expect(items().map((b) => b.textContent?.replace(/\s+/g, " ").trim())).toEqual(["New sandbox⌘N", "Import sandbox.yml"]);
    expect(more?.getAttribute("aria-expanded")).toBe("true");
    // Keyboard: focus starts on the first item, ↓ moves, Enter (a click) picks.
    await vi.waitFor(() => expect(root?.activeElement).toBe(items()[0]));
    key(items()[0], "ArrowDown");
    expect(root?.activeElement).toBe(items()[1]);
    items()[1]?.click();
    await split.updateComplete;
    expect(root?.querySelector('[role="menu"]')).toBeNull();
    more?.click();
    await vi.waitFor(() => expect(items().length).toBe(2));
    items()[0]?.click();
    expect(fired).toEqual(["nsb-new-agent", "nsb-import", "nsb-new-agent"]);
    // Esc closes and returns focus to ▾.
    more?.click();
    await vi.waitFor(() => expect(root?.activeElement).toBe(items()[0]));
    key(items()[0], "Escape");
    await split.updateComplete;
    expect(root?.querySelector('[role="menu"]')).toBeNull();
    await vi.waitFor(() => expect(root?.activeElement).toBe(more));
  });

  it("bell_shows_an_unread_badge_and_the_notice_history", async () => {
    const bar = await mountBar();
    const bell = bar.shadowRoot?.querySelector<Lit>("nsb-notifications");
    const root = bell?.shadowRoot;
    expect(root?.querySelector(".badge")).toBeNull();
    noticeStore.background("Cleaned up 1 leftover project clone");
    noticeStore.background("Cleaned up 1 leftover project clone");
    noticeStore.notify({ tone: "error", title: "Could not attach claude-a3f9c1", detail: "The runtime did not answer in time. Try again.", raw: "RuntimeUnavailable: timed out: attach" });
    await bell?.updateComplete;
    expect(root?.querySelector(".badge")).not.toBeNull();
    expect(root?.querySelector(".bell")?.getAttribute("aria-label")).toBe("Notifications (2 unread)");
    root?.querySelector<HTMLButtonElement>(".bell")?.click();
    await bell?.updateComplete;
    // Cards, newest first (an error waits on the user: accent rail); opening marks them read.
    const notes = [...(root?.querySelectorAll(".n") ?? [])].map((n) => [n.className.trim(), n.querySelector("p")?.textContent, n.querySelector(".d")?.textContent, n.querySelector("code")?.textContent]);
    expect(notes).toEqual([
      ["n error need", "Could not attach claude-a3f9c1", "The runtime did not answer in time. Try again.", "RuntimeUnavailable: timed out: attach"],
      ["n info", "Cleaned up 1 leftover project clone", undefined, undefined]
    ]);
    expect(root?.querySelector(".badge")).toBeNull();
    expect(noticeStore.unread).toBe(0);
    key(root?.querySelector(".menu"), "Escape");
    await bell?.updateComplete;
    expect(root?.querySelector(".menu")).toBeNull();
    // An empty history says so.
    noticeStore.reset();
    const fresh = document.createElement("nsb-notifications");
    document.body.append(fresh);
    await fresh.updateComplete;
    fresh.shadowRoot?.querySelector<HTMLButtonElement>(".bell")?.click();
    await fresh.updateComplete;
    expect(fresh.shadowRoot?.querySelector(".empty")?.textContent).toBe("No notifications yet.");
  });

  // notifications-variants.html option B: action cards.
  it("bell_cards_show_the_subject_link_and_actions_and_dismiss", async () => {
    const bar = await mountBar();
    const bell = bar.shadowRoot?.querySelector<Lit>("nsb-notifications");
    const root = bell?.shadowRoot;
    const opened: string[] = [];
    const url = "https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%3A%2F%2Fcodeassist";
    noticeStore.notify({ tone: "success", title: "Killed", subject: "goose-e612fa68", detail: "Teardown skipped." });
    noticeStore.notify({ tone: "info", title: "Sign-in link detected", subject: "gemini", link: url, action: { label: "Open in browser", run: () => opened.push(url) } });
    noticeStore.notify({ tone: "success", title: "Killed", subject: "codex-d794b80f" });
    root?.querySelector<HTMLButtonElement>(".bell")?.click();
    await bell?.updateComplete;
    const cards = () => [...(root?.querySelectorAll<HTMLElement>(".n") ?? [])];
    // The one that waits on the user comes first; then newest first.
    expect(cards().map((c) => [c.querySelector("p")?.textContent, c.querySelector(".chip")?.textContent, c.classList.contains("need")])).toEqual([
      ["Sign-in link detected", "gemini", true],
      ["Killed", "codex-d794b80f", false],
      ["Killed", "goose-e612fa68", false]
    ]);
    expect(root?.querySelector(".head")?.textContent?.replace(/\s+/g, " ").trim()).toBe("Notifications3 this session Clear all");
    // The link is one line with the full URL as its tooltip; its action and Copy link.
    const sign = cards()[0];
    expect([sign?.querySelector(".url span")?.textContent, sign?.querySelector(".url")?.getAttribute("title")]).toEqual([url, url]);
    expect([...(sign?.querySelectorAll(".acts button") ?? [])].map((b) => b.textContent?.trim())).toEqual(["Open in browser", "Copy link"]);
    sign?.querySelector<HTMLButtonElement>(".acts .run")?.click();
    expect(opened).toEqual([url]);
    const written: string[] = [];
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (t: string) => void written.push(t) } });
    sign?.querySelector<HTMLButtonElement>(".acts .copy")?.click();
    await vi.waitFor(() => expect(written).toEqual([url]));
    await bell?.updateComplete;
    expect(cards()[0]?.querySelector(".acts .copy")?.textContent?.trim()).toBe("Copied");
    // A card without a link or action has no button row.
    expect(cards()[1]?.querySelector(".acts")).toBeNull();
    // × drops one card; Clear all empties the list.
    expect(cards()[1]?.querySelector(".x")?.getAttribute("aria-label")).toBe("Dismiss: Killed");
    cards()[1]?.querySelector<HTMLButtonElement>(".x")?.click();
    await bell?.updateComplete;
    expect(cards().map((c) => c.querySelector(".chip")?.textContent)).toEqual(["gemini", "goose-e612fa68"]);
    // Tab cycles through the popover's buttons and never leaves it.
    const buttons = [...(root?.querySelectorAll<HTMLButtonElement>(".menu button") ?? [])];
    buttons[buttons.length - 1]?.focus();
    key(root?.querySelector(".menu"), "Tab");
    expect(root?.activeElement).toBe(buttons[0]);
    key(root?.querySelector(".menu"), "Tab", true);
    expect(root?.activeElement).toBe(buttons[buttons.length - 1]);
    root?.querySelector<HTMLButtonElement>(".head .clear")?.click();
    await bell?.updateComplete;
    expect(noticeStore.items).toEqual([]);
    expect(root?.querySelector(".empty")?.textContent).toBe("No notifications yet.");
    expect(root?.querySelector(".head .clear")).toBeNull();
  });

  it("formats_rows_and_wraps_keyboard_moves", () => {
    expect([projectDetail("main", 3), projectDetail("dev", 0), projectDetail(null, 2), projectDetail(null, 0)]).toEqual(["⎇ main · 3", "⎇ dev", "2", "—"]);
    expect([sandboxesLabel(1), sandboxesLabel(4)]).toEqual(["1 sandbox", "4 sandboxes"]);
    const items = menuItems(["/a/app", "/b/web"], new Map([["/a/app", "main"]]), [row("x", "/a/app"), row("y", null)]);
    expect(items).toEqual([
      { path: "/a/app", name: "app", detail: "⎇ main · 1" },
      { path: "/b/web", name: "web", detail: "—" }
    ]);
    expect(filterProjects(items, " WE ").map((i) => i.name)).toEqual(["web"]);
    expect(filterProjects(items, "/a/").map((i) => i.name)).toEqual(["app"]);
    expect([navIndex("ArrowDown", false, 2, 3), navIndex("ArrowUp", false, 0, 3), navIndex("Tab", true, 1, 3), navIndex("End", false, 0, 3), navIndex("x", false, 0, 3)]).toEqual([0, 2, 0, 2, null]);
  });
});
