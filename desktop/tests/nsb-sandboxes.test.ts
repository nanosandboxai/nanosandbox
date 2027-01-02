import { describe, expect, it, vi } from "vitest";
import type { AddOnPlace } from "../src/ipc/bindings/AddOnPlace";
import type { AddOnSandbox } from "../src/ipc/bindings/AddOnSandbox";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";

const ipc = vi.hoisted(() => ({
  actions: [] as [string, string][],
  /** `name:action` the stub refuses. */
  fail: "" as string,
  /** When set, `sandboxAction` waits for it before answering. */
  hold: null as Promise<void> | null,
  follows: [] as [string, number | null][],
  /** What was asked of places' sandboxes, and the one that refuses. */
  away: [] as string[],
  awayFail: "" as string,
  /** `sandboxes_drawer_width_set` widths, in order. */
  widths: [] as number[],
  /** What `sandboxes_drawer_width_get` answers. */
  savedWidth: 440
}));

const SAVED = "Its last save brought its commits to the project as refs/nanosb/a1 (commit 0123abcd), but not the files git ignores.";
vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    sandboxAction: async (name: string, action: string) => {
      ipc.actions.push([name, action]);
      if (ipc.hold) await ipc.hold;
      if (`${name}:${action}` === ipc.fail) throw { code: "Conflict", message: `invalid_state: sandbox '${name}' is busy` };
    },
    addonAct: async (place: string, sandbox: string, act: string) => {
      ipc.away.push(`${place}/${sandbox} ${act}`);
      if (`${place}/${sandbox}` === ipc.awayFail) throw { code: "Internal", message: "Not now." };
    },
    sandboxSaveWork: async (name: string) => {
      ipc.actions.push([name, "save-work"]);
    },
    sandboxStopAndRemove: async (name: string, keepClones = false) => {
      ipc.actions.push([name, keepClones ? "remove-keeping-clones" : "stop-and-remove"]);
      if (`${name}:save` === ipc.fail && !keepClones) throw { code: "SaveFailed", message: `${name} is stopped, but its project work could not be saved: disk full.` };
      if (`${name}:unsaved` === ipc.fail && !keepClones) throw { code: "UnsavedWork", message: "Its work is not all in the project (no progress for 20 s)." };
      if (`${name}:stuck` === ipc.fail && !keepClones) throw { code: "UnsavedWorkStuck", message: "Its work is not all in the project (the changes in tools could not be committed). Fix that in the sandbox, then stop it to save its work." };
      if (`${name}:saved` === ipc.fail && !keepClones) throw { code: "SavedWork", message: SAVED };
      if (`${name}:stop-and-remove` === ipc.fail) throw { code: "Conflict", message: `${name} is still stopping, so it was not removed. Try again in a moment.` };
    },
    // The core's answer: only `web` has a clone to save.
    sandboxesProjectWork: async (names: string[]) => names.filter((n) => n === "web"),
    logsFollow: async (sandbox: string, _cursor: string | null, _on: unknown, tail: number | null = null) => {
      ipc.follows.push([sandbox, tail]);
      return { id: ipc.follows.length };
    },
    logsStop: async () => {},
    logsRecent: async () => ({ lines: [], source: "file" }),
    sandboxLastRun: async () => null,
    sandboxDetails: async () => ({ cpus: 2, memory_mb: 2048, timeout_secs: 0, workdir: null, ports: [], home: null }),
    sandboxesDrawerWidthGet: async () => ipc.savedWidth,
    sandboxesDrawerWidthSet: async (width: number) => {
      ipc.widths.push(width);
      return Math.min(720, Math.max(420, width));
    }
  };
});

const { NsbSandboxes, SPARK_SAMPLES, sparkHeight } = await import("../src/components/nsb-sandboxes");
const { applyPatch, filterRows, runningCount } = await import("../src/sandboxes");
const { noticeStore } = await import("../src/notices");

function row(name: string, state: SandboxRow["state"], over: Partial<SandboxRow> = {}): SandboxRow {
  return {
    name,
    image: "node:22-alpine",
    agent: null,
    model: null,
    state,
    overdue: false, saving_bytes: null, ends_with_run: null,
    exit_code: null,
    ports: [],
    project_id: null, folders: [], project: null,
    branch: null,
    started_at_ms: null,
    labels: {},
    ...over
  };
}

async function mount(rows: SandboxRow[], capabilities: string[] = ["lifecycle"]) {
  const el = document.createElement("nsb-sandboxes") as InstanceType<typeof NsbSandboxes>;
  el.rows = rows;
  el.capabilities = capabilities;
  document.body.append(el);
  await el.updateComplete;
  return el;
}

function names(el: HTMLElement): string[] {
  return [...(el.shadowRoot?.querySelectorAll("tbody tr td:nth-child(2) b") ?? [])].map((b) => b.textContent ?? "");
}

function click(el: HTMLElement, selector: string, text?: string): void {
  const nodes = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(selector) ?? [])];
  const node = text ? nodes.find((n) => n.textContent?.trim() === text) : nodes[0];
  if (!node) throw new Error(`no ${selector} ${text ?? ""}`);
  node.click();
}


/** The view's confirm (the kit's danger dialog). */
function confirmDialog(el: Element): (HTMLElement & { open: boolean; heading: string; tone: string }) | null {
  return el.shadowRoot?.querySelector("nsb-dialog.confirm") ?? null;
}

