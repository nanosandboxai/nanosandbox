import { describe, expect, it, vi } from "vitest";
import type { LogEvent } from "../src/ipc/bindings/LogEvent";
import type { LogLineDto } from "../src/ipc/bindings/LogLineDto";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import type { SandboxEnv } from "../src/ipc/bindings/SandboxEnv";
import type { VolumeRow } from "../src/ipc/bindings/VolumeRow";
import type { Confirm } from "../src/components/confirm-dialog";
import type { LastRun } from "../src/ipc/bindings/LastRun";
import type { McpAuthStatus } from "../src/ipc/bindings/McpAuthStatus";
import type { McpEntry } from "../src/ipc/bindings/McpEntry";
import type { RecentLogs } from "../src/ipc/bindings/RecentLogs";
import type { SandboxDetails } from "../src/ipc/bindings/SandboxDetails";
import type { SandboxMcpView } from "../src/ipc/bindings/SandboxMcpView";
import type { SandboxSkillsView } from "../src/ipc/bindings/SandboxSkillsView";
import type { MenuEntry, NsbMenu } from "@nanosandbox/ui/menu";
import type { NsbTabs, TabItem } from "@nanosandbox/ui/tabs";

const NOW = new Date(2026, 11, 7, 12, 30, 0).getTime();
const at = (h: number, m: number, s: number) => new Date(2026, 11, 7, h, m, s).getTime();

const LINES: LogLineDto[] = [
  { cursor: "0", timestamp_ms: at(12, 1, 2), source: "system", data: "state starting → running" },
  { cursor: "1", timestamp_ms: at(12, 1, 3), source: "pty", data: "pty session 1 cols=96 rows=28" }
];

const VOLUMES: VolumeRow[] = [
  { name: "pg-data", kind: "disk_image", home_of: null, written_by: null, saved_at_ms: null, versions_error: null, backing: "disk-image · ext4", host_path: "/v/pg.img", used_bytes: 1.8 * 1024 ** 3, quota_bytes: 10 * 1024 ** 3, mounted_in: ["pg-test:/var/lib/postgresql"] },
  { name: "scratch", kind: "folder", home_of: null, written_by: null, saved_at_ms: null, versions_error: null, backing: "dir", host_path: "/v/scratch", used_bytes: 12 * 1024 ** 2, quota_bytes: null, mounted_in: [] }
];

/** What the sandbox uses (`sandbox_env_get`): GITHUB_TOKEN (secret), NODE_ENV; not UNUSED or the excluded LOG_LEVEL. */
const SANDBOX_ENV: SandboxEnv = {
  sandbox: "claude-a",
  entries: [
    { id: "s1", kind: "secret", name: "work-github", variable: "GITHUB_TOKEN", value: null, default: false, ticked: true, missing: false },
    { id: "s2", kind: "secret", name: "UNUSED", variable: "UNUSED", value: null, default: false, ticked: false, missing: false },
    { id: "e1", kind: "env", name: "NODE_ENV", variable: "NODE_ENV", value: "development", default: true, ticked: true, missing: false },
    { id: "e2", kind: "env", name: "LOG_LEVEL", variable: "LOG_LEVEL", value: "debug", default: true, ticked: false, missing: false }
  ],
  picks: { picked: ["s1"], excluded: ["e2"] },
  env_file: "/p/.env",
  env_file_error: null,
  own: [],
  pending: true,
  managed: true,
  changed_since_start: false,
  recreate_blocked: null,
  recreate_keeps: { work: "Clone", disk: "Kept", headless: false, loses: null }
};

const ipc = vi.hoisted(() => ({
  calls: [] as unknown[][],
  follows: [] as { cursor: string | null; onEvent: (ev: LogEvent) => void; tail?: number | null }[],
  stopped: [] as number[],
  /** What sandbox_env_get answers instead of SANDBOX_ENV. */
  env: null as SandboxEnv | null,
  /** What logs_recent answers (a function: per call), else LINES live. */
  recent: null as null | ((n: number) => RecentLogs | Promise<RecentLogs>),
  lastRun: null as LastRun | null,
  details: null as SandboxDetails | null,
  skills: null as SandboxSkillsView | null,
  mcp: null as SandboxMcpView | null,
  auth: {} as Record<string, McpAuthStatus>,
  /** What sandbox_boot_phase answers. */
  phase: null as string | null,
  /** When set, sandboxRecreate waits for it. */
  hold: null as Promise<void> | null
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  const rec =
    <T>(name: string, value: T) =>
    async (...args: unknown[]) => {
      ipc.calls.push([name, ...args]);
      return value;
    };
  return {
    ...real,
    logsFollow: async (sandbox: string, cursor: string | null, onEvent: (ev: LogEvent) => void, tail: number | null = null) => {
      ipc.follows.push({ cursor, onEvent, tail });
      ipc.calls.push(["logsFollow", sandbox, cursor]);
      return { id: ipc.follows.length };
    },
    logsStop: async (h: { id: number }) => {
      ipc.stopped.push(h.id);
    },
    logsRecent: async (sandbox: string, n: number) => {
      ipc.calls.push(["logsRecent", sandbox, n]);
      return ipc.recent ? ipc.recent(n) : { lines: LINES, source: "live" };
    },
    sandboxLastRun: async (name: string) => {
      ipc.calls.push(["sandboxLastRun", name]);
      return ipc.lastRun;
    },
    sandboxDetails: async (name: string) => {
      ipc.calls.push(["sandboxDetails", name]);
      return ipc.details ?? { cpus: null, memory_mb: null, timeout_secs: null, workdir: null, ports: [], home: null };
    },
    sandboxRevealProject: rec("sandboxRevealProject", undefined),
    sandboxBootPhase: async (name: string) => {
      ipc.calls.push(["sandboxBootPhase", name]);
      return ipc.phase;
    },
    fsList: async (_sb: string, path: string) =>
      path === "/"
        ? [
            { name: "workspace", path: "/workspace", kind: "dir", size: 0, mtime_ms: null },
            { name: "notes.txt", path: "/notes.txt", kind: "file", size: 2048, mtime_ms: null }
          ]
        : [],
    fsRead: rec("fsRead", { path: "/notes.txt", size: 2048, truncated: false, binary: false, text: "hello" }),
    fsUpload: rec("fsUpload", { upload_id: 7 }),
    onUpload: async () => () => {},
    snapshotList: rec("snapshotList", [
      { id: "a3f9c1-20261207-1209", sandbox: "claude-a", image: "img:latest", created_at_ms: NOW - 5 * 60_000, includes_memory: false }
    ]),
    snapshotCreate: rec("snapshotCreate", { id: "a3f9c1-new", sandbox: "claude-a", image: null, created_at_ms: NOW, includes_memory: false }),
    snapshotRestore: rec("snapshotRestore", undefined),
    snapshotFork: rec("snapshotFork", "claude-a-fork-1a2b"),
    snapshotRemove: rec("snapshotRemove", undefined),
    sandboxFork: rec("sandboxFork", "claude-a-fork-1a2b"),
    volumeList: rec("volumeList", VOLUMES),
    volumeCreate: rec("volumeCreate", VOLUMES[1]),
    volumeRemove: rec("volumeRemove", undefined),
    volumeBrowse: rec("volumeBrowse", undefined)
  };
});

vi.mock("../src/ipc/skills", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/skills")>();
  return {
    ...real,
    sandboxSkillsGet: async (name: string) => {
      ipc.calls.push(["sandboxSkillsGet", name]);
      if (!ipc.skills) throw { code: "NotFound", message: "no skills record" };
      return ipc.skills;
    }
  };
});

