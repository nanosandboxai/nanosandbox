// The Workspace's sandbox panel (panel-variants.html, variant C; sections
// index.html 3f–3h): summary card, the folding Skills / MCP servers /
// Changed files sections (inline diff preview), the shared changes bar,
// the actions bar (icons only when narrow) and the Env / Snapshots sheets.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ChangedFile } from "../src/ipc/bindings/ChangedFile";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { SandboxEnv } from "../src/ipc/bindings/SandboxEnv";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import { clearIpc, ipcCalls, stubIpc, type IpcHandlers } from "./support/ipc";
import { FOLDER_NO_CHANGES, NARROW_PANEL, deltaParts, panelTone, type NsbWsDrawer, type PanelActionDetail } from "../src/components/nsb-ws-drawer";
import type { NsbDisclosure } from "@nanosandbox/ui/disclosure";
import type { McpEntry } from "../src/ipc/bindings/McpEntry";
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
  overdue: false, saving_bytes: null,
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
  recreate_blocked: null,
  recreate_keeps: { work: "Clone", disk: "Kept", headless: false }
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
  await vi.waitFor(() => expect(el.env).not.toBeNull());
  return el;
}

afterEach(() => {
  // A remove moves focus to a row inside the panel: drop it before the tree goes (happy-dom keeps a detached focus).
  (document.activeElement as HTMLElement | null)?.blur?.();
  document.body.innerHTML = "";
  localStorage.clear();
  clearIpc();
});

const filesSection = (el: NsbWsDrawer) => root(el).querySelector<NsbDisclosure>("section.files nsb-disclosure")!;

