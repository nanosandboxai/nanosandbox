// The Workspace's sandbox panel (panel-variants.html, variant C; sections
// index.html 3f–3h): summary card, the folding Skills / MCP servers /
// Changed files sections (groups per repository, a click opens the file view), the shared changes bar,
// the actions bar (icons only when narrow) and the Env / Snapshots sheets.
import { SECTION_ORDER } from "../src/panel-sections";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ChangedFile } from "../src/ipc/bindings/ChangedFile";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { SandboxEnv } from "../src/ipc/bindings/SandboxEnv";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import { clearIpc, ipcCalls, stubIpc, type IpcHandlers } from "./support/ipc";
import { FOLDER_NO_CHANGES, panelTone, type NsbWsDrawer } from "../src/components/nsb-ws-drawer";
import { counts, statusName } from "../src/changed-files";
import type { RepoChanges } from "../src/ipc/bindings/RepoChanges";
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
  project_id: null, folders: [], project: "/Users/me/code/examples",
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
  overdue: false, saving_bytes: null, ends_with_run: null,
  exit_code: null,
  ports: [],
  project_id: null, folders: [], project: "/Users/me/code/examples",
  branch: "nanosb/3cf31efa",
  started_at_ms: 1_000_000,
  labels: {}
};

const FILES: ChangedFile[] = [
  { status: "M", path: "src/supervisor/client.rs", added: 18, removed: 2, changed_ms: null },
  { status: "M", path: "src/lib.rs", added: 1, removed: 0, changed_ms: null },
  { status: "?", path: "tests/retry.rs", added: 42, removed: 0, changed_ms: null },
  { status: "M", path: "logo.png", added: null, removed: null, changed_ms: null }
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
  own: [],
  pending: false,
  managed: true,
  changed_since_start: false,
  recreate_blocked: null,
  recreate_keeps: { work: "Clone", disk: "Kept", headless: false, loses: null }
};

const ALL_CAPS = ["lifecycle", "exec_pty", "metrics", "snapshots", "fs", "fs_write_relay"];

/** A repository's group of `files` as `pane_repos` gives it. */
function repo(files: ChangedFile[], over: Partial<RepoChanges> = {}): RepoChanges {
  return {
    kind: "Repository",
    repo: "",
    name: "examples",
    branch: "nanosb/3cf31efa",
    on_default: false,
    head: "c0ffee",
    base_name: "main",
    commits: 2,
    uncommitted: files.length,
    added: files.reduce((n, f) => n + (f.added ?? 0), 0),
    removed: files.reduce((n, f) => n + (f.removed ?? 0), 0),
    large: false,
    files,
    truncated: false,
    error: null,
    pr: null,
    pr_off: null,
    github: "acme/examples",
    push_off: null,
    unpushed: false,
    saved_to: null,
    unsaved: false,
    commit: null,
    ...over
  };
}