vi.mock("../src/ipc/mcp", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/mcp")>();
  return {
    ...real,
    sandboxMcpGet: async (name: string) => {
      ipc.calls.push(["sandboxMcpGet", name]);
      if (!ipc.mcp) throw { code: "NotFound", message: "no MCP record" };
      return ipc.mcp;
    }
  };
});

vi.mock("../src/mcp-auth", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/mcp-auth")>();
  return { ...real, authStatus: (id: string) => ipc.auth[id] };
});

vi.mock("../src/ipc/env", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/env")>();
  return {
    ...real,
    sandboxRecreate: async (name: string, discard: string | null = null) => {
      ipc.calls.push(discard === null ? ["sandboxRecreate", name] : ["sandboxRecreate", name, discard]);
      if (ipc.hold) await ipc.hold;
      return 7;
    },
    sandboxEnvGet: async (name: string) => {
      ipc.calls.push(["sandboxEnvGet", name]);
      return ipc.env ?? SANDBOX_ENV;
    }
  };
});

await import("../src/components/nsb-sandbox-drawer");
const drawerLib = await import("../src/drawer");
const { isMac } = await import("../src/keymap");
const { noticeStore } = await import("../src/notices");

const ALL = ["lifecycle", "pause", "logs", "fs", "snapshots", "secrets", "volumes"];

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

function row(over: Partial<SandboxRow> = {}): SandboxRow {
  return {
    name: "claude-a",
    image: "ghcr.io/nanosandboxai/claude:latest",
    agent: "claude",
    model: "opus-4",
    state: "running",
    overdue: false, saving_bytes: null, ends_with_run: null,
    exit_code: null,
    ports: [],
    project_id: null, folders: [], project: null,
    branch: "nanosb/a3f9c1",
    started_at_ms: NOW - 14 * 60_000,
    labels: {},
    ...over
  };
}

async function mountDrawer(caps: string[] = ALL, over: Partial<SandboxRow> = {}) {
  const el = document.createElement("nsb-sandbox-drawer");
  el.row = row(over);
  el.capabilities = caps;
  el.now = NOW;
  document.body.append(el);
  await el.updateComplete;
  return el;
}

function sub<T extends Lit>(host: Element, selector: string): T {
  const node = host.shadowRoot?.querySelector<T>(selector);
  if (!node) throw new Error(`no ${selector}`);
  return node;
}