function press(el: Element, text: string): void {
  const b = [...(confirmDialog(el)?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((n) => n.textContent?.trim() === text);
  if (!b) throw new Error(`no ${text} in the question`);
  b.click();
}

/** A sandbox of a place, and the place. */
const away = (id: string, name: string, state: AddOnSandbox["state"], can: AddOnSandbox["can"] = ["remove"]): AddOnSandbox => ({
  id, name, state, can, agent: "claude", project: null, branch: null, started_ms: null, ends_ms: null, note: null, paused: false, steps: [], problem: null, facts: []
});
const lab = (...sandboxes: AddOnSandbox[]): AddOnPlace => ({ id: "lab", name: "Acme Lab", icon: "plug", off: null, sandboxes });

describe("nsb-sandboxes", () => {
  it("row_action_shows_a_spinner_until_it_settles", async () => {
    ipc.actions = [];
    ipc.fail = "";
    let release!: () => void;
    ipc.hold = new Promise<void>((r) => (release = r));
    const el = await mount([row("old", "stopped", { exit_code: 0 })], ["lifecycle", "restart"]);
    const btns = () => [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>(".rowact button") ?? [])];
    const restart = () => btns().find((b) => b.getAttribute("aria-label")?.startsWith("Restart") || b.getAttribute("aria-label")?.startsWith("Restarting"))!;
    expect(restart().querySelector("nsb-progress")).toBeNull();
    restart().click();
    await el.updateComplete;
    expect(restart().getAttribute("aria-label")).toBe("Restarting old");
    expect(restart().getAttribute("aria-busy")).toBe("true");
    expect(restart().disabled).toBe(true);
    expect(restart().querySelector("nsb-progress")).not.toBeNull();
    // The other row buttons are disabled meanwhile.
    expect(btns().every((b) => b.disabled)).toBe(true);
    release();
    await vi.waitFor(() => expect(restart().getAttribute("aria-busy")).toBeNull());
    expect(restart().querySelector("nsb-progress")).toBeNull();
    expect(restart().querySelector("svg")).not.toBeNull();
    expect(btns().every((b) => !b.disabled)).toBe(true);
    ipc.hold = null;
    el.remove();
  });

  it("row_action_spinner_ends_when_the_action_fails", async () => {
    ipc.actions = [];
    ipc.fail = "old:restart";
    let release!: () => void;
    ipc.hold = new Promise<void>((r) => (release = r));
    const el = await mount([row("old", "stopped", { exit_code: 0 })], ["lifecycle", "restart"]);
    const restart = () => el.shadowRoot!.querySelector<HTMLButtonElement>(".rowact button")!;
    restart().click();
    await el.updateComplete;
    expect(restart().getAttribute("aria-busy")).toBe("true");
    release();
    await vi.waitFor(() => expect(restart().getAttribute("aria-busy")).toBeNull());
    expect(restart().disabled).toBe(false);
    expect(noticeStore.items[0]).toMatchObject({ title: "Could not restart old" });
    ipc.hold = null;
    ipc.fail = "";
    el.remove();
  });

  it("starting_row_shows_a_spinner_with_the_status", async () => {
    const el = await mount([row("boot", "starting")]);
    const st = el.shadowRoot!.querySelector(".st")!;
    expect(st.querySelector("nsb-progress")).not.toBeNull();
    expect(st.querySelector(".dot")).toBeNull();
    expect(st.textContent).toContain("Starting");
    // Kill stays available.
    expect(el.shadowRoot!.querySelector('.rowact button[aria-label="Kill boot"]')).not.toBeNull();
    el.remove();
  });

  it("starting_row_offers_open_terminal", async () => {
    const el = await mount([row("boot", "starting")]);
    const labels = [...el.shadowRoot!.querySelectorAll(".rowact button")].map((b) => b.getAttribute("aria-label"));
    // Open terminal first (the pane waits for the boot), then Kill.
    expect(labels).toEqual(["Open terminal boot", "Kill boot"]);
    const opened: string[] = [];
    el.addEventListener("nsb-open-terminal", (e) => opened.push((e as CustomEvent<{ name: string }>).detail.name));
    el.shadowRoot!.querySelector<HTMLButtonElement>('.rowact button[aria-label="Open terminal boot"]')!.click();
    expect(opened).toEqual(["boot"]);
    el.remove();
  });

  it("open_terminal_stays_on_while_a_start_is_in_flight", async () => {
    ipc.actions = [];
    ipc.fail = "";
    let release!: () => void;
    ipc.hold = new Promise<void>((r) => (release = r));
    const el = await mount([row("old", "stopped", { exit_code: 0 })], ["lifecycle", "restart"]);
    el.shadowRoot!.querySelector<HTMLButtonElement>('.rowact button[aria-label="Restart old"]')!.click();
    await el.updateComplete;
    // The Restart answers only once it runs: meanwhile the row reads starting.
    el.applyPatch({ upserted: [row("old", "starting")], removed: [] });
    await el.updateComplete;
    const btn = (label: string) => el.shadowRoot!.querySelector<HTMLButtonElement>(`.rowact button[aria-label="${label}"]`)!;
    // The core's state, not the click, drives the buttons: a starting one can be killed.
    expect(btn("Open terminal old").disabled).toBe(false);
    expect(btn("Kill old").disabled).toBe(false);
    expect(btn("Kill old").getAttribute("aria-busy")).toBeNull();
    const opened: string[] = [];
    el.addEventListener("nsb-open-terminal", (e) => opened.push((e as CustomEvent<{ name: string }>).detail.name));
    btn("Open terminal old").click();
    expect(opened).toEqual(["old"]);
    release();
    ipc.hold = null;
    el.remove();
  });

  it("slash_logs_selects_the_sandbox_and_opens_its_logs_tab", async () => {
    ipc.follows = [];
    const el = await mount([row("web", "running"), row("db", "running")], ["lifecycle", "logs"]);
    await el.openLogs("db", 20);
    expect(el.selected).toBe("db");
    await vi.waitFor(() => expect(ipc.follows).toEqual([["db", 20]]));
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    expect(drawer?.tab).toBe("logs");

    await el.openLogs("gone", 5);
    await el.updateComplete;
    expect(noticeStore.items[0]).toMatchObject({ tone: "warning", title: "No logs for gone" });
    expect(noticeStore.items[0].detail).toContain("gone is not in the sandbox list");
    expect(el.selected).toBe("db");
    el.remove();
  });

  it("applies_patch_and_filters", async () => {
    const el = await mount([
      row("claude-a", "running", { agent: "claude", model: "opus-4" }),
      row("web", "running"),
      row("old", "stopped", { exit_code: 0 })
    ]);
    expect(names(el)).toEqual(["claude-a", "web", "old"]); // backend order

    // Patch: web stops, a new agent appears, old disappears.
    el.applyPatch({
      upserted: [row("web", "stopped", { exit_code: 1 }), row("goose-b", "starting", { agent: "goose" })],
      removed: ["old"]
    });
    await el.updateComplete;
    expect(names(el)).toEqual(["claude-a", "goose-b", "web"]);

    el.filter = "running";
    await el.updateComplete;
    expect(names(el)).toEqual(["claude-a"]);

    el.filter = "stopped";
    await el.updateComplete;
    expect(names(el)).toEqual(["web"]);

    el.filter = "agents";
    await el.updateComplete;
    expect(names(el)).toEqual(["claude-a", "goose-b"]);

    el.filter = "all";
    el.query = "GOOSE";
    await el.updateComplete;
    expect(names(el)).toEqual(["goose-b"]);
    expect(el.shadowRoot?.textContent).toContain("3 total · 1 running");
    el.remove();
  });

  it("pure_helpers_match_the_component", () => {
    const a = [row("b", "running"), row("a", "error")];
    const next = applyPatch(a, { upserted: [row("c", "paused")], removed: ["b"] });
    expect(next.map((r) => r.name)).toEqual(["a", "c"]);
    expect(runningCount(a)).toBe(1);
    expect(filterRows(a, "stopped", "").map((r) => r.name)).toEqual(["a"]);
    const labelled = [row("x", "running", { labels: { team: "sdk" } })];
    expect(filterRows(labelled, "all", "team=sdk")).toHaveLength(1);
  });

  it("emits_visible_running_names_for_metrics", async () => {
    const el = document.createElement("nsb-sandboxes") as InstanceType<typeof NsbSandboxes>;
    const seen: string[][] = [];
    el.addEventListener("nsb-visible-names", (e) => seen.push((e as CustomEvent<string[]>).detail));
    el.rows = [row("a", "running"), row("b", "stopped"), row("c", "running")];
    document.body.append(el);
    await el.updateComplete;
    expect(seen.at(-1)).toEqual(["a", "c"]);
    el.filter = "stopped";
    await el.updateComplete;
    expect(seen.at(-1)).toEqual([]);
    el.remove();
  });

  it("confirms_before_kill_and_disables_unsupported_actions", async () => {
    ipc.actions.length = 0;
    const el = await mount([row("a", "running")], ["lifecycle"]);
    const buttons = () => [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>(".rowact button") ?? [])];
    // Sketch `.rowact`: open, pause, kill icons (SVG, 28 px `.ib`) for a running sandbox.
    expect(buttons().map((b) => [b.className, b.querySelector("svg.i") !== null, b.textContent?.trim(), b.getAttribute("aria-label"), b.disabled])).toEqual([
      ["ib", true, "", "Open terminal a", false],
      ["ib", true, "", "Pause a", true],
      ["ib", true, "", "Kill a", false]
    ]);
    expect(buttons()[1]?.title).toBe("Pause needs a runtime with the `pause` capability");

    click(el, '.rowact button[aria-label="Kill a"]');
    await el.updateComplete;
    // The kit's danger dialog: the old wording, Cancel and the solid Kill.
    const kill = confirmDialog(el);
    expect([kill?.open, kill?.heading, kill?.tone]).toEqual([true, "Kill a?", "danger"]);
    expect([...(kill?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim())).toEqual(["Cancel", "Kill"]);
    expect(ipc.actions).toEqual([]);
    kill?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(ipc.actions).toEqual([["a", "kill"]]));
    // Closed, it keeps the last confirm's words for its leave fade (no blank flash).
    await el.updateComplete;
    expect([kill?.open, kill?.heading]).toEqual([false, "Kill a?"]);
    expect([...(kill?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim())).toEqual(["Cancel", "Kill"]);

    await vi.waitFor(() => expect(buttons()[0]?.disabled).toBe(false));
    // Open terminal opens the terminal (the shell attaches a pane).
    const opened: string[] = [];
    el.addEventListener("nsb-open-terminal", (e) => opened.push((e as CustomEvent<{ name: string }>).detail.name));
    click(el, '.rowact button[aria-label="Open terminal a"]');
    expect(opened).toEqual(["a"]);
    el.remove();

    const full = await mount([row("a", "running")], ["lifecycle", "pause"]);
    click(full, '.rowact button[aria-label="Pause a"]');
    await vi.waitFor(() => expect(ipc.actions).toContainEqual(["a", "pause"]));
    full.remove();

    const stopped = await mount([row("old", "stopped", { exit_code: 0 })], ["lifecycle"]);
    const labels = [...(stopped.shadowRoot?.querySelectorAll(".rowact button") ?? [])].map((b) => b.getAttribute("aria-label"));
    expect(labels).toEqual(["Restart old", "Delete old"]);
    expect(stopped.shadowRoot?.textContent).toContain("exited 0");
    stopped.remove();
  });

  // Sketch screen 2: page head, filter field + segmented control, 8 columns, sparkline.
  it("renders_the_sketch_table", async () => {
    const el = await mount([row("claude-a3f9c1", "running", { agent: "claude", model: "opus-4" }), row("old", "stopped")]);
    const root = el.shadowRoot;
    const heads = [...(root?.querySelectorAll("thead th") ?? [])].map((th) => th.textContent);
    expect(heads).toEqual(["", "Name", "Agent / image", "State", "CPU", "Mem", "Ports", "Uptime", ""]);
    const head = [...(root?.querySelectorAll<HTMLElementTagNameMap["nsb-button"]>(".pagehead nsb-button") ?? [])];
    // Import sandbox.yml is in the New sandbox menu beside it and the palette.
    expect(head.map((b) => [b.textContent?.trim(), b.disabled])).toEqual([["Delete stopped", false]]);
    expect(root?.querySelector("nsb-segmented")?.options.map((o) => o.label)).toEqual(["All", "Running", "Stopped", "Agents"]);
    const filter = root?.querySelector("nsb-text-field");
    expect([filter?.type, filter?.label, filter?.placeholder]).toEqual(["search", "Filter sandboxes", "Filter by name, agent, label…"]);

    // Each metrics update adds a sparkline sample (at most SPARK_SAMPLES).
    for (const cpu of [7, 23, 13, 33, 12, 50]) {
      el.metrics = { "claude-a3f9c1": { name: "claude-a3f9c1", cpu_pct: cpu, cpus: 2, host_mem_bytes: 0, mem_bytes: 812 * 1024 ** 2, mem_total_bytes: 0, disk_bytes: 0 } };
      await el.updateComplete;
    }
    const bars = [...(root?.querySelectorAll("tbody tr:first-child .spark i") ?? [])].map((i) => i.getAttribute("style"));
    expect(bars).toHaveLength(SPARK_SAMPLES);
    expect(bars.at(-1)).toBe(`height:${sparkHeight(50)}px`);
    expect(root?.querySelector("tbody tr:first-child")?.textContent).toContain("50%");
    expect([sparkHeight(0), sparkHeight(12), sparkHeight(40), sparkHeight(90)]).toEqual([2, 6, 14, 14]);
    el.remove();
  });

  it("bulk_deletes_the_ticked_rows_stopping_running_ones_first", async () => {
    ipc.actions.length = 0;
    ipc.fail = "busy:stop-and-remove";
    noticeStore.reset();
    const el = await mount([row("web", "running"), row("old", "stopped"), row("busy", "running"), row("db", "running")]);
    const root = el.shadowRoot;
    const boxes = () => [...(root?.querySelectorAll<HTMLElement & { checked: boolean; indeterminate: boolean; label: string }>("nsb-checkbox") ?? [])];
    expect(boxes().map((b) => b.label)).toEqual(["Select all sandboxes", "Select web", "Select old", "Select busy", "Select db"]);
    expect(root?.querySelector(".selbar")).toBeNull();
    // A row checkbox ticks the row (and does not open the drawer).
    boxes()[2]?.click();
    await el.updateComplete;
    expect([el.picked, el.selected]).toEqual([["old"], null]);
    expect([boxes()[0]?.checked, boxes()[0]?.indeterminate]).toEqual([false, true]);
    expect(root?.querySelector(".selbar")?.textContent?.replace(/\s+/g, " ").trim()).toBe("1 selected Delete Clear");
    // Space on a focused row toggles it; ⌘A in the table selects every shown row.
    const rows = [...(root?.querySelectorAll<HTMLElement>("tbody tr") ?? [])];
    rows[0]?.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true }));
    await el.updateComplete;
    expect(el.picked).toEqual(["old", "web"]);
    rows[0]?.dispatchEvent(new KeyboardEvent("keydown", { key: "a", metaKey: true, bubbles: true }));
    await el.updateComplete;
    expect(el.picked).toEqual(["web", "old", "busy", "db"]);
    expect(boxes()[0]?.checked).toBe(true);
    // Clear, then the header box selects all; a filter drops what it hides.
    click(el, ".selbar nsb-button", "Clear");
    await el.updateComplete;
    expect(el.picked).toEqual([]);
    boxes()[0]?.click();
    await el.updateComplete;
    expect(el.picked).toEqual(["web", "old", "busy", "db"]);
    el.query = "old";
    await el.updateComplete;
    expect(el.picked).toEqual(["old"]);
    el.query = "";
    el.picked = ["web", "old", "busy"];
    await el.updateComplete;

    click(el, ".selbar nsb-button", "Delete");
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(true));
    const c = confirmDialog(el);
    expect([c?.open, c?.heading, c?.tone]).toEqual([true, "Delete 3 sandboxes?", "danger"]);
    expect(c?.textContent).toContain(
      "web, old and busy are removed with their state. web and busy are running: they are stopped first. Project work is saved to its branch first. This cannot be undone."
    );
    expect([...(c?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim())).toEqual(["Cancel", "Stop and delete"]);
    expect(ipc.actions).toEqual([]);
    // The dialog stays open and busy (its progress) until every row was tried.
    const go = [...(c?.querySelectorAll<HTMLElement & { loading: boolean }>("nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Stop and delete");
    go?.click();
    await el.updateComplete;
    expect([c?.open, go?.loading]).toEqual([true, true]);
    expect(c?.querySelector('[role="status"]')?.textContent).toMatch(/^Removing web \(1 of 3\)…$/);
    await vi.waitFor(() => expect(noticeStore.items).toHaveLength(1));
    await vi.waitFor(() => expect(c?.open).toBe(false));
    // Every row through the core's safe path (stop, wait, save, remove).
    expect(ipc.actions).toEqual([
      ["web", "stop-and-remove"],
      ["old", "stop-and-remove"],
      ["busy", "stop-and-remove"]
    ]);
    const n = noticeStore.items[0];
    expect([n?.tone, n?.title, n?.source]).toEqual(["warning", "2 sandboxes removed, 1 failed", "sandboxes"]);
    expect(n?.detail).toMatch(/^busy: /);
    expect(el.picked).toEqual([]);
    ipc.fail = "";
    el.remove();
  });

  it("deletes_the_stopped_ones_it_named_after_confirmation", async () => {
    ipc.actions.length = 0;
    noticeStore.reset();
    const el = await mount([row("a", "running"), row("old", "stopped"), row("back", "stopped")]);
    const ask = async () => {
      click(el, ".pagehead nsb-button", "Delete stopped");
      await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(true));
    };
    await ask();
    expect(confirmDialog(el)?.heading).toBe("Delete 2 stopped sandboxes?");
    expect(confirmDialog(el)?.textContent).toContain("old and back are removed with their state.");
    // Cancel closes it and deletes nothing.
    confirmDialog(el)?.querySelector<HTMLElement>('[data-close="cancel"]')?.click();
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(false));
    expect(ipc.actions).toEqual([]);
    await ask();
    // Meanwhile one started again, and another stopped that was not named: both stay.
    el.rows = [row("a", "stopped"), row("old", "stopped"), row("back", "running")];
    await el.updateComplete;
    press(el, "Delete");
    await vi.waitFor(() => expect(noticeStore.items).toHaveLength(1));
    expect(ipc.actions).toEqual([["old", "stop-and-remove"]]);
    expect(noticeStore.items[0]?.detail).toBe("Skipped: back (started again).");
    el.remove();
  });

  it("selects_and_deletes_the_sandboxes_here_and_in_a_place_together", async () => {
    ipc.actions.length = 0;
    ipc.fail = "";
    ipc.away.length = 0;
    ipc.awayFail = "lab/a2";
    noticeStore.reset();
    const el = await mount([row("web", "running"), row("old", "stopped")]);
    el.places = [lab(away("a1", "web", "running"), away("a2", "lab-two", "stopped"), away("a3", "lab-three", "stopped", []))];
    await el.updateComplete;
    const boxes = () => [...(el.shadowRoot?.querySelectorAll<HTMLElement & { checked: boolean; disabled: boolean; label: string }>("nsb-checkbox") ?? [])];
    // One of the same name in a place is another one; what the add-on can't delete can't be ticked.
    expect(boxes().map((b) => [b.label, b.disabled])).toEqual([
      ["Select all sandboxes", false],
      ["Select web", false],
      ["Select old", false],
      ["Select web in Acme Lab", false],
      ["Select lab-two in Acme Lab", false],
      ["Select lab-three in Acme Lab", true]
    ]);
    boxes()[0]?.click();
    await el.updateComplete;
    expect(el.picked).toEqual(["web", "old", "lab/a1", "lab/a2"]);
    expect(boxes()[0]?.checked).toBe(true);
    // One that went is no longer selected, and a filter drops what it hides.
    el.query = "lab-two";
    await el.updateComplete;
    expect(el.picked).toEqual(["lab/a2"]);
    el.query = "";
    el.picked = ["old", "lab/a1", "lab/a2"];
    await el.updateComplete;

    click(el, ".selbar nsb-button", "Delete");
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(true));
    expect(confirmDialog(el)?.heading).toBe("Delete 3 sandboxes?");
    expect([...(confirmDialog(el)?.querySelectorAll(".part") ?? [])].map((p) => p.textContent?.trim())).toEqual([
      "On this computerold is removed with its state.",
      "In Acme Labweb and lab-two are removed with their state. web has not stopped: what runs in it is ended, and files that are only in it can be lost. Push the work you want to keep first."
    ]);
    press(el, "Stop and delete");
    await vi.waitFor(() => expect(noticeStore.items).toHaveLength(1));
    // The refused one doesn't keep the others.
    expect(ipc.actions).toEqual([["old", "stop-and-remove"]]);
    expect(ipc.away).toEqual(["lab/a1 remove", "lab/a2 remove"]);
    expect([noticeStore.items[0]?.title, noticeStore.items[0]?.detail]).toEqual(["2 sandboxes removed, 1 failed", "lab-two in Acme Lab: Not now."]);
    ipc.awayFail = "";
    el.remove();
  });

  it("deletes_all_that_stopped_here_and_in_a_place", async () => {
    ipc.actions.length = 0;
    ipc.away.length = 0;
    noticeStore.reset();
    const el = await mount([row("a", "running")]);
    const button = () => [...(el.shadowRoot?.querySelectorAll<HTMLElement & { disabled: boolean }>(".pagehead nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Delete stopped");
    expect(button()?.disabled).toBe(true);
    el.places = [lab(away("a1", "up", "running"), away("a2", "lab-two", "stopped"), away("a3", "lab-three", "error"))];
    await el.updateComplete;
    expect(button()?.disabled).toBe(false);
    click(el, ".pagehead nsb-button", "Delete stopped");
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(true));
    expect(confirmDialog(el)?.heading).toBe("Delete 2 stopped sandboxes?");
    // One that went while it was asked is left alone.
    el.places = [lab(away("a1", "up", "running"), away("a2", "lab-two", "stopped"))];
    await el.updateComplete;
    press(el, "Delete");
    await vi.waitFor(() => expect(noticeStore.items).toHaveLength(1));
    // Nothing stopped here, so nothing is asked of this computer.
    expect([ipc.actions, ipc.away]).toEqual([[], ["lab/a2 remove"]]);
    expect([noticeStore.items[0]?.title, noticeStore.items[0]?.detail]).toEqual(["1 sandbox removed, 1 skipped", "Skipped: lab-three in Acme Lab (already gone)."]);
    el.remove();
  });

  it("opens_the_overview_drawer_for_the_selected_row", async () => {
    const el = await mount([row("claude-a", "running", { agent: "claude", model: "opus-4", branch: "nanosb/a3f9c1" })]);
    el.metrics = { "claude-a": { name: "claude-a", cpu_pct: 12.4, cpus: 2, host_mem_bytes: 0, mem_bytes: 812 * 1024 ** 2, mem_total_bytes: 0, disk_bytes: 2 * 1024 ** 3 } };
    click(el, "tbody tr");
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    await drawer?.updateComplete;
    const overview = drawer?.shadowRoot?.querySelector("nsb-sandbox-overview");
    await overview?.updateComplete;
    const t = (overview?.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
    expect(drawer?.shadowRoot?.querySelector("h3")?.textContent).toBe("claude-a");
    // No agent · project subtitle: the agent is in the table.
    expect(drawer?.shadowRoot?.textContent).not.toContain("claude · opus-4");
    expect(t).toContain("12%");
    expect(t).toContain("812 MB");
    expect(t).toContain("2.0 GB");
    // The drawer got the page's usage history for its sparklines.
    expect(drawer?.usage.map((u) => u.cpu)).toEqual([12.4]);
    // A runtime with base lifecycle only: the Logs/Files/Snapshots tabs are
    // hidden (each needs its capability); Env, Skills and MCP stay.
    expect((drawer?.shadowRoot?.querySelector("nsb-tabs") as unknown as { tabs: { label: string }[] }).tabs.map((x) => x.label)).toEqual(["Overview", "Vars", "Skills", "MCP"]);
    const opened: string[] = [];
    el.addEventListener("nsb-open-terminal", (e) => opened.push((e as CustomEvent<{ name: string }>).detail.name));
    drawer?.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.primary")?.click();
    expect(opened).toEqual(["claude-a"]);
    el.remove();
  });

  it("stopped_sandbox_drawer_offers_start", async () => {
    const el = await mount([row("old", "stopped")], ["lifecycle", "restart"]);
    click(el, "tbody tr");
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    await drawer?.updateComplete;
    const primary = drawer?.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.primary");
    expect(primary?.textContent?.trim()).toBe("Start");
    primary?.click();
    await vi.waitFor(() => expect(ipc.actions).toContainEqual(["old", "restart"]));
    el.remove();
  });

  it("remove_keeps_the_safe_flow_and_confirm", async () => {
    ipc.actions.length = 0;
    ipc.fail = "";
    const el = await mount([row("web", "running"), row("old", "stopped")]);
    // From the drawer's ••• → Remove: the page's confirm, never a bare remove.
    el.selected = "web";
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    await drawer?.updateComplete;
    drawer?.shadowRoot?.querySelector("nsb-menu.more")?.dispatchEvent(new CustomEvent("select", { detail: { value: "remove" }, bubbles: true, composed: true }));
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(true));
    const c = confirmDialog(el);
    expect(c?.heading).toBe("Delete web?");
    expect(c?.tone).toBe("danger");
    // Running: stopped first; web has a clone: its work is saved first.
    expect(c?.textContent).toContain("It is deleted with its state. It is stopped first. Project work is saved to its branch first. This cannot be undone.");
    const go = [...(c?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Stop and delete");
    expect(ipc.actions).toEqual([]);
    go?.click();
    await vi.waitFor(() => expect(ipc.actions).toEqual([["web", "stop-and-remove"]]));
    el.remove();

    // A stopped one with no project work: plain Remove.
    const el2 = await mount([row("old", "stopped")]);
    el2.requestAction("old", "remove");
    await vi.waitFor(() => expect(confirmDialog(el2)?.open).toBe(true));
    expect(confirmDialog(el2)?.textContent).toContain("It is deleted with its state. This cannot be undone.");
    expect([...(confirmDialog(el2)?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim())).toContain("Delete");
    el2.remove();
  });

  // Sketch 2c⁗⁗: a sandbox of v0.3.0 has its disk only while it runs.
  it("each_action_that_ends_a_run_says_which_files_end_with_it", async () => {
    const ends = "An older nanosb runs 'web', and its files end with that run.";
    const note = (el: Element) => (confirmDialog(el)?.querySelector("nsb-ends-note") as { ends: string[] } | null)?.ends ?? null;
    ipc.actions.length = 0;
    const el = await mount([row("new", "running"), row("web", "running", { ends_with_run: ends })]);
    for (const [action, title, label] of [
      ["stop", "Stop web?", "Stop"],
      ["restart", "Restart web?", "Restart"],
      ["kill", "Kill web?", "Kill"],
      ["remove", "Delete web?", "Stop and delete"]
    ] as const) {
      el.requestAction("web", action);
      await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(true));
      await el.updateComplete;
      expect([confirmDialog(el)?.heading, note(el)]).toEqual([title, [ends]]);
      expect(confirmDialog(el)?.querySelector("nsb-button[solid]")?.textContent?.trim()).toBe(label);
      expect(ipc.actions).toEqual([]);
      confirmDialog(el)?.querySelector<HTMLElement>('nsb-button[data-close="cancel"]')?.click();
      await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(false));
    }
    // Several: a note for each that has something to say.
    el.picked = ["new", "web"];
    await el.requestBulkDelete();
    await el.updateComplete;
    expect([confirmDialog(el)?.heading, note(el)]).toEqual(["Delete 2 sandboxes?", [ends]]);
    confirmDialog(el)?.querySelector<HTMLElement>('nsb-button[data-close="cancel"]')?.click();
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(false));
    // Any other is stopped and restarted without a question, and its confirms have no note.
    el.requestAction("new", "stop");
    await vi.waitFor(() => expect(ipc.actions).toEqual([["new", "stop"]]));
    await vi.waitFor(() => expect(el.renderRoot.querySelector("nsb-progress")).toBeNull());
    el.requestAction("new", "kill");
    await vi.waitFor(() => expect(confirmDialog(el)?.heading).toBe("Kill new?"));
    await el.updateComplete;
    expect(note(el)).toBeNull();
    el.remove();
  });

  it("remove_offers_to_keep_a_clone_it_cannot_save", async () => {
    ipc.actions.length = 0;
    ipc.fail = "web:save";
    const el = await mount([row("web", "running")]);
    const go = () => confirmDialog(el)?.querySelector<HTMLElement>('nsb-button[solid]')?.click();
    el.requestAction("web", "remove");
    await vi.waitFor(() => expect(confirmDialog(el)?.heading).toBe("Delete web?"));
    go();
    await vi.waitFor(() => expect(confirmDialog(el)?.heading).toBe("Could not save web's work"));
    await el.updateComplete;
    expect([confirmDialog(el)?.open, confirmDialog(el)?.textContent?.includes("disk full")]).toEqual([true, true]);
    go();
    await vi.waitFor(() => expect(ipc.actions).toEqual([["web", "stop-and-remove"], ["web", "remove-keeping-clones"]]));
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(false));
    ipc.fail = "";
    el.remove();
  });

  it("remove_of_work_only_on_its_disk_offers_save_and_remove_or_to_lose_it", async () => {
    ipc.actions.length = 0;
    ipc.fail = "win:unsaved";
    const el = await mount([row("win", "stopped")]);
    const buttons = () => [...(confirmDialog(el)?.querySelectorAll("nsb-button") ?? [])];
    const ask = async () => {
      await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(false));
      el.requestAction("win", "remove");
      await vi.waitFor(() => expect([confirmDialog(el)?.open, confirmDialog(el)?.heading]).toEqual([true, "Delete win?"]));
      await el.updateComplete;
      confirmDialog(el)?.querySelector<HTMLElement>("nsb-button[solid]")?.click();
      await vi.waitFor(() => expect(confirmDialog(el)?.heading).toBe("win's work is only on its disk"));
      await el.updateComplete;
    };
    await ask();
    expect(confirmDialog(el)?.textContent).toContain("Its work is not all in the project (no progress for 20 s). Save and delete starts it without its workload");
    expect(confirmDialog(el)?.textContent).not.toContain("was not removed");
    expect(buttons().map((b) => [b.textContent?.trim(), b.getAttribute("variant")])).toEqual([
      ["Cancel", "outline"],
      ["Save and delete", "outline"],
      ["Delete without saving", "danger"]
    ]);
    // Save and delete: started, then stopped and removed; still not all saved,
    // so the dialog comes again.
    buttons()[1].click();
    await vi.waitFor(() => expect(ipc.actions).toEqual([["win", "stop-and-remove"], ["win", "save-work"], ["win", "stop-and-remove"]]));
    await vi.waitFor(() => expect([confirmDialog(el)?.open, confirmDialog(el)?.heading]).toEqual([true, "win's work is only on its disk"]));
    // Now all saved: it goes.
    ipc.fail = "";
    await el.updateComplete;
    buttons()[1].click();
    await vi.waitFor(() => expect(ipc.actions.length).toBe(5));
    expect(ipc.actions.slice(-2)).toEqual([["win", "save-work"], ["win", "stop-and-remove"]]);
    // What must be fixed in the sandbox: no Save and delete.
    ipc.fail = "win:stuck";
    await ask();
    expect(buttons().map((b) => b.textContent?.trim())).toEqual(["Cancel", "Delete without saving"]);
    confirmDialog(el)?.querySelector<HTMLElement>("nsb-button[solid]")?.click();
    await vi.waitFor(() => expect(ipc.actions.at(-1)).toEqual(["win", "remove-keeping-clones"]));
    ipc.fail = "";
    el.remove();
  });

  it("a_complete_save_does_not_remove_unasked", async () => {
    ipc.actions.length = 0;
    ipc.fail = "win:saved";
    const el = await mount([row("win", "stopped")]);
    el.requestAction("win", "remove");
    await vi.waitFor(() => expect(confirmDialog(el)?.heading).toBe("Delete win?"));
    await el.updateComplete;
    confirmDialog(el)?.querySelector<HTMLElement>("nsb-button[solid]")?.click();
    await vi.waitFor(() => expect(confirmDialog(el)?.heading).toBe("Delete win and its disk?"));
    await el.updateComplete;
    expect(confirmDialog(el)?.textContent).toContain(SAVED);
    const buttons = [...(confirmDialog(el)?.querySelectorAll("nsb-button") ?? [])];
    expect(buttons.map((b) => b.textContent?.trim())).toEqual(["Cancel", "Delete anyway"]);
    buttons[1].click();
    await vi.waitFor(() => expect(ipc.actions).toEqual([["win", "stop-and-remove"], ["win", "remove-keeping-clones"]]));
    ipc.fail = "";
    el.remove();
  });

  it("width_drag_is_saved", async () => {
    ipc.widths.length = 0;
    ipc.savedWidth = 520;
    const el = await mount([row("web", "running")]);
    el.selected = "web";
    await vi.waitFor(() => expect(el.drawerWidth).toBe(520));
    await el.updateComplete;
    const split = () => el.shadowRoot?.querySelector<HTMLElement & { value: number; min: number; max: number; reverse: boolean }>("nsb-splitter");
    expect([split()?.value, split()?.min, split()?.max, split()?.reverse]).toEqual([520, 420, 720, true]);
    expect(el.shadowRoot?.querySelector<HTMLElement>(".over")?.style.getPropertyValue("--drawer-w")).toBe("520px");
    // A drag shows at once and saves once, after it ends.
    split()?.dispatchEvent(new CustomEvent("input", { detail: { value: 600 } }));
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector<HTMLElement>(".over")?.style.getPropertyValue("--drawer-w")).toBe("600px");
    expect(ipc.widths).toEqual([]);
    split()?.dispatchEvent(new CustomEvent("change", { detail: { value: 610 } }));
    split()?.dispatchEvent(new CustomEvent("change", { detail: { value: 620 } }));
    await vi.waitFor(() => expect(ipc.widths).toEqual([620]));
    // Double-click resets to the default.
    split()?.dispatchEvent(new CustomEvent("reset"));
    await vi.waitFor(() => expect(ipc.widths).toEqual([620, 480]));
    ipc.savedWidth = 480;
    el.remove();
  });

  it("usage_samples_are_dropped_for_gone_and_restarted_sandboxes", async () => {
    const m = (name: string, cpu: number) => ({ name, cpu_pct: cpu, cpus: 2, host_mem_bytes: 0, mem_bytes: 1, mem_total_bytes: 0, disk_bytes: 1 });
    const el = await mount([row("a", "running", { started_at_ms: 1000 }), row("b", "running", { started_at_ms: 1000 })]);
    el.metrics = { a: m("a", 10), b: m("b", 20) };
    await el.updateComplete;
    el.metrics = { a: m("a", 11), b: m("b", 21) };
    await el.updateComplete;
    expect([el.usage.a?.length, el.usage.b?.length, el.cpuHistory.a?.length]).toEqual([2, 2, 2]);
    // b is gone; a started again (a new start time): both lose their samples.
    el.rows = [row("a", "running", { started_at_ms: 5000 })];
    await el.updateComplete;
    expect([el.usage.a, el.usage.b, el.cpuHistory.a, el.cpuHistory.b]).toEqual([undefined, undefined, undefined, undefined]);
    el.metrics = { a: m("a", 12) };
    await el.updateComplete;
    expect(el.usage.a?.map((u) => u.cpu)).toEqual([12]);
    el.remove();
  });

  // The button that asked goes with the kill. Whatever comes last, the dialog's end (which
  // gives the focus back to it) or the row's new state, the row has the focus then.
  for (const first of ["the_row", "the_dialog"] as const) {
    it(`after_a_kill_the_row_has_the_focus_when_${first}_changes_first`, async () => {
      const el = await mount([row("a", "running"), row("b", "running")]);
      const focused = () => el.shadowRoot?.activeElement;
      const kill = el.shadowRoot!.querySelector<HTMLElement>('.rowact button[aria-label="Kill a"]')!;
      kill.focus();
      kill.click();
      await el.updateComplete;
      const native = confirmDialog(el)!.shadowRoot!.querySelector("dialog")!;
      await vi.waitFor(() => expect(native.open).toBe(true));
      const stopping = async () => {
        el.applyPatch({ upserted: [row("a", "stopping")], removed: [] });
        await el.updateComplete;
        expect(el.shadowRoot!.querySelector('tr[data-name="a"] .rowact button')).toBeNull();
      };
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      try {
        confirmDialog(el)!.querySelector<HTMLElement>('[data-close="confirm"]')!.click();
        await el.updateComplete;
        if (first === "the_row") {
          await stopping();
          // A busy page: the dialog's end comes late.
          expect(native.open).toBe(true);
          vi.advanceTimersByTime(10_000);
        } else {
          vi.advanceTimersByTime(10_000);
          expect(native.open).toBe(false);
          await stopping();
        }
        await el.updateComplete;
        expect(native.open).toBe(false);
        expect((focused() as HTMLElement | null)?.dataset.name).toBe("a");
      } finally {
        vi.useRealTimers();
      }
      // The row that is removed hands it to the one now at its place.
      el.applyPatch({ upserted: [], removed: ["a"] });
      await el.updateComplete;
      expect((focused() as HTMLElement | null)?.dataset.name).toBe("b");
      el.remove();
    });
  }

  it("esc_closes_the_drawer_and_focuses_its_row", async () => {
    const el = await mount([row("web", "running")]);
    click(el, "tbody tr");
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    const tr = el.shadowRoot?.querySelector<HTMLElement>('tbody tr[data-name="web"]');
    const focused = vi.spyOn(tr!, "focus");
    drawer?.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
    await vi.waitFor(() => expect(el.selected).toBeNull());
    await vi.waitFor(() => expect(focused).toHaveBeenCalled());
    el.remove();
  });

  it("single_remove_stays_busy_and_keeps_a_refusal", async () => {
    ipc.actions.length = 0;
    ipc.fail = "web:stop-and-remove";
    const el = await mount([row("web", "running")]);
    el.requestAction("web", "remove");
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(true));
    const c = confirmDialog(el);
    const go = [...(c?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Stop and delete");
    go?.click();
    await el.updateComplete;
    expect(c?.querySelector('[role="status"]')?.textContent).toBe("Stopping…");
    await vi.waitFor(() => expect(c?.querySelector('[role="alert"]')?.textContent).toContain("still stopping"));
    expect([c?.open, ipc.actions]).toEqual([true, [["web", "stop-and-remove"]]]);
    ipc.fail = "";
    el.remove();
  });
});