function handlers(over: IpcHandlers = {}): IpcHandlers {
  const list = over.pane_changed_files ?? (() => FILES);
  return {
    pane_repos: async (a) => [repo((await list(a)) as ChangedFile[])],
    pane_changed_files: () => FILES,
    sandbox_mcp_get: () => ({ sandbox: "claude-3cf31efa", managed: true, supported: true, agent: "claude", effective: [], picks: { picked: [], excluded: [] }, pending_changes: 0, pending_ids: [], restart_pending: false, yml: [{ name: "github", summary: "github-mcp", remote: false, enabled: true }], skipped_ids: [], conflict_ids: [], can_recreate: true }),
    mcp_list: () => [],
    sandbox_env_get: () => ENV,
    store_list: () => ({ entries: [], store: "encrypted secret store" }),
    snapshot_list: () => [
      { id: "a", sandbox: "claude-3cf31efa", image: "i", created_at_ms: 1, includes_memory: false },
      { id: "b", sandbox: "claude-3cf31efa", image: "i", created_at_ms: 2, includes_memory: false }
    ],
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
  await vi.waitFor(() => expect(root(el).querySelectorAll(".brow, button.outf").length).toBeGreaterThan(0));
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

const section = (el: NsbWsDrawer, key: string) => root(el).querySelector<NsbDisclosure>(`nsb-disclosure[data-section="${key}"]`)!;
const filesSection = (el: NsbWsDrawer, which: "outputs" | "changes" = "changes") => section(el, which);

/** The title's icons, by their tooltip. */
function actionsOf(el: Element): (string | null)[] {
  return [...(el.shadowRoot?.querySelectorAll(".act") ?? [])].map((b) => b.getAttribute("tip"));
}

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

  it("has_every_section_in_the_order_of_the_list", async () => {
    const el = await mount();
    const body = root(el).querySelector(".body")!;
    expect([...body.children].map((c) => (c as HTMLElement).dataset.section ?? c.className)).toEqual(SECTION_ORDER);
    const sessions = body.querySelector<HTMLElement & { paneId: number; paneName: string; agent: string }>("nsb-sandbox-sessions")!;
    expect([sessions.paneId, sessions.agent]).toEqual([PANE.id, PANE.agent]);
    const mcp = body.querySelector<HTMLElement & { sandbox: string; sharedBar: boolean }>("nsb-sandbox-mcp")!;
    expect([mcp.sandbox, mcp.sharedBar]).toEqual([PANE.sandbox, true]);
    // Changes folds (remembered as panel.changes); nothing else is on the header line.
    const files = filesSection(el);
    expect([files.heading, files.count, files.persist, files.open]).toEqual(["Changes", 4, "panel.changes", true]);
    expect(files.querySelector('nsb-icon-button[slot="actions"]')).toBeNull();
    // Its sandbox.yml server, read-only, under the panel's MCP servers cap.
    await vi.waitFor(() => expect(text(mcp.shadowRoot?.querySelector("nsb-mcp-picker")?.shadowRoot?.querySelector(".it.yml"))).toContain("github"));
  });

  it("summarises_the_sandbox", async () => {
    const el = await mount({ metrics: { name: "claude-3cf31efa", cpu_pct: 38.4, cpus: 2, host_mem_bytes: 2 * 1024 ** 3, mem_bytes: 1.2 * 1024 ** 3, mem_total_bytes: 4 * 1024 ** 3, disk_bytes: 0 } });
    const r = root(el);
    expect(text(r.querySelector(".summary .line"))).toBe("claude");
    expect(r.querySelector("nsb-status-dot")?.getAttribute("tone")).toBe("ok");
    expect(text(r.querySelector(".where"))).toBe("examples ·⎇ nanosb/3cf31efa opus-4");
    expect(text(r.querySelector(".meters"))).toBe("CPU 38 % RAM 1.2 GB / 4.0 GB");
    const bars = [...r.querySelectorAll<HTMLElement & { value: number }>(".meters nsb-progress")].map((p) => Math.round(p.value));
    expect(bars).toEqual([38, 30]);
    // What the numbers are of.
    const titles = [...r.querySelectorAll(".meters span")].map((s) => s.getAttribute("title"));
    expect(titles).toEqual(["Of its 2 vCPUs together", "In use: 1.2 GB of 4.0 GB. With its file cache it takes 2.0 GB of this computer's memory."]);
    // The title has the actions as icons.
    expect(actionsOf(el)).toEqual(["Pause", "Restart", "Stop", "Delete"]);
    // The More menu: Kill, Snapshots, Open in Sandboxes, Copy name (no "…").
    const menu = r.querySelector<NsbMenu>("nsb-menu");
    expect(menu?.items.flatMap((i) => ("label" in i ? [i.label] : []))).toEqual(["Kill", "Snapshots", "Open in Sandboxes", "Copy name"]);
    // No Env / MCP / Snapshots count chips.
    expect(r.querySelector(".counts, nsb-chip.count")).toBeNull();
    expect(r.querySelector("nsb-menu nsb-icon-button")?.getAttribute("label")).toBe("More actions for claude-3cf31efa");
  });

  it("a_folder_pane_lists_what_changed_since_the_sandbox_started", async () => {
    let files: ChangedFile[] = [
      { status: "M", path: "sandbox.yml", added: null, removed: null, changed_ms: null },
      { status: "A", path: "todo-app/new.rs", added: 2, removed: 0, changed_ms: null }
    ];
    stubIpc(handlers({ pane_changed_files: () => files, pane_repos: () => [repo(files, { kind: "Files", name: "Files", branch: "" })] }));
    const el = document.createElement("nsb-ws-drawer");
    Object.assign(el, { pane: { ...PANE, branch: null, folder: true }, row: ROW, capabilities: ALL_CAPS, now: 1_000_000 });
    document.body.append(el);
    await el.updateComplete;
    const r = root(el);
    await vi.waitFor(() => expect(r.querySelectorAll("button.outf")).toHaveLength(2));
    expect(ipcCalls).toContain("pane_repos");
    // A folder without Git: Outputs only, no Changes section.
    expect(r.querySelector(".brow")).toBeNull();
    expect(filesSection(el)).toBeNull();
    expect(filesSection(el, "outputs").heading).toBe("Outputs");
    expect(filesSection(el, "outputs").count).toBe(2);
    expect(filesSection(el, "outputs").querySelector('nsb-icon-button[slot="actions"]')).toBeNull();
    expect(text(r.querySelector(".where"))).toBe("examples ·folder opus-4");
    // Nothing changed yet.
    files = [];
    stubIpc(handlers({ pane_repos: () => [repo(files, { kind: "Files", name: "Files", branch: "" })] }));
    await el.refreshFiles();
    await el.updateComplete;
    expect(text(filesSection(el, "outputs").querySelector(".note"))).toBe(FOLDER_NO_CHANGES);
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
    expect(text(root(el).querySelector(".summary .line"))).toBe("claude");
  });

  it("opens_the_picker_from_variables_and_snapshots_from_the_more_menu", async () => {
    const el = await mount();
    const r = root(el);
    const open = () => [...r.querySelectorAll<NsbSheet>("nsb-sheet")].filter((s) => s.open).map((s) => s.heading);
    expect(open()).toEqual([]);
    // The MCP servers sheet is gone: MCP servers is the panel's own section.
    expect(r.querySelector("nsb-sheet.mcp-sheet")).toBeNull();
    section(el, "variables").querySelector<HTMLElement>("nsb-button.choose")?.click();
    await el.updateComplete;
    expect(open()).toEqual(["Secrets & variables"]);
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

  it("shows_one_row_for_a_repository_with_no_file_list_and_opens_its_changes_screen", async () => {
    const el = await mount();
    const r = root(el);
    expect(r.querySelectorAll("button.outf, button.file, .file")).toHaveLength(0);
    expect([filesSection(el, "outputs").count, text(filesSection(el, "outputs"))]).toEqual([0, "No outputs yet."]);
    expect([filesSection(el).heading, filesSection(el).count]).toEqual(["Changes", 4]);
    // The repository's row: name, totals, Create PR with its menu.
    expect(text(r.querySelector(".brow .nm"))).toBe("examples");
    expect(text(r.querySelector(".brow .tot"))).toBe("+61 −2");
    expect(r.querySelector(".brow .bmain")?.getAttribute("title")).toBe("examples: nanosb/3cf31efa → main · 2 commits, 4 uncommitted");
    expect(r.querySelector(".brow .fold")).toBeNull();
    r.querySelector<HTMLElement>(".brow .bmain")?.click();
    await el.updateComplete;
    expect(el.screen).toEqual({ repo: "" });
  });

  describe("outputs", () => {
    const seven = (): ChangedFile[] => Array.from({ length: 7 }, (_, i) => ({ status: "A", path: `out/f${i}.md`, added: 1, removed: 0, changed_ms: 100 - i }));
    const outputsOnly = (files: ChangedFile[], kind: RepoChanges["kind"] = "Files") => ({ pane_repos: () => [repo(files, { kind, name: kind === "Guest" ? "out" : "Files", repo: kind === "Guest" ? "out" : ".", branch: "" })] });

    it("shows_five_rows_then_show_more_with_the_rest", async () => {
      const el = await mount({}, outputsOnly(seven()));
      const r = root(el);
      await vi.waitFor(() => expect(r.querySelectorAll("button.outf")).toHaveLength(5));
      expect(filesSection(el, "outputs").count).toBe(7);
      expect(text(r.querySelector("button.more"))).toBe("Show more (2)");
      r.querySelector<HTMLElement>("button.more")?.click();
      await el.updateComplete;
      expect(r.querySelectorAll("button.outf")).toHaveLength(7);
      expect(r.querySelector("button.more")).toBeNull();
    });

    it("names_the_folder_only_where_two_names_collide_and_opens_the_file", async () => {
      const files = ["report.md", "docs/notes.md", "drafts/notes.md"].map((path, i) => ({ status: "A", path, added: null, removed: null, changed_ms: 10 - i }));
      const el = await mount({}, outputsOnly(files));
      const r = root(el);
      await vi.waitFor(() => expect(r.querySelectorAll("button.outf")).toHaveLength(3));
      expect([...r.querySelectorAll("button.outf")].map((b) => text(b))).toEqual(["report.md", "notes.mddocs/", "notes.mddrafts/"]);
      expect(r.querySelector("button.outf")?.getAttribute("title")).toBe("report.md");
      const opened: unknown[] = [];
      el.addEventListener("nsb-open-file", (e) => opened.push((e as CustomEvent).detail));
      r.querySelectorAll<HTMLElement>("button.outf")[1].click();
      expect(opened).toEqual([{ repo: ".", path: "docs/notes.md", reference: null }]);
      el.openFile = { paneId: PANE.id, repo: ".", path: "report.md", reference: null };
      await el.updateComplete;
      expect([...r.querySelectorAll("button.outf")].map((b) => b.getAttribute("aria-pressed"))).toEqual(["true", "false", "false"]);
    });

    it("lists_outputs_and_changes_together_for_a_project_with_files_outside_git", async () => {
      const el = await mount({}, { pane_repos: () => [repo(FILES), repo([{ status: "A", path: "a.md", added: 1, removed: 0, changed_ms: 5 }], { kind: "Files", repo: ".", name: "Files", branch: "" })] });
      const r = root(el);
      await vi.waitFor(() => expect(r.querySelectorAll("button.outf")).toHaveLength(1));
      expect(r.querySelectorAll(".brow")).toHaveLength(1);
      expect([filesSection(el, "outputs").heading, filesSection(el).heading]).toEqual(["Outputs", "Changes"]);
    });

    it("keeps_save_to_a_folder_on_the_outputs_of_a_sandbox_with_no_project", async () => {
      const el = await mount({}, outputsOnly(seven(), "Guest"));
      const r = root(el);
      await vi.waitFor(() => expect(r.querySelectorAll("button.outf")).toHaveLength(5));
      expect(r.querySelector("[data-section=outputs] .brow.onlyin nsb-button")?.textContent?.trim()).toBe("Save");
      expect(filesSection(el)).toBeNull();
    });
  });

  it("has_changes_for_a_sandbox_with_a_git_repository_also_before_something_changed", async () => {
    const two = [repo([], { repo: "api", name: "api", commits: 0 }), repo([], { repo: "web", name: "web", commits: 0 })];
    stubIpc(handlers({ pane_repos: () => two }));
    const el = document.createElement("nsb-ws-drawer");
    Object.assign(el, { pane: { ...PANE, branch: null, folder: true }, row: ROW, capabilities: ALL_CAPS, now: 1_000_000 });
    document.body.append(el);
    await vi.waitFor(() => expect(filesSection(el)).not.toBeNull());
    expect([filesSection(el).count, text(filesSection(el))]).toEqual([0, "No changes yet."]);
    expect(root(el).querySelector(".brow")).toBeNull();
    // Only the one with something to see has a row.
    two[1] = repo(FILES, { repo: "web", name: "web" });
    await el.refreshFiles();
    await el.updateComplete;
    expect([...root(el).querySelectorAll(".brow .nm")].map((n) => text(n))).toEqual(["web"]);
  });

  it("opens_every_section_at_first", async () => {
    const el = await mount();
    const all = [...root(el).querySelectorAll<HTMLElement & { open: boolean }>("nsb-disclosure.sec")];
    expect(all.length).toBeGreaterThan(3);
    expect(all.every((s) => s.open)).toBe(true);
  });

  it("offers_the_ways_to_share_a_branch_with_their_reasons", async () => {
    const el = await mount({}, { pane_repos: () => [repo(FILES, { pr: { number: 42, url: "https://github.com/acme/examples/pull/42" } })] });
    const r = root(el);
    await vi.waitFor(() => expect(text(r.querySelector(".share nsb-button"))).toBe("Open PR #42"));
    const menu = r.querySelector<NsbMenu>(".share nsb-menu")!;
    expect(menu.items.map((i) => ("label" in i ? i.label : "-"))).toEqual(["Push new changes", "Open on GitHub", "Copy branch name"]);
    // No GitHub remote: Create PR off with the reason, the menu only copies.
    stubIpc(handlers({ pane_repos: () => [repo(FILES, { github: null, pr_off: "origin is not on GitHub." })] }));
    await el.refreshFiles();
    await el.updateComplete;
    const create = r.querySelector<HTMLElement & { disabled: boolean }>(".share nsb-button")!;
    expect([text(create), create.disabled, create.getAttribute("title")]).toEqual(["Create PR", true, "origin is not on GitHub."]);
    expect(r.querySelector<NsbMenu>(".share nsb-menu")!.items.map((i) => ("label" in i ? i.label : "-"))).toEqual(["Push branch only", "Copy branch name"]);
    expect(text(r.querySelector(".note.why"))).toBe("origin is not on GitHub.");
    // Draft opens the dialog as a draft for that repository.
    stubIpc(handlers());
    await el.refreshFiles();
    await el.updateComplete;
    r.querySelector<NsbMenu>(".share nsb-menu")!.dispatchEvent(new CustomEvent("select", { detail: { value: "draft" } }));
    await el.updateComplete;
    expect(el.prFor).toEqual({ repo: "", draft: true });
  });

  it("says_why_the_list_cannot_be_read", async () => {
    const el = await mount();
    const r = root(el);
    // A pane with no project clone keeps the list's empty state.
    stubIpc(handlers({ pane_changed_files: () => Promise.reject({ code: "NotFound", message: "no project clone for this pane" }) }));
    el.pane = { ...PANE, id: 2, project: null, branch: null };
    await vi.waitFor(() => expect(text(r.querySelector(".body .note"))).toBe("No project clone for this pane. Try again"));
    expect(text(r.querySelector(".where"))).toBe("claude-3cf31efa opus-4");
  });

  it("changes_secrets_and_variables_are_sections_and_no_bar_stands_under_them", async () => {
    const el = await mount({}, { sandbox_env_get: () => ({ ...ENV, own: ["ONLY_HERE"], env_file: "/home/u/shop/.env", pending: true }) });
    const r = root(el);
    expect(r.querySelector(".bar, [role=toolbar]")).toBeNull();
    const names = (key: string) => [...section(el, key).querySelectorAll(".it .nm")].map(text);
    // What the sandbox uses, by name; the value of a secret or a variable is nowhere.
    expect([section(el, "secrets").heading, section(el, "secrets").count, names("secrets")]).toEqual(["Secrets", 1, ["GITHUB_TOKEN"]]);
    expect([section(el, "variables").heading, section(el, "variables").count, names("variables")]).toEqual(["Variables", 4, ["NODE_ENV", "RUST_LOG", "ONLY_HERE", ".env"]]);
    expect(text(section(el, "variables"))).not.toContain("development");
    expect(section(el, "secrets").dot).toBe(true);
    // Review opens the only repository's changes.
    section(el, "changes").querySelector<HTMLElement>("nsb-button.review")!.click();
    await el.updateComplete;
    expect(el.screen).toEqual({ repo: "" });
  });

  it("an_empty_section_says_so_and_one_that_could_not_be_read_says_why", async () => {
    const el = await mount({}, { sandbox_env_get: () => ({ ...ENV, entries: [] }) });
    expect(["secrets", "variables"].map((k) => [section(el, k).count, text(section(el, k).querySelector(".note"))])).toEqual([
      [0, "No secrets in this sandbox."],
      [0, "No variables in this sandbox."]
    ]);
    stubIpc(handlers({ sandbox_env_get: () => Promise.reject({ code: "Internal", message: "its file is damaged" }) }));
    await el.load();
    await el.updateComplete;
    expect(text(section(el, "secrets").querySelector("[role=alert]"))).toBe("Its file is damaged. Try again");
  });

  it("a_sandbox_whose_files_end_with_its_run_is_said_so_first", async () => {
    const actions: unknown[] = [];
    const el = await mount({}, { sandbox_action: (a) => void actions.push([a.name, a.action]) });
    el.row = { ...el.row!, ends_with_run: "its files end with its run" };
    for (const [action, title] of [
      ["restart", "Restart claude-3cf31efa?"],
      ["stop", "Stop claude-3cf31efa?"]
    ]) {
      await el.onMenu(action);
      await el.updateComplete;
      const dialog = root(el).querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.confirm")!;
      expect([dialog.open, dialog.heading]).toEqual([true, title]);
      expect((dialog.querySelector("nsb-ends-note") as unknown as { ends: string[] }).ends).toEqual(["its files end with its run"]);
      dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
      await el.updateComplete;
    }
    expect(actions).toEqual([]);
  });

  it("stop_and_restart_ask_first", async () => {
    const actions: unknown[] = [];
    const el = await mount({}, { sandbox_action: (a) => void actions.push([a.name, a.action]) });
    const confirm = () => root(el).querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.confirm");
    await el.onMenu("restart");
    await el.updateComplete;
    expect([confirm()?.open, confirm()?.heading]).toEqual([true, "Restart claude-3cf31efa?"]);
    expect(actions).toEqual([]);
    confirm()?.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await vi.waitFor(() => expect(actions).toEqual([["claude-3cf31efa", "restart"]]));
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "info", title: "Restarting claude-3cf31efa" }));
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

  it("the_title_icons_follow_the_state", async () => {
    const actions: unknown[] = [];
    const el = await mount({ capabilities: [...ALL_CAPS, "pause"] }, { sandbox_action: (a) => void actions.push(a.action) });
    const seen: unknown[] = [];
    el.addEventListener("nsb-panel-action", (e) => seen.push((e as CustomEvent).detail));
    const icon = (value: string) => root(el).querySelector<HTMLElement & { disabled: boolean }>(`.act[data-action="${value}"]`)!;
    icon("pause").click();
    await vi.waitFor(() => expect(actions).toEqual(["pause"]));
    el.row = { ...ROW, state: "paused" };
    await el.updateComplete;
    expect(actionsOf(el)).toEqual(["Resume", "Restart", "Stop", "Delete"]);
    // Off while the app acts on it, and why is its tooltip.
    el.row = { ...ROW, state: "stopping" };
    await el.updateComplete;
    expect([icon("stop").disabled, icon("stop").title]).toEqual([true, "claude-3cf31efa is stopping"]);
    // A stopped one: Start is the pane's.
    el.row = { ...ROW, state: "stopped" };
    el.pane = { ...PANE, status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true } };
    await el.updateComplete;
    expect(actionsOf(el)).toEqual(["Start", "Delete"]);
    icon("start").click();
    expect(seen).toEqual([{ action: "start", id: 1 }]);
    // A runtime without pause says so.
    el.capabilities = ["metrics"];
    el.row = ROW;
    el.pane = PANE;
    await el.updateComplete;
    expect([icon("pause").disabled, icon("pause").title]).toEqual([true, "Pause needs a newer runtime"]);
  });

  it("delete_asks_says_what_goes_and_stays_open_until_it_is_done", async () => {
    const calls: string[] = [];
    let refuse = true;
    const el = await mount({}, {
      sandboxes_project_work: () => ["claude-3cf31efa"],
      sandboxes_unsaved_files: () => [],
      sandbox_stop_and_remove: (a) => {
        calls.push(String(a.name));
        return refuse ? Promise.reject({ code: "Conflict", message: "claude-3cf31efa is still stopping, so it was not deleted." }) : undefined;
      }
    });
    const dialog = () => root(el).querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.confirm")!;
    root(el).querySelector<HTMLElement>('.act[data-action="delete"]')?.click();
    await vi.waitFor(() => expect([dialog().open, dialog().heading]).toEqual([true, "Delete claude-3cf31efa?"]));
    expect(text(dialog())).toContain("It is stopped first. Project work is saved to its branch first. This cannot be undone.");
    const go = () => [...dialog().querySelectorAll<HTMLElement>("nsb-button")].find((b) => text(b) === "Stop and delete")?.click();
    go();
    await vi.waitFor(() => expect(text(dialog().querySelector('[role="alert"]'))).toContain("was not deleted"));
    expect(dialog().open).toBe(true);
    refuse = false;
    go();
    await vi.waitFor(() => expect(dialog().open).toBe(false));
    expect(calls).toEqual(["claude-3cf31efa", "claude-3cf31efa"]);
  });

  it("details_say_what_the_sandbox_is_made_of", async () => {
    const el = await mount({}, {
      sandbox_details: () => ({ cpus: 2, memory_mb: 4096, timeout_secs: 0, workdir: null, ports: ["3000 → 3000"], volumes: ["pg-data → /var/lib/postgresql"], home: "/Users/me" })
    });
    const d = root(el).querySelector("nsb-panel-details")!;
    await vi.waitFor(() => expect(text(d.shadowRoot?.querySelector("dl"))).toContain("Volumespg-data → /var/lib/postgresql"));
    const names = [...(d.shadowRoot?.querySelectorAll("dt") ?? [])].map((x) => text(x));
    expect(names).toEqual(expect.arrayContaining(["Size", "Started", "Ports", "Volumes", "Image", "ID"]));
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
    let files: ChangedFile[] = FILES;
    const el = await mount({}, { pane_repos: () => [repo(files, { kind: "Files", name: "Files", branch: "" })] });
    const r = root(el);
    await vi.waitFor(() => expect(r.querySelectorAll("button.outf")).toHaveLength(4));
    // The agent wrote a new file: the list grows.
    files = [...FILES, { status: "?", path: "src/new.rs", added: 3, removed: 0, changed_ms: null }];
    await el.refreshFiles();
    await el.updateComplete;
    expect(r.querySelectorAll("button.outf")).toHaveLength(5);
    expect(filesSection(el, "outputs").count).toBe(5);
    // One is reverted.
    files = FILES.slice(1);
    await el.refreshFiles();
    await el.updateComplete;
    expect(r.querySelectorAll("button.outf")).toHaveLength(3);
    // A failed read keeps the list as it was.
    files = undefined as unknown as ChangedFile[];
    stubIpc(handlers({ pane_repos: () => Promise.reject({ code: "Internal", message: "git failed" }) }));
    await el.refreshFiles();
    await el.updateComplete;
    expect(r.querySelectorAll("button.outf")).toHaveLength(3);
    expect(filesSection(el, "outputs").querySelector("[role=alert]")).toBeNull();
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
    expect(text(filesSection(el).querySelector(".note"))).toContain("looked at again in 5 min");
    expect(r.querySelectorAll(".brow")).toHaveLength(0);
    // Try again asks at once, the app's own reads don't.
    refuse = false;
    filesSection(el).querySelector<HTMLElement>(".note nsb-button")?.click();
    await vi.waitFor(() => expect(r.querySelectorAll(".brow").length).toBeGreaterThan(0));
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
      // The bar sits just above the sections.
      expect(bar(el)?.nextElementSibling?.classList.contains("body")).toBe(true);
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
    expect(counts({ status: "D", added: 0, removed: 9 })).toEqual({ add: null, del: "−9" });
    expect(counts({ status: "M", added: 3, removed: 0 })).toEqual({ add: "+3", del: "−0" });
    expect(counts({ status: "M", added: null, removed: null })).toEqual({ add: null, del: null });
    expect(counts({ status: "A", added: 4, removed: 0 })).toEqual({ add: "+4", del: null });
    expect(["A", "?", "M", "D", "R"].map(statusName)).toEqual(["Added", "Added", "Changed", "Deleted", "Renamed"]);
    expect(panelTone(PANE, null)).toBe("ok");
    expect(panelTone({ ...PANE, status: { kind: "Loading", step: "x" } }, null)).toBe("warn");
    expect(panelTone(PANE, { ...ROW, state: "error" })).toBe("error");
  });
});
