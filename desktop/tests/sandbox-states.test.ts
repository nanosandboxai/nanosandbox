// Every control of a sandbox follows the state the core sends for it
// (docs/desktop.md, Sandbox states): the table row, the drawer's header, the
// Workspace's pane and panel, the palette, the counts and bulk delete.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { Control } from "../src/sandboxes";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";

const ipc = vi.hoisted(() => ({
  actions: [] as string[],
  starts: 0,
  files: [] as string[],
  inputs: 0,
  opens: 0,
  hold: null as Promise<void> | null,
  fail: false
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    sandboxAction: async (name: string, action: string) => {
      ipc.actions.push(`${name}:${action}`);
      if (ipc.hold) await ipc.hold;
      if (ipc.fail) throw { code: "Conflict", message: `${name} is busy` };
    },
    sandboxStopAndRemove: async (name: string) => {
      ipc.actions.push(`${name}:remove`);
    },
    paneStart: async () => {
      ipc.starts += 1;
    },
    sandboxesProjectWork: async () => [],
    sandboxesDrawerWidthGet: async () => 440,
    sandboxLastRun: async () => null,
    sandboxBootPhase: async () => null,
    sandboxDetails: async () => ({ cpus: 2, memory_mb: 2048, timeout_secs: 0, workdir: null, ports: [], home: null }),
    logsRecent: async () => ({ lines: [], source: "file" }),
    fsList: async (_s: string, path: string) => {
      ipc.files.push(path);
      return [];
    },
    onUpload: async () => () => {},
    ptyOpen: async () => {
      ipc.opens += 1;
      return { pane_id: 1, agent: null, resumed: false, resume_uncertain: false, resumed_by_id: false };
    },
    ptyInput: async () => {
      ipc.inputs += 1;
    },
    onPtyExit: async () => () => {}
  };
});

const { NsbSandboxes } = await import("../src/components/nsb-sandboxes");
await import("../src/components/nsb-drawer-files");
await import("../src/components/nsb-ws-drawer");
await import("../src/components/nsb-pane");
const { RowFeed, blocked, busyReason, filterRows, runningCount, startingCount } = await import("../src/sandboxes");
const { drawerMenu } = await import("../src/sandbox-drawer");
const { paletteGroups } = await import("../src/palette");
const cases = (await import("./control-cases.json")).default;
const { noticeStore } = await import("../src/notices");

const CAPS = ["lifecycle", "pause", "restart", "logs", "fs", "fs_write_relay", "snapshots"];
type State = SandboxRow["state"];

function row(state: State, over: Partial<SandboxRow> = {}): SandboxRow {
  return { name: "web", image: "img", agent: "claude", model: null, state, overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project_id: null, folders: [], project: null, branch: null, started_at_ms: Date.now() - 60_000, labels: {}, ...over };
}

async function mount(rows: SandboxRow[], selected: string | null = null) {
  const el = document.createElement("nsb-sandboxes") as InstanceType<typeof NsbSandboxes>;
  el.rows = rows;
  el.capabilities = CAPS;
  el.selected = selected;
  document.body.append(el);
  await el.updateComplete;
  return el;
}

/** A button as the user meets it: "Label", "Label (off)" or "Label (busy)". */
const shown = (label: string, off: boolean, busy: boolean) => `${label}${busy ? " (busy)" : off ? " (off)" : ""}`;

function rowButtons(el: Element): string[] {
  return [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>(".rowact button") ?? [])].map((b) =>
    shown((b.getAttribute("aria-label") ?? "").replace(/ web$/, ""), b.disabled, b.getAttribute("aria-busy") === "true")
  );
}