describe("fitName", () => {
  it("leaves the sketch's widths while the name fits", async () => {
    const { fitName, COLUMN_WIDTHS } = await import("../src/components/nsb-sandboxes");
    expect(fitName(COLUMN_WIDTHS, 672, 122)).toEqual([...COLUMN_WIDTHS]);
    expect(fitName(COLUMN_WIDTHS, 0, 500)).toEqual([...COLUMN_WIDTHS]);
  });

  it("widens Name to what it needs, from Agent / image only, down to its least width", async () => {
    const { fitName, COLUMN_WIDTHS, AGENT_MIN_WIDTH } = await import("../src/components/nsb-sandboxes");
    const px = (w: number[]) => w.map((p) => (p * 672) / 100);
    const before = px([...COLUMN_WIDTHS]);
    // A long name on Linux, with the robot beside it.
    const wider = px(fitName(COLUMN_WIDTHS, 672, 160));
    expect(wider[1]).toBeCloseTo(160, 5);
    expect(wider[2]).toBeCloseTo(before[2] - (160 - before[1]), 5);
    expect(wider.slice(3)).toEqual(before.slice(3));
    expect(wider.reduce((a, b) => a + b)).toBeCloseTo(672, 5);
    // A very long name never takes Agent / image below its least width.
    const most = px(fitName(COLUMN_WIDTHS, 672, 400));
    expect(most[2]).toBeCloseTo(AGENT_MIN_WIDTH, 5);
    expect(most[1]).toBeCloseTo(before[1] + before[2] - AGENT_MIN_WIDTH, 5);
  });
});