const text = (el: Element) => (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ").trim();

interface HeaderBtn {
  label: string;
  disabled: boolean;
  busy: boolean;
  spinner: boolean;
}

/** What the header draws: primary / second labelled buttons, icon buttons, •••, × and the status line. */
function header(el: Element) {
  const root = el.shadowRoot;
  const btn = (b: Element | null | undefined): HeaderBtn | null =>
    b
      ? {
          label: (b.getAttribute("label") || b.textContent || "").replace(/\s+/g, " ").trim(),
          disabled: b.hasAttribute("disabled"),
          busy: b.getAttribute("aria-busy") === "true",
          spinner: b.querySelector("nsb-progress") !== null
        }
      : null;
  return {
    name: root?.querySelector("h3")?.textContent ?? "",
    nameTitle: root?.querySelector("h3")?.getAttribute("title") ?? "",
    primary: btn(root?.querySelector(".acts nsb-button.primary")),
    second: btn(root?.querySelector(".acts nsb-button.second")),
    icons: [...(root?.querySelectorAll(".acts nsb-icon-button.ia") ?? [])].map((b) => btn(b)!),
    more: btn(root?.querySelector('nsb-menu.more nsb-icon-button[slot="trigger"]')),
    close: btn(root?.querySelector("nsb-icon-button.x")),
    // The status line's parts, read as it is drawn (" · " between them).
    status: [...(root?.querySelectorAll(".stl > span:not(.m)") ?? [])].map((p) => p.textContent?.trim()).join(" · ")
  };
}

/** The ••• menu's items (labels; "—" for a separator). */
function menuLabels(el: Element): string[] {
  const items: MenuEntry[] = el.shadowRoot?.querySelector<NsbMenu>("nsb-menu.more")?.items ?? [];
  return items.map((e) => ("label" in e ? e.label : "—"));
}

/** Choose ••• → `value` (the kit menu's `select`). */
async function pick(el: Lit, value: string): Promise<void> {
  el.shadowRoot?.querySelector("nsb-menu.more")?.dispatchEvent(new CustomEvent("select", { detail: { value }, bubbles: true, composed: true }));
  await el.updateComplete;
}

async function settle(el: Lit): Promise<void> {
  await new Promise((r) => setTimeout(r, 0));
  await el.updateComplete;
}

/** The kit tabs' buttons (role=tab) in the drawer. */
function tabButtons(el: Element): HTMLButtonElement[] {
  return [...(el.shadowRoot?.querySelector("nsb-tabs")?.shadowRoot?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? [])];
}

/** The tabs' labels (without their counts). */
function tabLabels(el: Element): string[] {
  return (el.shadowRoot?.querySelector<NsbTabs>("nsb-tabs")?.tabs ?? []).map((t: TabItem) => t.label);
}

async function showTab(el: Awaited<ReturnType<typeof mountDrawer>>, label: string): Promise<Lit> {
  const tabs = el.shadowRoot?.querySelector<NsbTabs & Lit>("nsb-tabs");
  if (tabs) await tabs.updateComplete;
  const i = tabLabels(el).indexOf(label);
  const tab = i >= 0 ? tabButtons(el)[i] : undefined;
  if (!tab) throw new Error(`no tab ${label}`);
  tab.click();
  await el.updateComplete;
  const tag = { Logs: "nsb-drawer-logs", Files: "nsb-drawer-files", Snapshots: "nsb-drawer-snapshots", Vars: "nsb-drawer-env" }[label];
  if (!tag) return el;
  const child = sub<Lit>(el, tag);
  await settle(child);
  return child;
}

describe("nsb-sandbox-drawer tabs", () => {
  it("renders_each_tab", async () => {
    // No start time: `started` is locale-formatted and would make the snapshot machine-dependent.
    const el = await mountDrawer(ALL, { started_at_ms: null });
    await settle(el);
    expect(tabLabels(el)).toEqual(["Overview", "Logs", "Files", "Snapshots", "Vars", "Skills", "MCP"]);
    const overview = sub<Lit>(el, "nsb-sandbox-overview");
    await settle(overview);
    expect(text(el)).toMatchSnapshot("header");
    expect(text(overview)).toMatchSnapshot("overview");

    const logs = await showTab(el, "Logs");
    ipc.follows[ipc.follows.length - 1].onEvent({ kind: "Line", line: LINES[0] });
    ipc.follows[ipc.follows.length - 1].onEvent({ kind: "Line", line: LINES[1] });
    await new Promise((r) => setTimeout(r, 80));
    await logs.updateComplete;
    expect(text(logs)).toMatchSnapshot("logs");

    const files = await showTab(el, "Files");
    expect(text(files)).toMatchSnapshot("files");

    const snaps = await showTab(el, "Snapshots");
    expect(text(snaps)).toMatchSnapshot("snapshots");

    const env = await showTab(el, "Vars");
    expect(text(env)).toMatchSnapshot("env");
    el.remove();
  });

  it("hides_tabs_and_buttons_the_runtime_cannot_serve", async () => {
    const el = await mountDrawer(["lifecycle", "fs"]);
    // Env is the app's own list: it needs no runtime capability.
    expect(tabLabels(el)).toEqual(["Overview", "Files", "Vars", "Skills", "MCP"]);
    // Restart needs its capability: shown disabled with the reason.
    const restart = header(el).icons.find((b) => b.label.startsWith("Restart"));
    expect(restart?.disabled).toBe(true);
    // No Logs tab: Recent logs stay (the file is read), Open Logs tab goes.
    const overview = sub<Lit>(el, "nsb-sandbox-overview");
    await settle(overview);
    expect(text(overview)).toContain("Recent logs");
    expect(text(overview)).not.toContain("Open Logs tab");
    // A tab that disappears (capabilities changed) falls back to Overview.
    el.tab = "snapshots";
    await el.updateComplete;
    expect(el.tab).toBe("overview");
    el.remove();
  });

  it("overview_shows_recent_logs_and_the_menu_wires_snapshot_and_fork", async () => {
    ipc.calls = [];
    const el = await mountDrawer();
    const overview = sub<Lit>(el, "nsb-sandbox-overview");
    await settle(overview);
    expect(overview.shadowRoot?.querySelector(".logs")?.textContent).toBe(
      "12:01:02  system  state starting → running\n12:01:03  pty     pty session 1 cols=96 rows=28"
    );
    expect(ipc.calls).toContainEqual(["logsRecent", "claude-a", 20]);
    noticeStore.reset();
    await pick(el, "snapshot");
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "Snapshot a3f9c1-new created", detail: "See the Snapshots tab." }));
    await pick(el, "fork");
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "Forked into claude-a-fork-1a2b", detail: "The fork is stopped." }));
    // The drawer draws no result line or action bar of its own.
    expect(el.shadowRoot?.querySelector(".note, .actions")).toBeNull();
    el.remove();
  });

  it("stops_the_log_stream_when_the_tab_changes_or_the_drawer_closes", async () => {
    ipc.follows = [];
    ipc.stopped = [];
    const el = await mountDrawer();
    await showTab(el, "Logs");
    expect(ipc.follows.length).toBe(1);
    await showTab(el, "Files");
    await vi.waitFor(() => expect(ipc.stopped).toEqual([1]));

    await showTab(el, "Logs");
    expect(ipc.follows.length).toBe(2);
    el.remove();
    await vi.waitFor(() => expect(ipc.stopped).toEqual([1, 2]));
  });

  it("resumes_after_the_last_line", async () => {
    ipc.follows = [];
    const el = await mountDrawer();
    const logs = await showTab(el, "Logs");
    const f = ipc.follows[0];
    f.onEvent({ kind: "Line", line: LINES[0] });
    f.onEvent({ kind: "Line", line: LINES[1] });
    f.onEvent({ kind: "End", error: "sandbox stopped" });
    await logs.updateComplete;
    expect(text(logs)).toContain("Stream ended: sandbox stopped");
    [...(logs.shadowRoot?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((b) => b.textContent?.trim() === "Resume")?.click();
    await vi.waitFor(() => expect(ipc.follows.length).toBe(2));
    expect(ipc.follows[1].cursor).toBe("1");
    el.remove();
  });

  it("slash_logs_opens_the_logs_tab_with_its_tail", async () => {
    ipc.follows = [];
    ipc.stopped = [];
    const el = await mountDrawer();
    await el.showLogs(20);
    const logs = sub<Lit>(el, "nsb-drawer-logs");
    await settle(logs);
    expect(sub<NsbTabs & Lit>(el, "nsb-tabs").value).toBe("logs");
    expect(ipc.follows.map((f) => [f.cursor, f.tail])).toEqual([[null, 20]]);
    // Again on the open tab: the stream starts over with the new tail.
    await el.showLogs(100);
    await vi.waitFor(() => expect(ipc.follows.map((f) => f.tail)).toEqual([20, 100]));
    expect(ipc.stopped).toEqual([1]);
    // A resume continues after its cursor: no tail.
    ipc.follows[1].onEvent({ kind: "Line", line: LINES[1] });
    ipc.follows[1].onEvent({ kind: "End", error: null });
    await logs.updateComplete;
    [...(logs.shadowRoot?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((b) => b.textContent?.trim() === "Resume")?.click();
    await vi.waitFor(() => expect(ipc.follows.length).toBe(3));
    expect([ipc.follows[2].cursor, ipc.follows[2].tail]).toEqual(["1", null]);
    el.remove();
  });

  it("env_lists_what_the_sandbox_uses_with_secrets_masked", async () => {
    ipc.calls = [];
    const el = await mountDrawer();
    const env = await showTab(el, "Vars");
    expect(ipc.calls).toContainEqual(["sandboxEnvGet", "claude-a"]);
    const rows = [...(env.shadowRoot?.querySelectorAll("tbody tr") ?? [])].map((r) => [...r.querySelectorAll("td")].map((c) => c.textContent?.trim()));
    expect(rows).toEqual([
      // Name, Variable, Value: the picker's columns.
      ["work-github", "GITHUB_TOKEN", "••••••••"],
      ["NODE_ENV", "NODE_ENV", "development"]
    ]);
    // No value field: the stores and the panel's Env sheet change it.
    expect(env.shadowRoot?.querySelector("nsb-text-field")).toBeNull();
    expect(text(env)).toContain("Env file /p/.env");
    expect(text(env)).toContain("Saved changes apply when the sandbox is recreated.");
    el.remove();
  });

  it("env_of_a_sandbox_the_app_did_not_create_is_a_note", async () => {
    ipc.env = { ...SANDBOX_ENV, managed: false, entries: [], env_file: null, pending: false };
    try {
      const el = await mountDrawer();
      const env = await showTab(el, "Vars");
      expect(text(env)).toContain("This sandbox wasn't created in the app. Its variables come from where it was started.");
      expect(env.shadowRoot?.querySelector("table")).toBeNull();
      expect(text(env)).not.toContain("uses no secrets or variables");
      el.remove();
    } finally {
      ipc.env = null;
    }
  });

  it("snapshot_restore_is_confirmed_and_needs_a_stopped_sandbox", async () => {
    ipc.calls = [];
    const running = await mountDrawer();
    const snaps = await showTab(running, "Snapshots");
    const restore = () =>
      [...(snaps.shadowRoot?.querySelectorAll<HTMLButtonElement>(".rowact button") ?? [])].find((b) => b.textContent?.trim() === "Restore");
    expect(restore()?.disabled).toBe(true);
    running.remove();

    const stopped = await mountDrawer(ALL, { state: "stopped", exit_code: 0 });
    const s2 = await showTab(stopped, "Snapshots");
    const asked: Confirm[] = [];
    stopped.addEventListener("nsb-confirm", (e) => asked.push((e as CustomEvent<Confirm>).detail));
    [...(s2.shadowRoot?.querySelectorAll<HTMLButtonElement>(".rowact button") ?? [])].find((b) => b.textContent?.trim() === "Restore")?.click();
    s2.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-label^="Delete snapshot"]')?.click();
    expect(asked.map((c) => c.label)).toEqual(["Restore", "Delete"]);
    expect(ipc.calls.some((c) => c[0] === "snapshotRestore" || c[0] === "snapshotRemove")).toBe(false);
    await asked[0].run();
    expect(ipc.calls).toContainEqual(["snapshotRestore", "a3f9c1-20261207-1209", "claude-a"]);
    stopped.remove();
  });

  it("files_upload_is_disabled_without_the_relay_capability", async () => {
    ipc.calls = [];
    // A 0.3.0 helper: no fs_write_relay, uploads through it would hang.
    const el = await mountDrawer(ALL);
    const files = await showTab(el, "Files");
    const btn = [...(files.shadowRoot?.querySelectorAll<HTMLButtonElement>(".bar .btn") ?? [])].find((b) => b.textContent?.includes("Upload"));
    expect(btn?.disabled).toBe(true);
    expect(btn?.title).toContain("newer runtime");
    await (files as unknown as { uploadPaths(p: string[]): Promise<void> }).uploadPaths(["/Users/me/a.txt"]);
    expect(ipc.calls.some((c) => c[0] === "fsUpload")).toBe(false);
    expect(noticeStore.items[0]).toMatchObject({ tone: "warning", title: "Upload unavailable" });
    expect(noticeStore.items[0].detail).toContain("update Nanosandbox");
    el.remove();
  });

  it("files_previews_and_uploads_into_the_current_directory", async () => {
    ipc.calls = [];
    const el = await mountDrawer([...ALL, "fs_write_relay"]);
    const files = await showTab(el, "Files");
    [...(files.shadowRoot?.querySelectorAll<HTMLElement>("tbody tr") ?? [])].find((r) => r.textContent?.includes("notes.txt"))?.click();
    await vi.waitFor(() => expect(text(files)).toContain("hello"));
    expect(ipc.calls).toContainEqual(["fsRead", "claude-a", "/notes.txt", 1024 * 1024]);
    await (files as unknown as { uploadPaths(p: string[]): Promise<void> }).uploadPaths(["/Users/me/a.txt"]);
    expect(ipc.calls).toContainEqual(["fsUpload", "claude-a", ["/Users/me/a.txt"], "/"]);
    el.remove();
  });
});

describe("a stop that saves its work", () => {
  it("says_how_far_the_save_got_and_never_that_it_is_late", async () => {
    const { statusLine, savingWords, SLOW } = await import("../src/sandbox-drawer");
    expect(savingWords(12_300_000)).toBe("Saving its work · 13 MB");
    for (const little of [0, 1, 7200, 999_999]) expect(savingWords(little)).toBe("Saving its work");
    const saving = row({ state: "stopping", overdue: false, saving_bytes: 2_000_000 });
    expect(statusLine(saving, null, NOW).map((p) => p.text)).toEqual(["Stopping", "Saving its work · 2 MB"]);
    const restarting = row({ state: "restarting", overdue: false, saving_bytes: 0 });
    expect(statusLine(restarting, null, NOW).map((p) => p.text)).toEqual(["Restarting", "Saving its work"]);
    const stalled = row({ state: "stopping", overdue: true, saving_bytes: null });
    expect(statusLine(stalled, null, NOW).map((p) => p.text)).toEqual(["Stopping", SLOW]);
  });
});

describe("drawer helpers", () => {
  it("names_the_size_and_shows_other_numbers_as_custom", async () => {
    const { resourcesText } = await import("../src/sandbox-drawer");
    const line = (cpus: number | null, memory_mb: number | null) => resourcesText({ cpus, memory_mb, timeout_secs: 0 } as SandboxDetails);
    expect(line(2, 4096)).toBe("Standard · 2 vCPU · 4 GB · no timeout");
    expect(line(8, 16384)).toBe("Custom (8 vCPU, 16 GB) · no timeout");
    expect(line(8, null)).toBe("8 vCPU · no timeout");
  });

  it("formats_paths_sizes_and_lines", () => {
    expect(drawerLib.parentPath("/a/b/")).toBe("/a");
    expect(drawerLib.parentPath("/a")).toBe("/");
    expect(drawerLib.crumbs("/home/dev")).toEqual([
      ["/", "/"],
      ["home", "/home"],
      ["dev", "/home/dev"]
    ]);
    expect(drawerLib.sizeQuota(VOLUMES[0])).toBe("1.8 GB / 10 GB");
    expect(drawerLib.fileSize(512)).toBe("512 B");
    expect(drawerLib.logTime(0)).toBe("--:--:--");
    expect(drawerLib.percent(5, 10)).toBe(50);
    const many = Array.from({ length: drawerLib.MAX_LOG_LINES + 5 }, (_, i) => ({ ...LINES[0], cursor: String(i) }));
    const kept = drawerLib.appendLines([], many);
    expect(kept.length).toBe(drawerLib.MAX_LOG_LINES);
    expect(kept[0].cursor).toBe("5");
  });

  it("drawer_open_terminal_stays_on_while_a_start_is_in_flight", async () => {
    // Start pressed on a stopped sandbox: its Restart answers only once it
    // runs, so the row reads starting with the action still in flight.
    const el = await mountDrawer(ALL.concat("restart"), { state: "starting", started_at_ms: NOW - 2_000 });
    el.inflight = "restart";
    await el.updateComplete;
    const h = header(el);
    expect([h.primary?.label, h.primary?.disabled]).toEqual(["Open terminal", false]);
    expect(h.second?.disabled).toBe(true);
    const fired: string[] = [];
    el.addEventListener("nsb-open-terminal", () => fired.push("open"));
    el.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.primary")?.click();
    expect(fired).toEqual(["open"]);
    el.remove();
  });

  it("drawer_action_shows_a_spinner_while_in_flight", async () => {
    const el = await mountDrawer(ALL.concat("restart"), { state: "running" });
    el.inflight = "restart";
    await el.updateComplete;
    const h = header(el);
    const restart = h.icons.find((b) => b.label === "Restarting claude-a");
    expect(restart?.busy).toBe(true);
    expect(restart?.spinner).toBe(true);
    // Stop and ••• wait; Open terminal and × never do.
    expect(h.primary?.disabled).toBe(false);
    expect(h.icons.find((b) => b.label === "Stop claude-a")?.disabled).toBe(true);
    expect(h.more?.disabled).toBe(true);
    expect(h.close?.disabled).toBe(false);
    el.inflight = null;
    await el.updateComplete;
    expect(header(el).icons.some((b) => b.busy)).toBe(false);
    expect(header(el).primary?.disabled).toBe(false);
    el.remove();
  });

});

const SKILLS: SandboxSkillsView = {
  sandbox: "claude-a",
  managed: true,
  supported: true,
  effective: [
    { id: "k1", name: "sql-conventions", description: "", source: { kind: "custom", from: null }, default: false, content_hash: "h", changed_ms: 0 },
    { id: "k2", name: "release-notes", description: "", source: { kind: "custom", from: null }, default: true, content_hash: "h", changed_ms: 0 }
  ],
  picks: { picked: [], excluded: [] },
  pending_changes: 0,
  pending_ids: [],
  restart_pending: false,
  readonly_files: ["review"],
  can_recreate: true
};

function mcpServer(id: string, name: string, oauth: boolean): McpEntry {
  return {
    id,
    name,
    description: "",
    source: { kind: "custom", from: null },
    transport: { kind: "http", url: `https://${name}.example/mcp`, headers: [] },
    ...(oauth ? { auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] } } : {}),
    default: false,
    changed_ms: 0
  };
}