function headerButtons(el: Element): string[] {
  const root = el.shadowRoot?.querySelector("nsb-sandbox-drawer")?.shadowRoot;
  return [...(root?.querySelectorAll<HTMLElement & { disabled: boolean }>(".acts nsb-button, .acts nsb-icon-button") ?? [])].map((b) => {
    const label = b.tagName === "NSB-BUTTON" ? (b.textContent ?? "").replace(/\s+/g, " ").trim() : b.slot === "trigger" ? "•••" : b.querySelector("nsb-progress") ? (b.getAttribute("label") ?? "").replace(/ web$/, "") : b.querySelector("svg") ? "icon" : "";
    return shown(label, b.disabled, b.getAttribute("aria-busy") === "true");
  });
}

const stateCell = (el: Element) => el.shadowRoot?.querySelector("tbody td:nth-child(4)");

beforeEach(() => {
  ipc.actions = [];
  ipc.starts = 0;
  ipc.files = [];
  ipc.inputs = 0;
  ipc.opens = 0;
  ipc.hold = null;
  ipc.fail = false;
  noticeStore.reset();
});
afterEach(() => document.body.replaceChildren());

// State, what the State cell reads, its spinner, the row's and the header's buttons.
const TABLE: [string, Partial<SandboxRow>, string, boolean, string[], string[]][] = [
  ["starting", {}, "Starting", true, ["Open terminal", "Kill"], ["Open terminal", "Stop", "•••"]],
  ["running", {}, "running", false, ["Open terminal", "Pause", "Kill"], ["Open terminal", "icon", "icon", "•••"]],
  ["pausing", {}, "pausing", false, ["Open terminal (off)", "Pausing (busy)", "Kill (off)"], ["Open terminal (off)", "icon (off)", "icon (off)", "••• (off)"]],
  ["pausing", { overdue: true }, "pausing", false, ["Open terminal (off)", "Pausing (busy)", "Kill"], ["Open terminal (off)", "Kill", "••• (off)"]],
  ["paused", {}, "paused", false, ["Resume", "Kill"], ["Resume", "icon", "•••"]],
  ["resuming", {}, "resuming", false, ["Resuming (busy)", "Kill (off)"], ["Resuming (busy)", "icon (off)", "••• (off)"]],
  ["snapshotting", {}, "snapshotting", false, ["Open terminal", "Pause (off)", "Kill"], ["Open terminal", "icon", "icon", "•••"]],
  ["held", {}, "snapshotting", false, ["Open terminal (off)", "Pause (off)", "Kill"], ["Open terminal (off)", "icon", "icon", "•••"]],
  ["stopping", {}, "Stopping", true, [], ["Open terminal (off)", "icon (off)", "Stopping (busy)", "••• (off)"]],
  ["stopping", { overdue: true }, "Stopping", true, ["Kill"], ["Open terminal (off)", "Kill", "••• (off)"]],
  ["restarting", {}, "Restarting", true, [], ["Open terminal (off)", "Restarting (busy)", "icon (off)", "••• (off)"]],
  ["restarting", { overdue: true }, "Restarting", true, ["Kill"], ["Open terminal (off)", "Kill", "••• (off)"]],
  ["removing", {}, "Deleting", true, [], ["Start (off)", "••• (busy)"]],
  ["stopped", { exit_code: 0 }, "exited 0", false, ["Restart", "Delete"], ["Start", "•••"]],
  ["error", { exit_code: 1 }, "error 1", false, ["Restart", "Delete"], ["Start", "Show log", "•••"]],
  // 255 is "not known", not an exit code.
  ["stopped", { exit_code: 255 }, "stopped", false, ["Restart", "Delete"], ["Start", "•••"]],
  ["error", { exit_code: 255 }, "error", false, ["Restart", "Delete"], ["Start", "Show log", "•••"]]
];

