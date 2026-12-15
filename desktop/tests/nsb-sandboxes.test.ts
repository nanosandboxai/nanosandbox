import { describe, expect, it, vi } from "vitest";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";

const ipc = vi.hoisted(() => ({
  actions: [] as [string, string][],
  pruned: 0,
  /** `name:action` the stub refuses. */
  fail: "" as string,
  follows: [] as [string, number | null][]
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    sandboxAction: async (name: string, action: string) => {
      ipc.actions.push([name, action]);
      if (`${name}:${action}` === ipc.fail) throw { code: "Conflict", message: `invalid_state: sandbox '${name}' is busy` };
    },
    sandboxStopAndRemove: async (name: string) => {
      ipc.actions.push([name, "stop-and-remove"]);
      if (`${name}:stop-and-remove` === ipc.fail) throw { code: "Conflict", message: `${name} is still stopping, so it was not removed. Try again in a moment.` };
    },
    // The core's answer: only `web` has a clone to save.
    sandboxesProjectWork: async (names: string[]) => names.filter((n) => n === "web"),
    sandboxesPruneStopped: async () => {
      ipc.pruned += 1;
      return { removed: ["old"], failed: [] };
    },
    logsFollow: async (sandbox: string, _cursor: string | null, _on: unknown, tail: number | null = null) => {
      ipc.follows.push([sandbox, tail]);
      return { id: ipc.follows.length };
    },
    logsStop: async () => {},
    logsRecent: async () => []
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
    exit_code: null,
    ports: [],
    project: null,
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

describe("nsb-sandboxes", () => {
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
    expect(labels).toEqual(["Restart old", "Remove old"]);
    expect(stopped.shadowRoot?.textContent).toContain("exited 0");
    stopped.remove();
  });

  // Sketch screen 2: page head, filter field + segmented control, 8 columns, sparkline.
  it("renders_the_sketch_table", async () => {
    const el = await mount([row("claude-a3f9c1", "running", { agent: "claude", model: "opus-4" }), row("old", "stopped")]);
    const root = el.shadowRoot;
    const heads = [...(root?.querySelectorAll("thead th") ?? [])].map((th) => th.textContent);
    expect(heads).toEqual(["", "Name", "Agent / image", "State", "CPU", "Mem", "Ports", "Uptime", ""]);
    const head = [...(root?.querySelectorAll(".pagehead .btn") ?? [])] as HTMLButtonElement[];
    // Import sandbox.yml is in the toolbar's New sandbox menu and the palette, not here.
    expect(head.map((b) => [b.textContent?.trim(), b.disabled])).toEqual([["Prune stopped", false]]);
    expect([...(root?.querySelectorAll(".seg button") ?? [])].map((b) => b.textContent)).toEqual(["All", "Running", "Stopped", "Agents"]);
    const filter = root?.querySelector("nsb-text-field");
    expect([filter?.type, filter?.label, filter?.placeholder]).toEqual(["search", "Filter sandboxes", "Filter by name, agent, label…"]);

    // Each metrics update adds a sparkline sample (at most SPARK_SAMPLES).
    for (const cpu of [7, 23, 13, 33, 12, 50]) {
      el.metrics = { "claude-a3f9c1": { name: "claude-a3f9c1", cpu_pct: cpu, mem_bytes: 812 * 1024 ** 2, mem_total_bytes: 0, disk_bytes: 0 } };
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

  it("prunes_after_confirmation", async () => {
    ipc.pruned = 0;
    const el = await mount([row("a", "running"), row("old", "stopped")]);
    click(el, ".pagehead .btn", "Prune stopped");
    await el.updateComplete;
    expect(confirmDialog(el)?.textContent).toContain("1 stopped sandbox is removed");
    expect(ipc.pruned).toBe(0);
    // Cancel closes it without pruning; asking again and confirming prunes.
    confirmDialog(el)?.querySelector<HTMLElement>('[data-close="cancel"]')?.click();
    await vi.waitFor(() => expect(confirmDialog(el)?.open).toBe(false));
    expect(ipc.pruned).toBe(0);
    click(el, ".pagehead .btn", "Prune stopped");
    await el.updateComplete;
    expect(confirmDialog(el)?.open).toBe(true);
    confirmDialog(el)?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(ipc.pruned).toBe(1));
    el.remove();
  });

  it("opens_the_overview_drawer_for_the_selected_row", async () => {
    const el = await mount([row("claude-a", "running", { agent: "claude", model: "opus-4", branch: "nanosb/a3f9c1" })]);
    el.metrics = { "claude-a": { name: "claude-a", cpu_pct: 12.4, mem_bytes: 812 * 1024 ** 2, mem_total_bytes: 0, disk_bytes: 2 * 1024 ** 3 } };
    click(el, "tbody tr");
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    await (drawer as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    const t = (drawer?.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
    expect(t).toContain("claude-a");
    expect(t).toContain("claude · opus-4 · nanosb/a3f9c1");
    expect(t).toContain("12%");
    expect(t).toContain("812 MB");
    expect(t).toContain("2.0 GB");
    // A runtime with base lifecycle only: the Logs/Files/Snapshots tabs,
    // Recent logs and Snapshot/Fork are hidden (each needs its capability);
    // Env, Skills and MCP are the app's own lists and stay.
    const tabs = [...(drawer?.shadowRoot?.querySelectorAll(".dtabs button") ?? [])];
    expect(tabs.map((t) => [t.textContent?.trim(), t.className])).toEqual([
      ["Overview", "on"],
      ["Env", ""],
      ["Skills", ""],
      ["MCP", ""]
    ]);
    expect(t).not.toContain("Recent logs");
    const actions = [...(drawer?.shadowRoot?.querySelectorAll<HTMLButtonElement>(".actions .btn") ?? [])];
    expect(actions.map((b) => [b.textContent?.trim(), b.disabled])).toEqual([
      ["Pause", true],
      ["Kill", false]
    ]);
    // Stop lives in the More menu.
    drawer?.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-label="More actions"]')?.click();
    await (drawer as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    const menu = [...(drawer?.shadowRoot?.querySelectorAll(".menu button") ?? [])].map((b) => b.textContent?.trim());
    expect(menu).toEqual(["Stop", "Close details"]);
    const open = drawer?.shadowRoot?.querySelector<HTMLButtonElement>("button.primary");
    expect(open?.disabled).toBe(false);
    const opened: string[] = [];
    el.addEventListener("nsb-open-terminal", (e) => opened.push((e as CustomEvent<{ name: string }>).detail.name));
    open?.click();
    expect(opened).toEqual(["claude-a"]);
    el.remove();
  });

  it("disables_open_terminal_for_a_stopped_sandbox", async () => {
    const el = await mount([row("old", "stopped")]);
    click(el, "tbody tr");
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    await (drawer as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    expect(drawer?.shadowRoot?.querySelector<HTMLButtonElement>("button.primary")?.disabled).toBe(true);
    el.remove();
  });

  it("single_remove_stays_busy_and_keeps_a_refusal", async () => {
    ipc.actions.length = 0;
    ipc.fail = "web:stop-and-remove";
    const el = await mount([row("web", "running")]);
    el.requestAction("web", "remove");
    await el.updateComplete;
    const c = confirmDialog(el);
    const go = [...(c?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Remove");
    go?.click();
    await el.updateComplete;
    expect(c?.querySelector('[role="status"]')?.textContent).toBe("Stopping…");
    await vi.waitFor(() => expect(c?.querySelector('[role="alert"]')?.textContent).toContain("still stopping"));
    expect([c?.open, ipc.actions]).toEqual([true, [["web", "stop-and-remove"]]]);
    ipc.fail = "";
    el.remove();
  });
});
