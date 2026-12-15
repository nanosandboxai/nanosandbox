// The Workspace's sandbox panel (panel-variants.html, variant C): summary
// card, count chips that open sheets, changed files with the inline diff
// preview, the actions bar (icons only when narrow) and the Env sheet host.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ChangedFile } from "../src/ipc/bindings/ChangedFile";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { SandboxEnv } from "../src/ipc/bindings/SandboxEnv";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import { clearIpc, ipcCalls, stubIpc, type IpcHandlers } from "./support/ipc";
import { HEADLESS_SHELL, NARROW_PANEL, deltaParts, envCount, panelTone, type NsbWsDrawer, type PanelActionDetail } from "../src/components/nsb-ws-drawer";
import "../src/components/nsb-ws-drawer";
import type { NsbPanelEnv } from "../src/components/nsb-panel-env";
import type { NsbSheet } from "@nanosandbox/ui/sheet";
import type { NsbMenu } from "@nanosandbox/ui/menu";
import { noticeStore } from "../src/notices";

const PANE: Pane = {
  id: 1,
  sandbox: "claude-3cf31efa",
  agent: "claude",
  display_name: null,
  model: "opus-4",
  project: "/Users/me/code/examples",
  branch: "nanosb/3cf31efa",
  folder: false,
  mode: "Interactive",
  status: { kind: "Connected" },
  startup: null,
  stopping: null,
  resumable: false
};

const ROW: SandboxRow = {
  name: "claude-3cf31efa",
  image: "claude:latest",
  agent: "claude",
  model: "opus-4",
  state: "running",
  exit_code: null,
  ports: [],
  project: "/Users/me/code/examples",
  branch: "nanosb/3cf31efa",
  started_at_ms: 1_000_000,
  labels: {}
};

const FILES: ChangedFile[] = [
  { status: "M", path: "src/supervisor/client.rs", added: 18, removed: 2 },
  { status: "M", path: "src/lib.rs", added: 1, removed: 0 },
  { status: "?", path: "tests/retry.rs", added: 42, removed: 0 },
  { status: "M", path: "logo.png", added: null, removed: null }
];

const ENV: SandboxEnv = {
  sandbox: "claude-3cf31efa",
  entries: [
    { id: "00000000000000a1", kind: "secret", name: "GITHUB_TOKEN", variable: "GITHUB_TOKEN", value: null, default: true, ticked: true, missing: false },
    { id: "00000000000000b1", kind: "env", name: "NODE_ENV", variable: "NODE_ENV", value: "development", default: true, ticked: true, missing: false },
    { id: "00000000000000b2", kind: "env", name: "RUST_LOG", variable: "RUST_LOG", value: "info", default: true, ticked: false, missing: false },
    { id: "00000000000000b3", kind: "env", name: "RUST_LOG (claude-3cf31efa)", variable: "RUST_LOG", value: "debug", default: false, ticked: true, missing: false },
    { id: "00000000000000b4", kind: "env", name: "UNUSED", variable: "UNUSED", value: "x", default: false, ticked: false, missing: false }
  ],
  picks: { picked: ["00000000000000b3"], excluded: [] },
  env_file: null,
  env_file_error: null,
  pending: false,
  managed: true,
  changed_since_start: false,
  recreate_blocked: null
};

const ALL_CAPS = ["lifecycle", "exec_pty", "metrics", "snapshots", "fs", "fs_write_relay"];

function handlers(over: IpcHandlers = {}): IpcHandlers {
  return {
    pane_changed_files: () => FILES,
    sandbox_mcp_get: () => ({ sandbox: "claude-3cf31efa", managed: true, supported: true, agent: "claude", effective: [], picks: { picked: [], excluded: [] }, pending_changes: 0, pending_ids: [], restart_pending: false, yml: [{ name: "github", summary: "github-mcp", remote: false, enabled: true }], skipped_ids: [], conflict_ids: [], can_recreate: true }),
    mcp_list: () => [],
    sandbox_env_get: () => ENV,
    store_list: () => ({ entries: [], store: "encrypted secret store" }),
    snapshot_list: () => [
      { id: "a", sandbox: "claude-3cf31efa", image: "i", created_at_ms: 1, includes_memory: false },
      { id: "b", sandbox: "claude-3cf31efa", image: "i", created_at_ms: 2, includes_memory: false }
    ],
    pane_file_diff: (a) => ({ lines: ["@@ -1,2 +1,2 @@", " fn x() {", `-  old(${String(a.path)})`, "+  new()"], truncated: true, binary: false, folder: false }),
    ...over
  };
}