describe("sandbox states", () => {
  it.each(TABLE)("%s %o: the row and the drawer offer the same", async (state, over, text, spinner, inRow, inHeader) => {
    const el = await mount([row(state as State, over)], "web");
    expect(stateCell(el)?.textContent?.trim()).toBe(text);
    expect(stateCell(el)?.querySelector("nsb-progress") !== null).toBe(spinner);
    expect(rowButtons(el)).toEqual(inRow);
    await el.shadowRoot?.querySelector("nsb-sandbox-drawer")?.updateComplete;
    expect(headerButtons(el)).toEqual(inHeader);
    // A button that is off says why.
    const busy = busyReason(row(state as State));
    for (const b of el.shadowRoot?.querySelectorAll<HTMLButtonElement>(".rowact button[disabled]") ?? []) {
      expect(b.title).toBe(b.getAttribute("aria-busy") === "true" ? b.getAttribute("aria-label") : (busy ?? blocked(b.getAttribute("aria-label")?.startsWith("Open") ? "open" : "pause", row(state as State))));
    }
    const more = el.shadowRoot?.querySelector("nsb-sandbox-drawer")?.shadowRoot?.querySelector('nsb-icon-button[slot="trigger"]');
    expect(more?.getAttribute("label")).toBe(busy ?? "More actions");
  });

  it("kill_shows_stopping_from_the_answer_on_and_never_the_running_buttons", async () => {
    const el = await mount([row("running")]);
    el.requestAction("web", "kill");
    await el.updateComplete;
    el.shadowRoot?.querySelector<HTMLElement>('nsb-dialog.confirm [data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(ipc.actions).toEqual(["web:kill"]));
    // The core recorded it before it sent it: the row arrives before the ack.
    el.applyPatch({ upserted: [row("stopping")], removed: [] });
    await el.updateComplete;
    expect(rowButtons(el)).toEqual([]);
    // The ack (the promise settled) changes nothing: it still stops.
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
    expect([stateCell(el)?.textContent?.trim(), rowButtons(el), el.inflight]).toEqual(["Stopping", [], {}]);
    el.applyPatch({ upserted: [row("stopped", { exit_code: 137 })], removed: [] });
    await el.updateComplete;
    expect(rowButtons(el)).toEqual(["Restart", "Delete"]);
  });

  it("a_click_spins_its_button_until_the_core_answers_then_the_row_decides", async () => {
    let release!: () => void;
    ipc.hold = new Promise<void>((r) => (release = r));
    const el = await mount([row("running")]);
    el.requestAction("web", "pause");
    await el.updateComplete;
    expect(rowButtons(el)).toEqual(["Open terminal (off)", "Pausing (busy)", "Kill (off)"]);
    // Asked for twice: sent once.
    el.requestAction("web", "pause");
    expect(ipc.actions).toEqual(["web:pause"]);
    el.applyPatch({ upserted: [row("paused")], removed: [] });
    await el.updateComplete;
    // The list was faster than the answer: no button stays busy for it.
    expect(rowButtons(el)).toEqual(["Resume", "Kill"]);
    release();
    await new Promise((r) => setTimeout(r, 0));

    // Refused: the real state, with every button back.
    ipc.hold = null;
    ipc.fail = true;
    el.requestAction("web", "resume");
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ title: "Could not resume web" }));
    await el.updateComplete;
    expect(rowButtons(el)).toEqual(["Resume", "Kill"]);
  });

  it("the_buttons_rules_are_the_cores", () => {
    // activity.rs `blocked` reads the same table.
    for (const c of cases as { state: State; control: Control; why: string | null }[]) {
      expect([c, blocked(c.control, row(c.state))]).toEqual([c, c.why]);
    }
  });

  it("a_list_and_the_patches_may_overtake_each_other", async () => {
    const patch = (revision: number, state: State) => ({ revision, upserted: [row(state)], removed: [] });
    const list = (revision: number, state: State) => ({ revision, rows: [row(state), row("running", { name: "b" })] });
    const shown = (f: InstanceType<typeof RowFeed>) => f.rows.map((r) => `${r.name}:${r.state}`);
    // The patch made after the list arrives before its answer: kept over it.
    let feed = new RowFeed();
    await feed.load(async () => {
      feed.patch(patch(2, "stopping"));
      return list(1, "running");
    });
    expect(shown(feed)).toEqual(["b:running", "web:stopping"]);
    // One made before the list arrives after it: dropped.
    feed = new RowFeed();
    await feed.load(async () => list(5, "stopped"));
    feed.patch(patch(4, "stopping"));
    expect(shown(feed)).toEqual(["web:stopped", "b:running"]);
    feed.patch(patch(6, "starting"));
    expect(shown(feed)).toEqual(["b:running", "web:starting"]);
    // Two lists answered in the other order: the newer one stays.
    feed = new RowFeed();
    await feed.load(async () => {
      await feed.load(async () => list(3, "stopped"));
      return list(2, "running");
    });
    expect(shown(feed)).toEqual(["web:stopped", "b:running"]);
    // Also with a newer patch: that one was made over the newer list.
    feed = new RowFeed();
    await feed.load(async () => {
      await feed.load(async () => list(3, "stopped"));
      feed.patch({ revision: 4, upserted: [], removed: ["b"] });
      return list(2, "running");
    });
    expect(shown(feed)).toEqual(["web:stopped"]);
    // A failed one changes nothing, and patches go on.
    await expect(feed.load(() => Promise.reject(new Error("down")))).rejects.toThrow("down");
    feed.patch(patch(5, "starting"));
    expect(shown(feed)).toEqual(["web:starting"]);
  });

  it("a_pane_behind_its_row_offers_nothing_while_it_stops", async () => {
    const el = document.createElement("nsb-pane");
    const start = vi.spyOn(el, "start");
    document.body.append(el);
    const menu = () => [...el.shadowRoot!.querySelectorAll(".menu button:not([disabled])")].map((b) => b.textContent?.trim());
    const foot = () => [...el.shadowRoot!.querySelectorAll<HTMLElement & { disabled: boolean }>(".foot nsb-button")].filter((b) => !b.disabled).map((b) => b.textContent?.trim());
    // Live in the pane, stopping (or being removed) in the row.
    for (const state of ["stopping", "removing"] as State[]) {
      el.pane = paneOf({ resumable: true });
      el.row = row(state);
      el.menuOpen = true;
      await el.updateComplete;
      expect(menu()).toEqual(["Copy output"]);
      await vi.waitFor(() => expect(ipc.opens).toBe(1));
      const opens = ipc.opens;
      await el.reconnect();
      expect(ipc.opens).toBe(opens);
    }
    // Stopped in the pane, not yet (or being removed) in the row.
    el.pane = paneOf({ status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true } });
    await el.updateComplete;
    expect([menu(), foot()]).toEqual([["Copy output"], ["Show log"]]);
    // It starts again (from the table or the CLI): no second Start; a Kill stops it.
    el.row = row("starting");
    await el.updateComplete;
    expect([menu(), foot()]).toEqual([["Copy output", "Kill"], ["Show log", "Close pane"]]);
    el.row = row("restarting");
    await el.updateComplete;
    expect([menu(), foot()]).toEqual([["Copy output"], ["Show log"]]);
    el.row = row("stopped");
    await el.updateComplete;
    expect(menu()).toContain("Start");
    expect(foot()).toEqual(expect.arrayContaining(["Start", "Close pane"]));
    expect(start).not.toHaveBeenCalled();
    // Neither when asked for by another way (/start, the Sessions list).
    el.row = row("starting");
    await el.start();
    await el.switchConversation(null);
    expect(ipc.starts).toBe(0);
    el.row = row("stopped");
    await el.start();
    expect(ipc.starts).toBe(1);
  });

  it("a_pane_says_that_input_is_off_while_a_snapshot_is_taken", async () => {
    const el = document.createElement("nsb-pane");
    document.body.append(el);
    el.pane = paneOf({ agent: "claude" });
    el.row = row("snapshotting");
    await el.updateComplete;
    const head = () => el.shadowRoot!.querySelector(".loading .head")?.textContent?.trim();
    // It runs: only the chip says so, and typing goes on.
    const chip = () => el.shadowRoot!.querySelector(".chip.state")?.textContent?.trim();
    const terminal = () => el.shadowRoot!.querySelector("nsb-terminal") as unknown as { paused: boolean };
    expect([head(), chip(), terminal().paused]).toEqual([undefined, "Snapshotting", false]);
    // On hold for the copy.
    el.row = row("held");
    await el.updateComplete;
    expect([head(), chip()]).toEqual(["Taking a snapshot", "Snapshotting"]);
    expect(el.shadowRoot!.querySelector(".loading .msg")?.textContent).toMatch(/Input is off until then/);
    expect(terminal().paused).toBe(true);
    // Text sent from the palette is not dropped silently.
    el.sendText("hello");
    expect(noticeStore.items[0]).toMatchObject({ title: "A snapshot of web is being taken" });
    el.row = row("running");
    await el.updateComplete;
    await el.updateComplete;
    expect(head()).not.toBe("Taking a snapshot");
  });

  it("a_confirm_that_stops_it_says_that_the_snapshot_is_lost", async () => {
    const el = await mount([row("snapshotting"), row("running", { name: "b" })]);
    el.requestAction("web", "kill");
    expect(el.confirm?.body).toMatch(/The snapshot being taken of it is discarded\.$/);
    el.requestAction("b", "kill");
    expect((el.confirm as { body?: string } | null)?.body).not.toContain("snapshot");
    // Restart and Stop ask only then.
    for (const [action, title] of [["restart", "Restart web?"], ["stop", "Stop web?"]] as const) {
      el.confirm = null;
      el.requestAction("web", action);
      expect(el.confirm).toMatchObject({ title, body: expect.stringMatching(/The snapshot being taken of it is discarded\.$/) });
      el.confirm = null;
      el.requestAction("b", action);
      expect(el.confirm).toBeNull();
    }
    // A bulk delete names them.
    el.picked = ["web", "b"];
    await el.requestBulkDelete();
    expect((el.confirm as { body?: string } | null)?.body).toContain("The snapshot being taken of web is discarded.");
  });

  it("counts_and_the_running_filter_agree", () => {
    const all = (["starting", "running", "pausing", "paused", "resuming", "stopping", "restarting", "removing", "stopped", "error"] as State[]).map((s) => row(s, { name: s }));
    expect([runningCount(all), startingCount(all)]).toEqual([2, 1]);
    // Its VM is up: a sandbox being killed does not vanish from the filtered table.
    expect(filterRows(all, "running", "").map((r) => r.name)).toEqual(["running", "pausing", "paused", "resuming", "stopping", "restarting"]);
    expect(filterRows(all, "stopped", "").map((r) => r.name)).toEqual(["stopped", "error"]);
  });

  it("bulk_delete_leaves_out_what_is_being_acted_on", async () => {
    const el = await mount([row("running", { name: "a" }), row("stopping", { name: "b" }), row("stopped", { name: "c" })]);
    const boxes = () => [...el.shadowRoot!.querySelectorAll<HTMLElement & { disabled: boolean; label: string }>("nsb-checkbox")];
    expect(boxes().map((b) => b.disabled)).toEqual([false, false, true, false]);
    expect(boxes()[2].title).toBe("b is stopping");
    boxes()[0].click();
    await el.updateComplete;
    expect(el.picked).toEqual(["a", "c"]);
    // One that starts stopping is unticked; asked for while the dialog was open, it is skipped.
    await el.requestBulkDelete();
    el.applyPatch({ upserted: [row("restarting", { name: "a" })], removed: [] });
    await el.updateComplete;
    expect(el.picked).toEqual(["c"]);
    await el.confirm?.run();
    expect(ipc.actions).toEqual(["c:remove"]);
    expect(noticeStore.items[0]).toMatchObject({ title: "1 sandbox removed, 1 skipped", detail: "Skipped: a (is restarting)." });
  });

  it("the_palette_offers_a_command_only_where_the_state_allows_it", () => {
    const pane = { id: 1, sandbox: "web", agent: "claude", branch: null, status: { kind: "Connected" } } as Pane;
    const at = (command: string, r: SandboxRow) => {
      const g = paletteGroups(`${command} `, [{ group: "Argument", label: "web", insert: `${command} 0`, detail: "", command, pane_id: 1 }], [pane], [r], [], 0);
      return g[0].rows[0];
    };
    expect(at("/kill", row("stopping"))).toMatchObject({ detail: "web is stopping", disabled: "web is stopping" });
    expect(at("/kill", row("stopping", { overdue: true })).disabled).toBeUndefined();
    expect(at("/kill", row("running")).disabled).toBeUndefined();
    expect(at("/pause", row("paused")).disabled).toBe("web is already paused");
    expect(at("/resume", row("paused"))).toMatchObject({ detail: "panel 0 · paused" });
    // It may be paused from the CLI: a running row takes a Resume.
    expect(at("/resume", row("running")).disabled).toBeUndefined();
    expect(at("/stop", row("stopped")).disabled).toBe("web is not running");
    expect(at("/logs", row("stopping")).disabled).toBeUndefined();
  });

  it("the_panel_menu_follows_the_same_rule", async () => {
    const el = document.createElement("nsb-ws-drawer");
    el.pane = paneOf({});
    el.row = row("running");
    document.body.append(el);
    const items = async (r: SandboxRow) => {
      el.row = r;
      await el.updateComplete;
      const menu = el.shadowRoot?.querySelector("nsb-menu") as unknown as { items: { value?: string; disabled?: boolean; title?: string }[] };
      const icons = [...(el.shadowRoot?.querySelectorAll<HTMLElement & { disabled: boolean }>(".act") ?? [])].map((b) => ({ value: b.dataset.action, disabled: b.disabled, title: b.title }));
      return [...icons, ...menu.items].filter((i) => ["resume", "restart", "stop", "kill"].includes(i.value ?? "")).map((i) => `${i.value}${i.disabled ? ` (${i.title})` : ""}`);
    };
    expect(await items(row("running"))).toEqual(["restart", "stop", "kill"]);
    expect(await items(row("stopping"))).toEqual(["restart (web is stopping)", "stop (web is stopping)", "kill (web is stopping)"]);
    expect(await items(row("stopping", { overdue: true }))).toEqual(["restart (web is stopping)", "stop (web is stopping)", "kill"]);
    expect(await items(row("paused"))).toEqual(["resume", "restart", "stop", "kill"]);
    expect(await items(row("stopped"))).toEqual(["kill"]);
  });

  it("a_paused_pane_says_so_takes_no_input_and_resumes", async () => {
    const el = document.createElement("nsb-pane");
    el.pane = paneOf({});
    el.row = row("running");
    document.body.append(el);
    await el.updateComplete;
    const root = el.shadowRoot!;
    await vi.waitFor(() => expect(ipc.opens).toBe(1));
    expect(root.querySelector(".paused")).toBeNull();
    el.row = row("paused");
    await el.updateComplete;
    expect(root.querySelector(".ph .chip.state")?.textContent).toBe("Paused");
    expect(root.querySelector(".paused .head")?.textContent).toBe("Paused");
    el.sendText("ls");
    expect(ipc.inputs).toBe(0);
    expect(noticeStore.items[0]).toMatchObject({ title: "web is paused", action: { label: "Resume" } });
    // Its menu: Resume and Kill, no Reconnect.
    el.menuOpen = true;
    await el.updateComplete;
    expect([...root.querySelectorAll(".menu button")].map((b) => b.textContent?.trim())).toEqual(["Resume", "Copy output", "Kill"]);
    root.querySelector<HTMLElement>(".paused nsb-button.resume")?.click();
    await vi.waitFor(() => expect(ipc.actions).toEqual(["web:resume"]));
    el.row = row("running");
    await el.updateComplete;
    expect(root.querySelector(".paused")).toBeNull();
    // The live session went on: not opened again.
    expect(ipc.opens).toBe(1);

    // Stopping (asked for anywhere): Kill is off, with the reason.
    el.row = row("stopping");
    el.menuOpen = true;
    await el.updateComplete;
    const kill = root.querySelector<HTMLButtonElement>(".menu button.danger");
    expect([kill?.disabled, kill?.title]).toEqual([true, "web is stopping"]);
  });

  it("a_pane_restored_on_a_paused_sandbox_opens_its_terminal_on_resume", async () => {
    const el = document.createElement("nsb-pane");
    el.pane = paneOf({ status: { kind: "Loading", step: "Reattaching terminal" } });
    el.row = row("paused");
    document.body.append(el);
    await el.updateComplete;
    await new Promise((r) => setTimeout(r, 20));
    expect(ipc.opens).toBe(0);
    expect(el.shadowRoot?.querySelector(".paused")).not.toBeNull();
    el.row = row("running");
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.opens).toBe(1));
  });

  it("restart_and_recreate_in_the_panels_are_off_while_it_stops", async () => {
    const env = document.createElement("nsb-panel-env");
    env.sandbox = "web";
    env.env = { sandbox: "web", entries: [], picks: { picked: [], excluded: [] }, env_file: null, env_file_error: null, own: [], pending: true, managed: true, changed_since_start: false, recreate_blocked: null, recreate_keeps: null };
    env.acting = "web is stopping";
    document.body.append(env);
    const skills = document.createElement("nsb-sandbox-skills");
    const mcp = document.createElement("nsb-sandbox-mcp");
    for (const el of [skills, mcp]) {
      el.acting = "web is stopping";
      document.body.append(el);
      // Read already: only the dialog's buttons matter here.
      el.view = { restart_pending: true, supported: true, managed: true, effective: [], readonly_files: [], yml: [], skipped_ids: [], picks: { picked: [], excluded: [] }, pending_ids: [], pending_changes: 0, can_recreate: true } as never;
      await el.updateComplete;
    }
    await env.updateComplete;
    const off = (el: Element, text: string) => {
      const b = [...(el.shadowRoot?.querySelectorAll<HTMLElement & { disabled: boolean }>("nsb-button") ?? [])].find((x) => x.textContent?.trim() === text);
      return [b?.disabled, b?.title];
    };
    expect(off(env, "Apply and recreate")).toEqual([true, "web is stopping"]);
    expect(off(skills, "Restart")).toEqual([true, "web is stopping"]);
    expect(off(mcp, "Restart now")).toEqual([true, "web is stopping"]);
  });

  it("no_snapshot_or_fork_of_a_paused_sandbox", async () => {
    const off = (state: State) => drawerMenu(row(state), CAPS, true).flatMap((e) => ("value" in e && e.disabled ? [`${e.value}: ${e.title}`] : []));
    expect(off("running")).toEqual([]);
    expect(off("paused")).toEqual(["snapshot: web is paused. Resume it first", "fork: web is paused. Resume it first"]);
  });

  it("the_files_tab_waits_for_a_paused_guest", async () => {
    const el = document.createElement("nsb-drawer-files");
    el.sandbox = "web";
    el.capabilities = CAPS;
    el.blocked = blocked("guest", row("paused"));
    document.body.append(el);
    await el.updateComplete;
    expect(ipc.files).toEqual([]);
    expect(el.shadowRoot?.querySelector(".blocked")?.textContent).toBe("web is paused. Resume it first.");
    const upload = el.shadowRoot?.querySelector<HTMLButtonElement>(".bar .btn");
    expect([upload?.disabled, upload?.title]).toEqual([true, "web is paused. Resume it first"]);
    el.blocked = null;
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.files).toEqual(["/"]));
    expect(el.shadowRoot?.querySelector(".blocked")).toBeNull();
  });
});

function paneOf(over: Partial<Pane>): Pane {
  return { id: 1, sandbox: "web", agent: "claude", display_name: null, model: null, project_id: null, folders: [], project: null, branch: null, folder: false, mode: "Interactive", status: { kind: "Connected" }, startup: null, stopping: null, resumable: false, ...over };
}