describe("nsb-ws-drawer", () => {
  it("keeps_the_skills_sections_staged_ticks_across_workspace_snapshots", async () => {
    const skill = (id: string, name: string, on: boolean) => ({ id, name, description: name, source: { kind: "custom" as const, from: null }, default: on, content_hash: id, changed_ms: 0 });
    const view = { sandbox: PANE.sandbox, managed: true, supported: true, effective: [], picks: { picked: [], excluded: [] }, pending_changes: 0, pending_ids: [], restart_pending: false, readonly_files: [], can_recreate: true };
    const el = await mount({}, { sandbox_skills_get: () => view, skills_list: () => [skill("a", "code-review", true), skill("c", "pdf", false)] });
    const section = () => root(el).querySelector<HTMLElement & { staged: unknown; updateComplete: Promise<unknown> }>("nsb-sandbox-skills")!;
    await vi.waitFor(() => expect(section().shadowRoot?.querySelector("nsb-skill-picker")).not.toBeNull());
    const picker = section().shadowRoot!.querySelector("nsb-skill-picker")!;
    await (picker as unknown as { updateComplete: Promise<unknown> }).updateComplete;
    // The panel lists only the sandbox's skills: remove the default it has.
    picker.shadowRoot!.querySelector<HTMLElement>('.it[data-id="a"] nsb-icon-button.rm')!.click();
    await section().updateComplete;
    await new Promise((r) => setTimeout(r, 0));
    (picker.shadowRoot!.activeElement as HTMLElement | null)?.blur();
    expect(section().staged).toEqual({ picked: [], excluded: ["a"] });
    // Workspace snapshots replace the pane object: the same pane, then a restart (Loading) and back.
    for (const status of [{ kind: "Connected" }, { kind: "Loading", step: "Image" }, { kind: "Connected" }] as Pane["status"][]) {
      el.pane = { ...PANE, status };
      await el.updateComplete;
      await new Promise((r) => setTimeout(r, 0));
      await section().updateComplete;
    }
    expect(section()).toBe(root(el).querySelector("nsb-sandbox-skills"));
    expect(section().staged).toEqual({ picked: [], excluded: ["a"] });
    // The panel's one changes bar counts it (the section draws none of its own).
    await vi.waitFor(() => expect(text(root(el).querySelector(".changes.unapplied"))).toContain("1 change not applied"));
    expect(section().shadowRoot!.querySelector(".unapplied")).toBeNull();
  });

  it("has no Sessions section for a shell or a headless pane", async () => {
    for (const pane of [{ ...PANE, agent: null }, { ...PANE, mode: "Headless" as const }]) {
      const el = await mount({ pane });
      expect(root(el).querySelector("nsb-sandbox-sessions")).toBeNull();
      expect(root(el).querySelector("nsb-sandbox-skills")).not.toBeNull();
      el.remove();
    }
  });

  it("orders_the_sections_sessions_skills_mcp_servers_then_changed_files", async () => {
    const el = await mount();
    const body = root(el).querySelector(".body")!;
    expect([...body.children].map((c) => `${c.localName}.${c.className}`)).toEqual(["nsb-sandbox-sessions.sessions", "nsb-sandbox-skills.skills", "nsb-sandbox-mcp.mcp", "section.files"]);
    const sessions = body.querySelector<HTMLElement & { paneId: number; paneName: string; agent: string }>("nsb-sandbox-sessions")!;
    expect([sessions.paneId, sessions.agent]).toEqual([PANE.id, PANE.agent]);
    const mcp = body.querySelector<HTMLElement & { sandbox: string; variant: string; sharedBar: boolean }>("nsb-sandbox-mcp")!;
    expect([mcp.sandbox, mcp.variant, mcp.sharedBar]).toEqual([PANE.sandbox, "panel", true]);
    // Changed files folds (remembered as panel.files); its Refresh stays on the header line.
    const files = filesSection(el);
    expect([files.heading, files.count, files.persist, files.open]).toEqual(["Changed files", 4, "panel.files", true]);
    expect(files.querySelector('nsb-icon-button[slot="actions"]')?.getAttribute("label")).toBe("Refresh changed files");
    // Its sandbox.yml server, read-only, under the panel's MCP servers cap.
    await vi.waitFor(() => expect(text(mcp.shadowRoot?.querySelector("nsb-mcp-picker")?.shadowRoot?.querySelector(".it.yml"))).toContain("github"));
  });

  it("summarises_the_sandbox", async () => {
    const el = await mount({ metrics: { name: "claude-3cf31efa", cpu_pct: 38.4, cpus: 2, host_mem_bytes: 2 * 1024 ** 3, mem_bytes: 1.2 * 1024 ** 3, mem_total_bytes: 4 * 1024 ** 3, disk_bytes: 0 } });
    const r = root(el);
    expect(text(r.querySelector(".summary .line"))).toBe("claude opus-4 up 14m");
    expect(r.querySelector("nsb-status-dot")?.getAttribute("tone")).toBe("ok");
    expect(text(r.querySelector(".where"))).toBe("examples ·⎇ nanosb/3cf31efa");
    expect(text(r.querySelector(".meters"))).toBe("CPU 38 % RAM 1.2 GB / 4.0 GB");
    const bars = [...r.querySelectorAll<HTMLElement & { value: number }>(".meters nsb-progress")].map((p) => Math.round(p.value));
    expect(bars).toEqual([38, 30]);
    // What the numbers are of.
    const titles = [...r.querySelectorAll(".meters span")].map((s) => s.getAttribute("title"));
    expect(titles).toEqual(["Of its 2 vCPUs together", "In use: 1.2 GB of 4.0 GB. With its file cache it takes 2.0 GB of this computer's memory."]);
    // The More menu: Restart, Stop, Kill, Snapshots, Open in Sandboxes, Copy name (no "…").
    const menu = r.querySelector<NsbMenu>("nsb-menu");
    expect(menu?.items.flatMap((i) => ("label" in i ? [i.label] : []))).toEqual(["Restart", "Stop", "Kill", "Snapshots", "Open in Sandboxes", "Copy name"]);
    // No Env / MCP / Snapshots count chips.
    expect(r.querySelector(".counts, nsb-chip.count")).toBeNull();
    expect(r.querySelector("nsb-menu nsb-icon-button")?.getAttribute("label")).toBe("More actions for claude-3cf31efa");
  });

  it("a_folder_pane_lists_what_changed_since_the_sandbox_started", async () => {
    stubIpc(
      handlers({
        pane_changed_files: () => [
          { status: "M", path: "sandbox.yml", added: null, removed: null },
          { status: "A", path: "todo-app/new.rs", added: 2, removed: 0 }
        ],
        pane_file_diff: (a) =>
          a.path === "sandbox.yml"
            ? { lines: [" a: 2"], truncated: false, binary: false, folder: false }
            : { lines: ["+fn a() {}", "+fn b() {}"], truncated: false, binary: false, folder: false }
      })
    );
    const el = document.createElement("nsb-ws-drawer");
    Object.assign(el, { pane: { ...PANE, branch: null, folder: true }, row: ROW, capabilities: ALL_CAPS, now: 1_000_000 });
    document.body.append(el);
    await el.updateComplete;
    const r = root(el);
    await vi.waitFor(() => expect(r.querySelectorAll("button.file")).toHaveLength(2));
    expect(ipcCalls).toContain("pane_changed_files");
    expect(filesSection(el).count).toBe(2);
    expect(filesSection(el).querySelector('nsb-icon-button[slot="actions"]')?.getAttribute("label")).toBe("Refresh changed files");
    // A changed file previews as it is now (no earlier copy to diff).
    r.querySelector<HTMLButtonElement>("button.file")?.click();
    await vi.waitFor(() => expect(text(r.querySelector(".diffprev"))).toBe("a: 2"));
    r.querySelectorAll<HTMLButtonElement>("button.file")[1]?.click();
    await vi.waitFor(() => expect(text(r.querySelector(".diffprev"))).toBe("+fn a() {}+fn b() {}"));
    expect(text(r.querySelector(".where"))).toBe("examples ·folder");
    // Diff (the whole clone diff) stays off: there is no clone.
    const diff = [...r.querySelectorAll<HTMLElement & { disabled: boolean }>(".bar nsb-button")].find((b) => b.textContent?.includes("Diff"));
    expect(diff?.disabled).toBe(true);
    // Nothing changed yet.
    stubIpc(handlers({ pane_changed_files: () => [] }));
    await el.refreshFiles();
    await el.updateComplete;
    expect(text(r.querySelector(".files .note"))).toBe(FOLDER_NO_CHANGES);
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

  it("opens_env_from_the_actions_bar_and_snapshots_from_the_more_menu", async () => {
    const el = await mount();
    const r = root(el);
    const open = () => [...r.querySelectorAll<NsbSheet>("nsb-sheet")].filter((s) => s.open).map((s) => s.heading);
    expect(open()).toEqual([]);
    // The MCP servers sheet is gone: MCP servers is the panel's own section.
    expect(r.querySelector("nsb-sheet.mcp-sheet")).toBeNull();
    [...r.querySelectorAll<HTMLElement>(".bar nsb-button")].find((b) => text(b) === "Env")?.click();
    await el.updateComplete;
    expect(open()).toEqual(["Environment"]);
    const env = r.querySelector<NsbPanelEnv>("nsb-panel-env");
    expect([env?.sandbox, env?.env?.entries.length, env?.store]).toEqual(["claude-3cf31efa", 5, "encrypted secret store"]);
    el.sheet = null;
    await el.onMenu("snapshots");
    await el.updateComplete;
    expect(open()).toEqual(["Snapshots"]);
    expect(r.querySelector<HTMLElement & { sandbox: string }>("nsb-drawer-snapshots")?.sandbox).toBe("claude-3cf31efa");
    // Without the snapshots capability the More menu has no Snapshots.
    el.capabilities = ["metrics"];
    await el.updateComplete;
    expect(r.querySelector<NsbMenu>("nsb-menu")?.items.some((i) => "value" in i && i.value === "snapshots")).toBe(false);
  });

  it("lists_changed_files_with_counts_and_toggles_the_diff_preview", async () => {
    const el = await mount();
    const r = root(el);
    const rows = [...r.querySelectorAll<HTMLButtonElement>("button.file")];
    expect(rows.map((b) => text(b))).toEqual(["M src/supervisor/client.rs +18 −2", "M src/lib.rs +1", "? tests/retry.rs +42", "M logo.png"]);
    expect(rows[0]?.querySelector(".path")?.getAttribute("title")).toBe("src/supervisor/client.rs");
    expect([filesSection(el).heading, filesSection(el).count]).toEqual(["Changed files", 4]);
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
    // No Shell: the terminal is beside the panel.
    expect(labels()).toEqual([
      ["Diff", "", false],
      ["Upload", "", false],
      ["Env", "", false]
    ]);
    expect(r.querySelectorAll(".bar nsb-tooltip")).toHaveLength(0);
    el.width = NARROW_PANEL - 1;
    await el.updateComplete;
    expect(labels()).toEqual([
      ["", "Diff", true],
      ["", "Upload", true],
      ["", "Env", true]
    ]);
    const tips = [...r.querySelectorAll<HTMLElement & { text: string }>(".bar nsb-tooltip")].map((t) => t.text);
    expect(tips).toEqual([
      "Show the diff of this sandbox's work",
      "Upload host files into claude-3cf31efa:/home/developer/.uploads",
      "Environment variables of claude-3cf31efa"
    ]);
    // Every bar button carries an SVG icon.
    expect([...r.querySelectorAll(".bar nsb-button")].every((b) => b.querySelector('svg[slot="icon"]') !== null)).toBe(true);
  });

  it("bar_actions_show_the_diff_and_open_env", async () => {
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
    expect(bar).toHaveLength(3);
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
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "info", title: "Stopping claude-3cf31efa" }));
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
    filesSection(el).querySelector<HTMLElement>('nsb-icon-button[slot="actions"]')?.click();
    await vi.waitFor(() => expect(r.querySelector(".diffprev")).toBeNull());
    answer({ lines: ["@@ stale @@"], truncated: false, binary: false, folder: false });
    await new Promise((res) => setTimeout(res, 0));
    await el.updateComplete;
    expect(r.querySelector(".diffprev")).toBeNull();
    expect((el as unknown as { previews: Map<string, unknown> }).previews.size).toBe(0);
  });

  it("works_before_the_sandbox_row_is_loaded", async () => {
    const el = await mount({ row: null, metrics: { name: "claude-3cf31efa", cpu_pct: 20, cpus: 2, host_mem_bytes: 0, mem_bytes: 1024 ** 3, mem_total_bytes: 0, disk_bytes: 0 } });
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

  it("reads_the_changed_files_again_in_place_when_the_clone_changes", async () => {
    let files = FILES;
    let diffs = 0;
    const el = await mount({}, { pane_changed_files: () => files, pane_file_diff: (a) => ({ lines: [`+v${++diffs} ${String(a.path)}`], truncated: false, binary: false, folder: false }) });
    const r = root(el);
    r.querySelector<HTMLButtonElement>("button.file")?.click();
    await vi.waitFor(() => expect(text(r.querySelector(".diffprev"))).toBe("+v1 src/supervisor/client.rs"));
    // The agent wrote a new file: the list grows, the open preview stays open and is read again.
    files = [...FILES, { status: "?", path: "src/new.rs", added: 3, removed: 0 }];
    await el.refreshFiles();
    await el.updateComplete;
    expect(r.querySelectorAll("button.file")).toHaveLength(5);
    expect(filesSection(el).count).toBe(5);
    expect(text(r.querySelector(".diffprev"))).toBe("+v2 src/supervisor/client.rs");
    expect(r.querySelector("button.file")?.getAttribute("aria-expanded")).toBe("true");
    // Its file is gone (reverted): the preview closes.
    files = FILES.slice(1);
    await el.refreshFiles();
    await el.updateComplete;
    expect(r.querySelector(".diffprev")).toBeNull();
    expect(r.querySelectorAll("button.file")).toHaveLength(3);
    // A failed read keeps the list as it was.
    files = undefined as unknown as ChangedFile[];
    stubIpc(handlers({ pane_changed_files: () => Promise.reject({ code: "Internal", message: "git failed" }) }));
    await el.refreshFiles();
    await el.updateComplete;
    expect(r.querySelectorAll("button.file")).toHaveLength(3);
    expect(r.querySelector(".files .note")).toBeNull();
  });

  it("says_why_when_the_app_leaves_the_clone_alone", async () => {
    const asked: unknown[] = [];
    let refuse = false;
    const el = await mount(
      {},
      {
        pane_changed_files: (a) => {
          asked.push(a.now);
          return refuse ? Promise.reject({ code: "Conflict", message: "Refused: its .git has too much in it; it is looked at again in 5 min." }) : FILES;
        }
      }
    );
    const r = root(el);
    refuse = true;
    await el.refreshFiles();
    await el.updateComplete;
    expect(text(r.querySelector(".files .note"))).toContain("looked at again in 5 min");
    expect(r.querySelectorAll("button.file")).toHaveLength(0);
    // Refresh asks at once, the app's own reads don't.
    refuse = false;
    r.querySelector<HTMLElement>('nsb-icon-button[label="Refresh changed files"]')?.click();
    await vi.waitFor(() => expect(r.querySelectorAll("button.file").length).toBeGreaterThan(0));
    expect(asked).toEqual([false, false, true]);
  });

  describe("changes bar", () => {
    // Defaults: the panel lists them, and its remove button stages a change.
    const skill = { id: "s1", name: "pdf", description: "Read PDF files", source: { kind: "custom" as const, from: null }, default: true, content_hash: "h", changed_ms: 0 };
    const server: McpEntry = {
      id: "m1",
      name: "linear",
      description: "Linear issues",
      source: { kind: "custom", from: null },
      transport: { kind: "http", url: "https://linear.example/mcp", headers: [] },
      default: true,
      changed_ms: 0
    };
    const NONE = { picked: [] as string[], excluded: [] as string[] };
    function changes(running: boolean, restartPending = false): { over: IpcHandlers; calls: [string, unknown][] } {
      const calls: [string, unknown][] = [];
      const over: IpcHandlers = {
        sandbox_skills_get: () => ({ sandbox: PANE.sandbox, managed: true, supported: true, effective: [], picks: NONE, pending_changes: 0, pending_ids: [], restart_pending: restartPending, readonly_files: [], can_recreate: true }),
        skills_list: () => [skill],
        sandbox_mcp_get: () => ({ sandbox: PANE.sandbox, managed: true, supported: true, agent: "claude", effective: [], picks: NONE, pending_changes: 0, pending_ids: [], restart_pending: false, yml: [], skipped_ids: [], conflict_ids: [], can_recreate: true }),
        mcp_list: () => [server],
        sandbox_skills_apply: (a) => {
          calls.push(["sandbox_skills_apply", a]);
          return { running };
        },
        sandbox_mcp_apply: (a) => {
          calls.push(["sandbox_mcp_apply", a]);
          return { servers: 1, skipped: [], running };
        },
        sandbox_action: (a) => void calls.push(["sandbox_action", [a.name, a.action]])
      };
      return { over, calls };
    }
    /** Remove a row of a section's picker (skills or mcp) from the sandbox: a staged change. */
    async function remove(el: NsbWsDrawer, section: "nsb-sandbox-skills" | "nsb-sandbox-mcp", id: string): Promise<void> {
      const host = root(el).querySelector<HTMLElement & { updateComplete: Promise<unknown> }>(section)!;
      const pickerTag = section === "nsb-sandbox-skills" ? "nsb-skill-picker" : "nsb-mcp-picker";
      const rm = () => host.shadowRoot?.querySelector(pickerTag)?.shadowRoot?.querySelector<HTMLElement>(`.it[data-id="${id}"] nsb-icon-button.rm`);
      await vi.waitFor(() => expect(rm()).not.toBeNull());
      rm()!.click();
      await host.updateComplete;
      // Focus moved to the next row or Add; drop it (happy-dom keeps focus on detached nodes).
      await new Promise((r) => setTimeout(r, 0));
      (host.shadowRoot!.querySelector(pickerTag)!.shadowRoot!.activeElement as HTMLElement | null)?.blur();
    }
    const bar = (el: NsbWsDrawer) => root(el).querySelector<HTMLElement>(".changes");
    const button = (el: NsbWsDrawer, label: string) => [...(bar(el)?.querySelectorAll<HTMLElement & { disabled: boolean }>("nsb-button") ?? [])].find((b) => text(b) === label);

    it("counts_both_sections_and_marks_their_headers", async () => {
      const { over } = changes(true);
      const el = await mount({}, over);
      expect(bar(el)).toBeNull();
      await remove(el, "nsb-sandbox-skills", "s1");
      await remove(el, "nsb-sandbox-mcp", "m1");
      await vi.waitFor(() => expect(text(bar(el)?.querySelector(".msg"))).toBe("2 changes not applied1 skill, 1 MCP server"));
      expect(bar(el)?.getAttribute("role")).toBe("status");
      // Each section's header carries the dot.
      const dots = ["nsb-sandbox-skills", "nsb-sandbox-mcp"].map((t) => {
        const host = root(el).querySelector(t)!;
        const picker = host.shadowRoot!.querySelector(t === "nsb-sandbox-skills" ? "nsb-skill-picker" : "nsb-mcp-picker")!;
        return picker.shadowRoot!.querySelector<NsbDisclosure>("nsb-disclosure")!.dot;
      });
      expect(dots).toEqual([true, true]);
      // The bar sits just above the actions bar.
      expect(bar(el)?.nextElementSibling?.classList.contains("bar")).toBe(true);
    });

    it("discard_puts_both_sections_back", async () => {
      const { over, calls } = changes(true);
      const el = await mount({}, over);
      await remove(el, "nsb-sandbox-skills", "s1");
      await remove(el, "nsb-sandbox-mcp", "m1");
      await vi.waitFor(() => expect(button(el, "Discard")?.disabled).toBe(false));
      button(el, "Discard")?.click();
      await vi.waitFor(() => expect(bar(el)).toBeNull());
      expect(calls).toEqual([]);
    });

    it("apply_writes_skills_then_mcp_and_asks_once_to_restart", async () => {
      const { over, calls } = changes(true);
      const el = await mount({}, over);
      await remove(el, "nsb-sandbox-skills", "s1");
      await remove(el, "nsb-sandbox-mcp", "m1");
      await vi.waitFor(() => expect(button(el, "Apply")).toBeDefined());
      await el.applyChanges();
      expect(calls.map(([c]) => c)).toEqual(["sandbox_skills_apply", "sandbox_mcp_apply"]);
      expect(calls[0]?.[1]).toEqual({ sandbox: PANE.sandbox, picks: { picked: [], excluded: ["s1"] } });
      expect(calls[1]?.[1]).toEqual({ sandbox: PANE.sandbox, picks: { picked: [], excluded: ["m1"] } });
      await el.updateComplete;
      const dialog = root(el).querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.restart")!;
      expect([dialog.open, dialog.heading]).toEqual([true, "Restart claude-3cf31efa to load 2 changes?"]);
      // The sections draw no restart dialog of their own.
      for (const t of ["nsb-sandbox-skills", "nsb-sandbox-mcp"]) {
        const d = root(el).querySelector(t)!.shadowRoot!.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.restart");
        expect(d?.open ?? false).toBe(false);
      }
      dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "restart" } }));
      await vi.waitFor(() => expect(calls.at(-1)).toEqual(["sandbox_action", [PANE.sandbox, "restart"]]));
    });

    it("apply_on_a_stopped_sandbox_notifies_without_a_dialog", async () => {
      const { over } = changes(false);
      const el = await mount({}, over);
      await remove(el, "nsb-sandbox-skills", "s1");
      await remove(el, "nsb-sandbox-mcp", "m1");
      await vi.waitFor(() => expect(button(el, "Apply")).toBeDefined());
      await el.applyChanges();
      await el.updateComplete;
      expect(root(el).querySelector<HTMLElement & { open: boolean }>("nsb-dialog.restart")?.open).toBe(false);
      expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "Skills and MCP servers saved — loads on next start", detail: PANE.sandbox });
    });

    it("says_restart_to_load_changes_until_it_restarts", async () => {
      const { over, calls } = changes(true, true);
      const el = await mount({}, over);
      await vi.waitFor(() => expect(text(bar(el)?.querySelector(".msg"))).toBe("Restart to load changes"));
      button(el, "Restart")?.click();
      await vi.waitFor(() => expect(calls).toEqual([["sandbox_action", [PANE.sandbox, "restart"]]]));
    });
  });

  it("helpers", () => {
    expect(deltaParts({ status: "D", path: "x", added: 0, removed: 9 })).toEqual({ add: null, del: "−9" });
    expect(deltaParts({ status: "M", path: "x", added: null, removed: null })).toEqual({ add: null, del: null });
    expect(panelTone(PANE, null)).toBe("ok");
    expect(panelTone({ ...PANE, status: { kind: "Loading", step: "x" } }, null)).toBe("warn");
    expect(panelTone(PANE, { ...ROW, state: "error" })).toBe("error");
  });
});