const root = (el: Element) => el.shadowRoot as ShadowRoot;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();

async function mount(props: Partial<NsbWsDrawer> = {}, over: IpcHandlers = {}): Promise<NsbWsDrawer> {
  stubIpc(handlers(over));
  const el = document.createElement("nsb-ws-drawer");
  Object.assign(el, { pane: PANE, row: ROW, capabilities: ALL_CAPS, now: 1_000_000 + 14 * 60_000, ...props });
  document.body.append(el);
  await el.updateComplete;
  await vi.waitFor(() => expect(root(el).querySelectorAll("button.file").length).toBe(FILES.length));
  await vi.waitFor(() => expect(text(root(el).querySelector(".counts"))).toBe("Env 3 MCP 1 Snapshots 2"));
  return el;
}

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
});

describe("nsb-ws-drawer", () => {
  it("keeps_the_skills_sections_staged_ticks_across_workspace_snapshots", async () => {
    const skill = (id: string, name: string, on: boolean) => ({ id, name, description: name, source: { kind: "custom" as const, from: null }, default: on, content_hash: id, changed_ms: 0 });
    const view = { sandbox: PANE.sandbox, managed: true, supported: true, effective: [], picks: { picked: [], excluded: [] }, pending_changes: 0, pending_ids: [], restart_pending: false, readonly_files: [], can_recreate: true };
    const el = await mount({}, { sandbox_skills_get: () => view, skills_list: () => [skill("a", "code-review", true), skill("c", "pdf", false)] });
    const section = () => root(el).querySelector<HTMLElement & { staged: unknown; updateComplete: Promise<unknown> }>("nsb-sandbox-skills")!;
    await vi.waitFor(() => expect(section().shadowRoot?.querySelector("nsb-skill-picker")).not.toBeNull());
    const picker = section().shadowRoot!.querySelector("nsb-skill-picker")!;
    await (picker as unknown as { updateComplete: Promise<unknown> }).updateComplete;
    const box = picker.shadowRoot!.querySelector<HTMLElement & { checked: boolean }>('.it[data-id="c"] nsb-checkbox')!;
    box.checked = true;
    box.dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
    await section().updateComplete;
    expect(section().staged).toEqual({ picked: ["c"], excluded: [] });
    // Workspace snapshots replace the pane object: the same pane, then a restart (Loading) and back.
    for (const status of [{ kind: "Connected" }, { kind: "Loading", step: "Image" }, { kind: "Connected" }] as Pane["status"][]) {
      el.pane = { ...PANE, status };
      await el.updateComplete;
      await new Promise((r) => setTimeout(r, 0));
      await section().updateComplete;
    }
    expect(section()).toBe(root(el).querySelector("nsb-sandbox-skills"));
    expect(section().staged).toEqual({ picked: ["c"], excluded: [] });
    expect(text(section().shadowRoot!.querySelector(".unapplied"))).toContain("1 change not applied");
  });

  it("shows_the_mcp_servers_section_below_skills", async () => {
    const el = await mount();
    const body = root(el).querySelector(".body")!;
    const sections = [...body.children].map((c) => c.localName);
    expect(sections.indexOf("nsb-sandbox-mcp")).toBe(sections.indexOf("nsb-sandbox-skills") + 1);
    const mcp = body.querySelector<HTMLElement & { sandbox: string; variant: string }>("nsb-sandbox-mcp")!;
    expect([mcp.sandbox, mcp.variant]).toEqual([PANE.sandbox, "panel"]);
    // Its sandbox.yml server, read-only, under the panel's MCP servers cap.
    await vi.waitFor(() => expect(text(mcp.shadowRoot?.querySelector("nsb-mcp-picker")?.shadowRoot?.querySelector(".it.yml"))).toContain("github"));
  });

  it("summarises_the_sandbox", async () => {
    const el = await mount({ metrics: { name: "claude-3cf31efa", cpu_pct: 38.4, mem_bytes: 1.2 * 1024 ** 3, mem_total_bytes: 4 * 1024 ** 3, disk_bytes: 0 } });
    const r = root(el);
    expect(text(r.querySelector(".summary .line"))).toBe("claude opus-4 up 14m");
    expect(r.querySelector("nsb-status-dot")?.getAttribute("tone")).toBe("ok");
    expect(text(r.querySelector(".where"))).toBe("examples ·⎇ nanosb/3cf31efa");
    expect(text(r.querySelector(".meters"))).toBe("CPU 38 % RAM 1.2 GB / 4.0 GB");
    const bars = [...r.querySelectorAll<HTMLElement & { value: number }>(".meters nsb-progress")].map((p) => Math.round(p.value));
    expect(bars).toEqual([38, 30]);
    // The More menu: Restart, Stop, Kill, Open in Sandboxes, Copy name (no "…").
    const menu = r.querySelector<NsbMenu>("nsb-menu");
    expect(menu?.items.flatMap((i) => ("label" in i ? [i.label] : []))).toEqual(["Restart", "Stop", "Kill", "Open in Sandboxes", "Copy name"]);
    expect(r.querySelector("nsb-menu nsb-icon-button")?.getAttribute("label")).toBe("More actions for claude-3cf31efa");
  });

  it("a_folder_pane_has_nothing_to_review", async () => {
    stubIpc(handlers());
    const el = document.createElement("nsb-ws-drawer");
    Object.assign(el, { pane: { ...PANE, branch: null, folder: true }, row: ROW, capabilities: ALL_CAPS, now: 1_000_000 });
    document.body.append(el);
    await el.updateComplete;
    const r = root(el);
    await vi.waitFor(() => expect(text(r.querySelector(".counts"))).toBe("Env 3 MCP 1 Snapshots 2"));
    expect(text(r.querySelector(".body .note"))).toBe("Works directly in the folder: nothing to review.");
    expect(r.querySelectorAll("button.file")).toHaveLength(0);
    expect(ipcCalls).not.toContain("pane_changed_files");
    expect(r.querySelector('nsb-icon-button[label="Refresh changed files"]')).toBeNull();
    expect(text(r.querySelector(".where"))).toBe("examples ·folder");
    const diff = [...r.querySelectorAll<HTMLElement & { disabled: boolean }>(".bar nsb-button")].find((b) => b.textContent?.includes("Diff"));
    expect(diff?.disabled).toBe(true);
  });

  it("hides_the_meters_without_the_metrics_capability", async () => {
    const el = await mount({ capabilities: ["lifecycle", "snapshots"] });
    expect(root(el).querySelector(".meters")).toBeNull();
    // Stopped, with the capability: the meters stay, with no values.
    el.capabilities = ALL_CAPS;
    el.row = { ...ROW, state: "stopped", started_at_ms: null };
    await el.updateComplete;
    expect(text(root(el).querySelector(".meters"))).toBe("CPU — RAM —");
    expect(root(el).querySelector("nsb-status-dot")?.getAttribute("tone")).toBe("idle");
    expect(text(root(el).querySelector(".summary .line"))).toBe("claude opus-4");
  });

  it("opens_a_sheet_from_each_count_chip", async () => {
    const el = await mount();
    const r = root(el);
    const chips = [...r.querySelectorAll<HTMLElementTagNameMap["nsb-chip"]>("nsb-chip.count")];
    // The kit's interactive chip, not a hand-rolled button around it.
    expect(r.querySelector("button.count")).toBeNull();
    expect(chips.map((c) => [c.interactive, c.haspopup])).toEqual([
      [true, "dialog"],
      [true, "dialog"],
      [true, "dialog"]
    ]);
    const open = () => [...r.querySelectorAll<NsbSheet>("nsb-sheet")].filter((s) => s.open).map((s) => s.heading);
    expect(open()).toEqual([]);
    chips[0]?.click();
    await el.updateComplete;
    expect(open()).toEqual(["Environment"]);
    const env = r.querySelector<NsbPanelEnv>("nsb-panel-env");
    expect([env?.sandbox, env?.env?.entries.length, env?.store]).toEqual(["claude-3cf31efa", 5, "encrypted secret store"]);
    el.sheet = null;
    chips[1]?.click();
    await el.updateComplete;
    expect(open()).toEqual(["MCP servers"]);
    expect(r.querySelector<HTMLElement & { sandbox: string; variant: string }>("nsb-sheet.mcp-sheet nsb-sandbox-mcp")?.sandbox).toBe("claude-3cf31efa");
    el.sheet = null;
    chips[2]?.click();
    await el.updateComplete;
    expect(open()).toEqual(["Snapshots"]);
    expect(r.querySelector<HTMLElement & { sandbox: string }>("nsb-drawer-snapshots")?.sandbox).toBe("claude-3cf31efa");
    // Without the snapshots capability there is no Snapshots chip.
    el.capabilities = ["metrics"];
    await el.updateComplete;
    expect(text(r.querySelector(".counts"))).toBe("Env 3 MCP 1");
  });

  it("lists_changed_files_with_counts_and_toggles_the_diff_preview", async () => {
    const el = await mount();
    const r = root(el);
    const rows = [...r.querySelectorAll<HTMLButtonElement>("button.file")];
    expect(rows.map((b) => text(b))).toEqual(["M src/supervisor/client.rs +18 −2", "M src/lib.rs +1", "? tests/retry.rs +42", "M logo.png"]);
    expect(rows[0]?.querySelector(".path")?.getAttribute("title")).toBe("src/supervisor/client.rs");
    expect(text(r.querySelector(".secthd"))).toBe("Changed files4");
    rows[0]?.click();
    await vi.waitFor(() => expect(r.querySelectorAll(".diffprev div").length).toBe(5));
    expect(rows[0]?.getAttribute("aria-expanded")).toBe("true");
    const lines = [...r.querySelectorAll(".diffprev div")].map((d) => [d.className, d.textContent]);
    expect(lines).toEqual([
      ["h", "@@ -1,2 +1,2 @@"],
      ["", " fn x() {"],
      ["m", "-  old(src/supervisor/client.rs)"],
      ["p", "+  new()"],
      ["more", "Showing the first 4 lines · Diff shows all."]
    ]);
    // A second click hides it; opening it again does not read it again.
    rows[0]?.click();
    await el.updateComplete;
    expect(r.querySelector(".diffprev")).toBeNull();
    expect(rows[0]?.getAttribute("aria-expanded")).toBe("false");
    rows[0]?.click();
    await el.updateComplete;
    expect(ipcCalls.filter((c) => c === "pane_file_diff")).toHaveLength(1);
    // Another file: the first closes.
    rows[1]?.click();
    await vi.waitFor(() => expect(text(r.querySelector(".diffprev"))).toContain("old(src/lib.rs)"));
    expect(r.querySelectorAll(".diffprev")).toHaveLength(1);
  });

  it("shows_why_a_preview_or_the_list_cannot_be_read", async () => {
    const el = await mount({}, { pane_file_diff: (a) => ({ lines: [], truncated: false, binary: a.path !== "tests/retry.rs", folder: a.path === "tests/retry.rs" }) });
    const r = root(el);
    r.querySelector<HTMLButtonElement>("button.file")?.click();
    await vi.waitFor(() => expect(text(r.querySelector(".diffprev"))).toBe("Binary file: no preview."));
    // An untracked folder (`dir/`) says so instead.
    r.querySelectorAll<HTMLButtonElement>("button.file")[2]?.click();
    await vi.waitFor(() => expect(text(r.querySelector(".diffprev"))).toBe("Folder: no preview."));
    // A pane with no project clone keeps the list's empty state.
    stubIpc(handlers({ pane_changed_files: () => Promise.reject({ code: "NotFound", message: "no project clone for this pane" }) }));
    el.pane = { ...PANE, id: 2, project: null, branch: null };
    await vi.waitFor(() => expect(text(r.querySelector(".body .note"))).toBe("No project clone for this pane."));
    expect(text(r.querySelector(".where"))).toBe("claude-3cf31efa");
  });

  it("shows_the_actions_bar_with_icons_only_when_narrow", async () => {
    const el = await mount();
    const r = root(el);
    const labels = () => [...r.querySelectorAll<HTMLElement & { label: string }>(".bar nsb-button")].map((b) => [text(b), b.label, b.hasAttribute("icon-only")]);
    expect(labels()).toEqual([
      ["Diff", "", false],
      ["Upload", "", false],
      ["Env", "", false],
      ["Shell", "", false]
    ]);
    expect(r.querySelectorAll(".bar nsb-tooltip")).toHaveLength(0);
    el.width = NARROW_PANEL - 1;
    await el.updateComplete;
    expect(labels()).toEqual([
      ["", "Diff", true],
      ["", "Upload", true],
      ["", "Env", true],
      ["", "Shell", true]
    ]);
    const tips = [...r.querySelectorAll<HTMLElement & { text: string }>(".bar nsb-tooltip")].map((t) => t.text);
    expect(tips).toEqual([
      "Show the diff of this sandbox's work",
      "Upload host files into claude-3cf31efa:/home/developer/.uploads",
      "Environment variables of claude-3cf31efa",
      "Focus this sandbox's terminal"
    ]);
    // Every bar button carries an SVG icon.
    expect([...r.querySelectorAll(".bar nsb-button")].every((b) => b.querySelector('svg[slot="icon"]') !== null)).toBe(true);
  });

  it("bar_actions_show_the_diff_open_env_and_ask_for_the_shell", async () => {
    const el = await mount({}, { pane_diff: () => "M\tsrc/lib.rs" });
    const r = root(el);
    const seen: unknown[] = [];
    el.addEventListener("nsb-show", (e) => seen.push((e as CustomEvent).detail));
    el.addEventListener("nsb-panel-action", (e) => seen.push((e as CustomEvent<PanelActionDetail>).detail));
    const bar = [...r.querySelectorAll<HTMLElement>(".bar nsb-button")];
    bar[0]?.click();
    await vi.waitFor(() => expect(seen).toEqual([{ text: "M\tsrc/lib.rs", error: false }]));
    bar[2]?.click();
    await el.updateComplete;
    expect(el.sheet).toBe("env");
    bar[3]?.click();
    expect(seen.at(-1)).toEqual({ action: "shell", id: 1 });
  });

  it("stop_asks_first_and_restart_runs_at_once", async () => {
    const actions: unknown[] = [];
    const el = await mount({}, { sandbox_action: (a) => void actions.push([a.name, a.action]) });
    await el.onMenu("restart");
    expect(actions).toEqual([["claude-3cf31efa", "restart"]]);
    expect(noticeStore.items[0]).toMatchObject({ tone: "info", title: "Restarting claude-3cf31efa" });
    await el.onMenu("stop");
    await el.updateComplete;
    const dialog = root(el).querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.confirm");
    expect([dialog?.open, dialog?.heading]).toEqual([true, "Stop claude-3cf31efa?"]);
    expect(actions).toHaveLength(1);
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await vi.waitFor(() => expect(actions).toEqual([["claude-3cf31efa", "restart"], ["claude-3cf31efa", "stop"]]));
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "claude-3cf31efa stopped" }));
    // Open in Sandboxes names the sandbox; Kill goes to the Workspace's confirm.
    const seen: unknown[] = [];
    el.addEventListener("nsb-open-sandbox", (e) => seen.push((e as CustomEvent).detail));
    el.addEventListener("nsb-panel-action", (e) => seen.push((e as CustomEvent).detail));
    await el.onMenu("sandboxes");
    await el.onMenu("kill");
    expect(seen).toEqual(["claude-3cf31efa", { action: "kill", id: 1 }]);
  });

  it("a_preview_answer_from_before_a_refresh_is_dropped", async () => {
    let answer: (v: unknown) => void = () => undefined;
    const el = await mount({}, { pane_file_diff: () => new Promise((res) => (answer = res)) });
    const r = root(el);
    r.querySelector<HTMLButtonElement>("button.file")?.click();
    await vi.waitFor(() => expect(text(r.querySelector(".diffprev"))).toBe("Loading…"));
    // Refresh while the preview is in flight, then reopen the same file.
    r.querySelector<HTMLElement>(".secthd nsb-icon-button")?.click();
    await vi.waitFor(() => expect(r.querySelector(".diffprev")).toBeNull());
    answer({ lines: ["@@ stale @@"], truncated: false, binary: false, folder: false });
    await new Promise((res) => setTimeout(res, 0));
    await el.updateComplete;
    expect(r.querySelector(".diffprev")).toBeNull();
    expect((el as unknown as { previews: Map<string, unknown> }).previews.size).toBe(0);
  });

  it("works_before_the_sandbox_row_is_loaded", async () => {
    const el = await mount({ row: null, metrics: { name: "claude-3cf31efa", cpu_pct: 20, mem_bytes: 1024 ** 3, mem_total_bytes: 0, disk_bytes: 0 } });
    const r = root(el);
    expect(text(r.querySelector(".meters"))).toBe("CPU 20 % RAM 1.0 GB");
    el.sheet = "snapshots";
    await el.updateComplete;
    expect(r.querySelector("nsb-drawer-snapshots")).toBeNull();
    expect(text(r.querySelector("nsb-sheet.snapshots .note"))).toBe("Loading…");
    el.row = { ...ROW, state: "stopped" };
    await el.updateComplete;
    expect(r.querySelector<HTMLElement & { state: string }>("nsb-drawer-snapshots")?.state).toBe("stopped");
  });

  it("disables_shell_on_a_headless_pane", async () => {
    const el = await mount({ pane: { ...PANE, mode: "Headless" } });
    const shell = [...root(el).querySelectorAll<HTMLElement & { disabled: boolean }>(".bar nsb-button")][3];
    expect([text(shell), shell?.disabled, shell?.title]).toEqual(["Shell", true, HEADLESS_SHELL]);
    el.width = NARROW_PANEL - 1;
    await el.updateComplete;
    expect([...root(el).querySelectorAll<HTMLElement & { text: string }>(".bar nsb-tooltip")].at(-1)?.text).toBe(HEADLESS_SHELL);
  });

  it("reads_the_env_again_when_the_pane_finishes_starting", async () => {
    // While starting, the clone isn't open yet, so recreate is blocked; once
    // the pane connects the reason must not linger.
    let blocked: string | null = "This sandbox's project clone isn't open in a pane.";
    let reads = 0;
    const el = await mount(
      { pane: { ...PANE, status: { kind: "Loading", step: "Booting microVM" } } },
      {
        sandbox_env_get: () => {
          reads++;
          return { ...ENV, pending: true, recreate_blocked: blocked };
        }
      }
    );
    await vi.waitFor(() => expect(el.env?.recreate_blocked).toBe(blocked));
    const before = reads;
    blocked = null;
    el.pane = { ...PANE, status: { kind: "Connected" } };
    await el.updateComplete;
    await vi.waitFor(() => expect(reads).toBe(before + 1));
    await vi.waitFor(() => expect(el.env?.recreate_blocked).toBeNull());
    // The same status again reads nothing.
    el.pane = { ...PANE, status: { kind: "Connected" } };
    await el.updateComplete;
    expect(reads).toBe(before + 1);
  });

  it("helpers", () => {
    expect(deltaParts({ status: "D", path: "x", added: 0, removed: 9 })).toEqual({ add: null, del: "−9" });
    expect(deltaParts({ status: "M", path: "x", added: null, removed: null })).toEqual({ add: null, del: null });
    expect(envCount(ENV)).toBe(3);
    expect(panelTone(PANE, null)).toBe("ok");
    expect(panelTone({ ...PANE, status: { kind: "Loading", step: "x" } }, null)).toBe("warn");
    expect(panelTone(PANE, { ...ROW, state: "error" })).toBe("error");
  });
});