const MCP: SandboxMcpView = {
  sandbox: "claude-a",
  managed: true,
  supported: true,
  agent: "claude",
  effective: [mcpServer("m1", "sentry", true), mcpServer("m2", "github", false)],
  picks: { picked: [], excluded: [] },
  pending_changes: 0,
  pending_ids: [],
  restart_pending: false,
  yml: [],
  skipped_ids: [],
  conflict_ids: [],
  can_recreate: true
};

describe("nsb-sandbox-drawer redesign (sketch 2c–2c‴)", () => {
  it("drawer_starting_header_offers_open_terminal", async () => {
    const el = await mountDrawer([...ALL, "restart"], { state: "starting", started_at_ms: NOW - 12_000 });
    const h = header(el);
    // Open terminal (filled; the pane waits for the boot), then Stop; the status line says Starting.
    expect([h.primary?.label, h.second?.label, h.icons.length]).toEqual(["Open terminal", "Stop", 0]);
    expect(h.status.startsWith("Starting")).toBe(true);
    const fired: string[] = [];
    el.addEventListener("nsb-open-terminal", () => fired.push("open"));
    el.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.primary")?.click();
    expect(fired).toEqual(["open"]);
    el.remove();
  });
  it("header_primary_follows_state", async () => {
    const caps = [...ALL, "restart"];
    const el = await mountDrawer(caps, { state: "running" });
    const at = async (over: Partial<SandboxRow>) => {
      el.row = row(over);
      await el.updateComplete;
      return header(el);
    };
    let h = await at({ state: "running" });
    expect([h.primary?.label, h.second, h.icons.map((b) => b.label)]).toEqual(["Open terminal", null, ["Restart claude-a", "Stop claude-a"]]);
    expect(h.status).toBe("Running · up 14 min");
    h = await at({ state: "stopped", exit_code: 0, started_at_ms: null });
    expect([h.primary?.label, h.second, h.icons.length]).toEqual(["Start", null, 0]);
    expect(h.status).not.toContain("started");
    h = await at({ state: "error", exit_code: 1, started_at_ms: null });
    expect([h.primary?.label, h.second?.label, h.icons.length]).toEqual(["Start", "Show log", 0]);
    expect(el.shadowRoot?.querySelector(".stl .e")?.textContent).toBe("Failed");
    ipc.phase = "Starting microVM";
    h = await at({ state: "starting", started_at_ms: NOW - 12_000 });
    expect([h.primary?.label, h.second?.label, h.icons.length]).toEqual(["Open terminal", "Stop", 0]);
    // The boot phase from state.json (sandbox_boot_phase), read while it starts.
    await vi.waitFor(() => expect(header(el).status).toBe("Starting · Starting microVM · 12 s"));
    ipc.phase = null;
    // Stop on a starting sandbox is the row's Kill path (the page confirms it).
    const stopFired: string[] = [];
    const onStop = (e: Event) => stopFired.push((e as CustomEvent<{ action: string }>).detail.action);
    el.addEventListener("nsb-action", onStop);
    el.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.second")?.click();
    el.removeEventListener("nsb-action", onStop);
    expect(stopFired).toEqual(["kill"]);
    h = await at({ state: "paused" });
    expect([h.primary?.label, h.icons.map((b) => b.label)]).toEqual(["Resume", ["Stop claude-a"]]);
    // Back to running: no stale button of an earlier state is left.
    h = await at({ state: "running" });
    expect([h.primary?.label, h.second]).toEqual(["Open terminal", null]);
    // Every state ends in ••• and ×; Kill is never in the drawer.
    // Their names are the words; the shortcut is only in the tooltip.
    expect([h.more?.label, h.close?.label]).toEqual(["More actions", "Close details"]);
    expect(el.shadowRoot?.querySelector("nsb-icon-button.x")?.getAttribute("kbd")).toBe("Esc");
    expect(el.shadowRoot?.querySelector('nsb-menu.more nsb-icon-button[slot="trigger"]')?.getAttribute("kbd")).toMatch(/^(⌘\.|Ctrl\+Shift\+\.)$/);
    expect(text(el)).not.toContain("Kill");
    // The actions fire as the row's do; Start is the restart path, Show log opens Logs.
    const fired: string[] = [];
    el.addEventListener("nsb-action", (e) => fired.push((e as CustomEvent<{ action: string }>).detail.action));
    el.addEventListener("nsb-open-terminal", () => fired.push("open"));
    el.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.primary")?.click();
    await at({ state: "error", exit_code: 1 });
    el.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.primary")?.click();
    el.shadowRoot?.querySelector<HTMLElement>(".acts nsb-button.second")?.click();
    await el.updateComplete;
    expect(fired).toEqual(["open", "restart"]);
    expect(el.tab).toBe("logs");
    el.remove();
  });

  it("long_name_truncates_and_buttons_keep_place", async () => {
    const name = "opencode-91aa4e-feature-branch";
    const short = await mountDrawer([...ALL, "restart"], { name: "web" });
    const long = await mountDrawer([...ALL, "restart"], { name });
    const h = header(long);
    // The full name is the heading's tooltip; the same buttons are drawn.
    expect([h.name, h.nameTitle]).toEqual([name, name]);
    expect([h.primary?.label, h.icons.length, !!h.more, !!h.close]).toEqual([header(short).primary?.label, 2, true, true]);
    // The name takes the room left and cuts with an ellipsis; the actions never shrink.
    const css = (customElements.get("nsb-sandbox-drawer") as unknown as { styles: { cssText: string } }).styles.cssText.replace(/\s+/g, " ");
    expect(css).toMatch(/\.l1 h3 \{[^}]*white-space: nowrap;[^}]*overflow: hidden;[^}]*text-overflow: ellipsis;[^}]*min-width: 0;/);
    expect(css).toMatch(/\.acts \{ flex: none;/);
    expect(css).toMatch(/\.l1 \.x \{ flex: none;/);
    short.remove();
    long.remove();
  });

  it("stopped_shows_last_run_and_file_logs", async () => {
    const stopped = at(10, 30, 0);
    ipc.lastRun = { started_ms: stopped - 72 * 60_000, stopped_ms: stopped, exit_code: 0, failed: false, reason: null };
    ipc.details = { cpus: 2, memory_mb: 4096, timeout_secs: 0, workdir: "/home/developer/examples", ports: [], volumes: [], home: "/Users/me" };
    ipc.recent = () => ({
      source: "file",
      lines: [
        { cursor: "", timestamp_ms: 0, source: "system", data: "supervisor log opened" },
        { cursor: "", timestamp_ms: at(10, 29, 59), source: "system", data: "state running → stopped (exit 0)" }
      ]
    });
    try {
      const el = await mountDrawer(ALL, { state: "stopped", exit_code: 0, project: "/Users/me/devdone-labs/nanosandbox/examples", branch: "nanosb/e4b7a2", labels: { "nanosb.agent": "claude", team: "core" } });
      await settle(el);
      const overview = sub<Lit>(el, "nsb-sandbox-overview");
      await settle(overview);
      expect(header(el).status).toBe("Stopped · exit 0 · 2 h ago");
      expect(el.shadowRoot?.querySelector('.stl [title="Today 10:30"]')).not.toBeNull();
      const t = text(overview);
      // No live usage when stopped: a Last run card.
      expect(overview.shadowRoot?.querySelector(".mx")).toBeNull();
      const cells = [...(overview.shadowRoot?.querySelectorAll(".lr .g > div") ?? [])].map((c) => [c.querySelector(".k")?.textContent, c.querySelector(".v")?.textContent]);
      expect(cells).toEqual([
        ["Ran for", "1 h 12 min"],
        ["Stopped", "Today 10:30"],
        ["Exit code", "0"]
      ]);
      expect(t).toMatch(/Project ?examples/);
      expect(t).toContain("Folder ~/devdone-labs/nanosandbox/examples");
      expect(overview.shadowRoot?.querySelector(".pl2")?.textContent?.replace(/\s+/g, " ").trim()).toBe("⎇ nanosb/e4b7a2 mounted at/home/developer/examples");
      expect(overview.shadowRoot?.querySelector("nsb-tooltip.cpt")?.getAttribute("text")).toBe("/Users/me/devdone-labs/nanosandbox/examples · Click to copy");
      expect(t).toContain("Resources Standard · 2 vCPU · 4 GB · no timeout");
      expect(t).toContain("Ports None published");
      // Labels fold by default, with their count.
      const labels = sub<Lit & { open: boolean; count: number }>(overview, "nsb-disclosure");
      expect([labels.open, labels.count]).toEqual([false, 2]);
      // The file's lines, the one without a time has no time column (never 1970 or 00:00).
      const logs = overview.shadowRoot?.querySelector(".logs")?.textContent ?? "";
      expect(logs).toBe("supervisor log opened\n10:29:59  state running → stopped (exit 0)");
      expect(overview.shadowRoot?.querySelectorAll(".logs .lt").length).toBe(1);
      el.remove();
    } finally {
      ipc.lastRun = null;
      ipc.details = null;
      ipc.recent = null;
    }
  });

  it("file_lines_without_a_time_hide_the_time_column", async () => {
    ipc.recent = () => ({ source: "file", lines: [{ cursor: "", timestamp_ms: 0, source: "system", data: "no time here" }] });
    try {
      const el = await mountDrawer(ALL, { state: "stopped", exit_code: 0 });
      const overview = sub<Lit>(el, "nsb-sandbox-overview");
      await settle(overview);
      const logs = overview.shadowRoot?.querySelector(".logs")?.textContent ?? "";
      expect(logs).toBe("no time here");
      expect(logs).not.toMatch(/1970|00:00|--:--/);
      el.remove();
    } finally {
      ipc.recent = null;
    }
  });

  it("a_run_that_ended_unseen_says_so_without_failing", async () => {
    const reason = "It ended without a word: the computer restarted, or its process was killed.";
    ipc.lastRun = { started_ms: NOW - 3 * 60_000, stopped_ms: NOW - 2 * 60_000, exit_code: null, failed: false, reason };
    try {
      const el = await mountDrawer(ALL, { state: "stopped", exit_code: 255 });
      await settle(el);
      const overview = sub<Lit>(el, "nsb-sandbox-overview");
      await settle(overview);
      expect(overview.shadowRoot?.querySelector(".why.plain")?.textContent).toContain(reason);
      expect(header(el).status).toBe("Stopped · 2 min ago");
      el.remove();
    } finally {
      ipc.lastRun = null;
    }
  });

  it("the_header_and_the_last_run_say_the_same_of_a_failure", async () => {
    const { statusLine } = await import("../src/sandbox-drawer");
    const row = { state: "error", exit_code: 255, started_at_ms: null } as Parameters<typeof statusLine>[0];
    const words = (failed: boolean | null) =>
      statusLine(row, failed === null ? null : { started_ms: null, stopped_ms: null, exit_code: null, failed, reason: null }, NOW).map((p) => p.text);
    // A desktop Stop of a dead starting sandbox: `error` in the list, no failure.
    expect(words(false)).toEqual(["Stopped"]);
    expect(words(true)).toEqual(["Failed"]);
    // Before the last run is read: the list's state, and no 255 as a code.
    expect(words(null)).toEqual(["Failed"]);
  });

  it("failed_run_shows_its_reason_in_the_last_run_card", async () => {
    ipc.lastRun = { started_ms: NOW - 3 * 60_000 - 4000, stopped_ms: NOW - 3 * 60_000, exit_code: 1, failed: true, reason: "The VM exited (code 1): Couldn't find or load libkrunfw.5.dylib" };
    try {
      const el = await mountDrawer(ALL, { state: "error", exit_code: 1 });
      await settle(el);
      const overview = sub<Lit>(el, "nsb-sandbox-overview");
      await settle(overview);
      expect(header(el).status).toBe("Failed · exit 1 · 3 min ago");
      expect(overview.shadowRoot?.querySelector(".lr .g .v")?.textContent).toBe("4 s");
      expect(overview.shadowRoot?.querySelector(".why")?.textContent).toContain("libkrunfw.5.dylib");
      el.remove();
    } finally {
      ipc.lastRun = null;
    }
  });

  it("log_read_failure_is_muted_with_try_again", async () => {
    let fail = true;
    ipc.recent = () => {
      if (fail) throw { code: "Internal", message: "Couldn't read the log of claude-a: Permission denied (os error 13)" };
      return { source: "file", lines: LINES };
    };
    noticeStore.reset();
    try {
      const el = await mountDrawer(ALL, { state: "stopped", exit_code: 0 });
      const overview = sub<Lit>(el, "nsb-sandbox-overview");
      await settle(overview);
      const box = overview.shadowRoot?.querySelector<HTMLElement>(".logs.none");
      expect(box?.textContent?.replace(/\s+/g, " ").trim()).toBe("Couldn't read the log.Try again");
      expect(box?.title).toContain("Permission denied");
      // Muted inside the box: no alert, no banner, no notification.
      expect(overview.shadowRoot?.querySelector('[role="alert"], nsb-banner')).toBeNull();
      expect(noticeStore.items).toEqual([]);
      expect(text(overview)).toContain("Open Logs tab");
      fail = false;
      box?.querySelector<HTMLElement>("nsb-button")?.click();
      await vi.waitFor(() => expect(overview.shadowRoot?.querySelector(".logs.none")).toBeNull());
      expect(overview.shadowRoot?.querySelector(".logs")?.textContent).toContain("state starting → running");
      el.remove();
    } finally {
      ipc.recent = null;
    }
  });

  it("empty_log_says_no_output_yet", async () => {
    ipc.recent = () => ({ source: "file", lines: [] });
    try {
      const el = await mountDrawer(ALL, { state: "stopped" });
      const overview = sub<Lit>(el, "nsb-sandbox-overview");
      await settle(overview);
      expect(overview.shadowRoot?.querySelector(".logs.none")?.textContent?.trim()).toBe("No output yet");
      el.remove();
    } finally {
      ipc.recent = null;
    }
  });

  it("running_overview_has_usage_sparklines", async () => {
    ipc.details = { cpus: 2, memory_mb: 2048, timeout_secs: 0, workdir: null, ports: ["3000 → 3000"], volumes: [], home: null };
    try {
      const el = await mountDrawer();
      el.metrics = { name: "claude-a", cpu_pct: 12.4, cpus: 2, host_mem_bytes: 0, mem_bytes: 812 * 1024 ** 2, mem_total_bytes: 2 * 1024 ** 3, disk_bytes: 1.9 * 1024 ** 3 };
      el.usage = [10, 20, 12].map((cpu, i) => ({ t: NOW - (3 - i) * 2000, cpu, mem: 800 * 1024 ** 2, disk: 1.9 * 1024 ** 3 }));
      await el.updateComplete;
      const overview = sub<Lit>(el, "nsb-sandbox-overview");
      await settle(overview);
      const t = text(overview);
      expect(t).toContain("CPU 12% of 2 vCPU");
      expect(t).toContain("Memory 812 MB / 2 GB");
      expect(t).toContain("Disk 1.9 GB");
      expect(t).toContain("Ports 3000 → 3000");
      const sparks = [...(overview.shadowRoot?.querySelectorAll<HTMLElement & { values: number[] }>("nsb-sparkline") ?? [])];
      expect(sparks.length).toBe(3);
      expect(sparks[0].values).toEqual([10, 20, 12]);
      el.remove();
    } finally {
      ipc.details = null;
    }
  });

  it("menu_has_snapshot_fork_recreate_copy_reveal_remove", async () => {
    ipc.skills = SKILLS;
    ipc.calls = [];
    try {
      const el = await mountDrawer(ALL, { project: "/Users/me/p" });
      await settle(el);
      expect(menuLabels(el)).toEqual(["Snapshot", "Fork", "Recreate", "Copy name", "Reveal folder", "—", "Delete"]);
      const items = el.shadowRoot?.querySelector<NsbMenu>("nsb-menu.more")?.items ?? [];
      expect(items.find((e) => "label" in e && e.label === "Delete")).toMatchObject({ danger: true });
      // Each item works: copy notifies, reveal asks the core, recreate is confirmed, remove goes to the page's safe flow.
      noticeStore.reset();
      const written: string[] = [];
      Object.defineProperty(navigator, "clipboard", { value: { writeText: async (t: string) => void written.push(t) }, configurable: true });
      await pick(el, "copy");
      await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ title: "Name copied" }));
      expect(written).toEqual(["claude-a"]);
      await pick(el, "reveal");
      await vi.waitFor(() => expect(ipc.calls).toContainEqual(["sandboxRevealProject", "claude-a"]));
      const asked: Confirm[] = [];
      const actions: string[] = [];
      el.addEventListener("nsb-confirm", (e) => asked.push((e as CustomEvent<Confirm>).detail));
      el.addEventListener("nsb-action", (e) => actions.push((e as CustomEvent<{ action: string }>).detail.action));
      await pick(el, "recreate");
      expect(asked.map((c) => [c.title, c.label])).toEqual([["Recreate claude-a?", "Recreate"]]);
      expect(ipc.calls.some((c) => c[0] === "sandboxRecreate")).toBe(false);
      await asked[0].run();
      expect(ipc.calls).toContainEqual(["sandboxRecreate", "claude-a"]);
      // It works on its own disk: what the user was shown of that goes along, also when
      // it is something else by the time they confirm.
      const loses = "Its last save was X.";
      SANDBOX_ENV.recreate_keeps = { work: "Clone", disk: "Kept", headless: false, loses };
      await pick(el, "recreate");
      await vi.waitFor(() => expect(asked).toHaveLength(2));
      expect(asked[1]).toMatchObject({ label: "Recreate anyway", body: expect.stringContaining(loses), ends: [] });
      // A sandbox of v0.3.0 has its disk only while it runs (sketch 2c⁗⁗).
      el.row = { ...el.row!, ends_with_run: "its files end with its run" };
      await pick(el, "recreate");
      await vi.waitFor(() => expect(asked).toHaveLength(3));
      expect(asked[2].ends).toEqual(["its files end with its run"]);
      SANDBOX_ENV.recreate_keeps = { work: "Clone", disk: "Kept", headless: false, loses: null };
      await asked[1].run();
      expect(ipc.calls).toContainEqual(["sandboxRecreate", "claude-a", loses]);
      await pick(el, "remove");
      expect(actions).toEqual(["remove"]);
      el.remove();

      // Items that don't apply are left out, never greyed.
      ipc.skills = { ...SKILLS, can_recreate: false };
      const bare = await mountDrawer(["lifecycle"], { project: null });
      await settle(bare);
      expect(menuLabels(bare)).toEqual(["Copy name", "—", "Delete"]);
      bare.remove();
    } finally {
      ipc.skills = null;
    }
  });

  it("mcp_tab_dot_when_a_server_needs_connect", async () => {
    ipc.skills = { ...SKILLS, pending_changes: 2 };
    ipc.mcp = MCP;
    ipc.auth = { m1: { id: "m1", state: "signed_out", expires_ms: null, error: null } };
    try {
      const el = await mountDrawer();
      await settle(el);
      const tabs = () => sub<NsbTabs & Lit>(el, "nsb-tabs").tabs;
      const tab = (v: string) => tabs().find((t) => t.value === v);
      expect(tab("skills")).toMatchObject({ count: 3, dot: true, dotLabel: "2 changes not applied" });
      expect(tab("mcp")).toMatchObject({ count: 2, dot: true, dotLabel: "1 server needs Connect" });
      // Signed in: the dot goes (the sign-in event redraws it).
      ipc.auth = { m1: { id: "m1", state: "signed_in", expires_ms: null, error: null } };
      window.dispatchEvent(new CustomEvent("nsb-mcp-auth-changed", { detail: null }));
      await el.updateComplete;
      expect(tab("mcp")?.dot).toBeFalsy();
      // An agent with no MCP (Aider) or no skills (oh-my): the tab is hidden, never greyed.
      ipc.mcp = { ...MCP, supported: false };
      ipc.skills = { ...SKILLS, supported: false };
      window.dispatchEvent(new CustomEvent("nsb-sandbox-mcp-changed", { detail: { sandbox: "claude-a", origin: null } }));
      window.dispatchEvent(new CustomEvent("nsb-sandbox-skills-changed", { detail: { sandbox: "claude-a", origin: null } }));
      await settle(el);
      expect(tabLabels(el)).toEqual(["Overview", "Logs", "Files", "Snapshots", "Vars"]);
      el.remove();
    } finally {
      ipc.skills = null;
      ipc.mcp = null;
      ipc.auth = {};
    }
  });

  it("esc_closes_and_cmd_period_opens_more", async () => {
    const el = await mountDrawer();
    let closed = 0;
    el.addEventListener("nsb-close", () => closed++);
    const menu = sub<NsbMenu & Lit>(el, "nsb-menu.more");
    const shown = vi.spyOn(menu, "show");
    // The platform's modifier only: ⌘ on macOS, Ctrl+Shift elsewhere.
    const mac = isMac();
    el.dispatchEvent(new KeyboardEvent("keydown", { key: ".", code: "Period", metaKey: !mac, ctrlKey: false, bubbles: true, composed: true }));
    expect(shown).not.toHaveBeenCalled();
    el.dispatchEvent(new KeyboardEvent("keydown", { key: ".", code: "Period", metaKey: mac, ctrlKey: !mac, shiftKey: !mac, bubbles: true, composed: true }));
    expect(shown).toHaveBeenCalled();
    el.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true, cancelable: true }));
    await vi.waitFor(() => expect(closed).toBe(1));
    // Esc a menu already took closes the menu only.
    const handled = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true, cancelable: true });
    handled.preventDefault();
    el.dispatchEvent(handled);
    // A showing tooltip takes Esc on the document (after the drawer saw it): the drawer stays.
    const tooltip = (e: KeyboardEvent) => e.key === "Escape" && e.preventDefault();
    document.addEventListener("keydown", tooltip);
    el.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true, cancelable: true }));
    await new Promise((r) => setTimeout(r, 10));
    document.removeEventListener("keydown", tooltip);
    expect(closed).toBe(1);
    el.remove();
  });

  it("menu_busy_follows_its_sandbox_and_covers_recreate", async () => {
    ipc.skills = SKILLS;
    let release!: () => void;
    ipc.hold = new Promise<void>((r) => (release = r));
    try {
      const el = await mountDrawer(ALL, { project: "/p" });
      await settle(el);
      const asked: Confirm[] = [];
      el.addEventListener("nsb-confirm", (e) => asked.push((e as CustomEvent<Confirm>).detail));
      await pick(el, "recreate");
      const running = asked[0].run();
      await el.updateComplete;
      // ••• spins while Recreate runs, as for the other menu actions.
      expect(header(el).more?.busy).toBe(true);
      expect(header(el).more?.spinner).toBe(true);
      // Another sandbox shown meanwhile is not busy.
      el.row = row({ name: "other" });
      await el.updateComplete;
      expect(header(el).more?.busy).toBe(false);
      release();
      await running;
      await el.updateComplete;
      expect(header(el).more?.busy).toBe(false);
      el.remove();
    } finally {
      ipc.skills = null;
      ipc.hold = null;
    }
  });

});
