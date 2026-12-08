import { describe, expect, it, vi } from "vitest";
import type { LogEvent } from "../src/ipc/bindings/LogEvent";
import type { LogLineDto } from "../src/ipc/bindings/LogLineDto";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import type { VolumeRow } from "../src/ipc/bindings/VolumeRow";
import type { Confirm } from "../src/components/confirm";

const NOW = new Date(2026, 11, 7, 12, 30, 0).getTime();
const at = (h: number, m: number, s: number) => new Date(2026, 11, 7, h, m, s).getTime();

const LINES: LogLineDto[] = [
  { cursor: "0", timestamp_ms: at(12, 1, 2), source: "system", data: "state starting → running" },
  { cursor: "1", timestamp_ms: at(12, 1, 3), source: "pty", data: "pty session 1 cols=96 rows=28" }
];

const VOLUMES: VolumeRow[] = [
  { name: "pg-data", backing: "disk-image · ext4", host_path: "/v/pg.img", used_bytes: 1.8 * 1024 ** 3, quota_bytes: 10 * 1024 ** 3, mounted_in: ["pg-test:/var/lib/postgresql"] },
  { name: "scratch", backing: "dir", host_path: "/v/scratch", used_bytes: 12 * 1024 ** 2, quota_bytes: null, mounted_in: [] }
];

const ipc = vi.hoisted(() => ({
  calls: [] as unknown[][],
  follows: [] as { cursor: string | null; onEvent: (ev: LogEvent) => void; tail?: number | null }[],
  stopped: [] as number[]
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
    logsRecent: rec("logsRecent", LINES),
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
    secretList: rec("secretList", [{ key: "ANTHROPIC_API_KEY" }, { key: "GITHUB_TOKEN" }]),
    secretSet: rec("secretSet", undefined),
    secretRemove: rec("secretRemove", undefined),
    volumeList: rec("volumeList", VOLUMES),
    volumeCreate: rec("volumeCreate", VOLUMES[1]),
    volumeRemove: rec("volumeRemove", undefined),
    volumeBrowse: rec("volumeBrowse", undefined)
  };
});

await import("../src/components/nsb-sandbox-drawer");
await import("../src/components/nsb-volumes");
const drawerLib = await import("../src/drawer");

const ALL = ["lifecycle", "pause", "logs", "fs", "snapshots", "secrets", "volumes"];

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

function row(over: Partial<SandboxRow> = {}): SandboxRow {
  return {
    name: "claude-a",
    image: "ghcr.io/nanosandboxai/claude:latest",
    agent: "claude",
    model: "opus-4",
    state: "running",
    exit_code: null,
    ports: [],
    project: null,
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

async function settle(el: Lit): Promise<void> {
  await new Promise((r) => setTimeout(r, 0));
  await el.updateComplete;
}

async function showTab(el: Awaited<ReturnType<typeof mountDrawer>>, label: string): Promise<Lit> {
  const tab = [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>(".dtabs button") ?? [])].find((b) => b.textContent?.trim() === label);
  if (!tab) throw new Error(`no tab ${label}`);
  tab.click();
  await el.updateComplete;
  const tag = { Logs: "nsb-drawer-logs", Files: "nsb-drawer-files", Snapshots: "nsb-drawer-snapshots", Env: "nsb-drawer-env" }[label];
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
    const tabs = [...(el.shadowRoot?.querySelectorAll(".dtabs button") ?? [])].map((b) => b.textContent?.trim());
    expect(tabs).toEqual(["Overview", "Logs", "Files", "Snapshots", "Env"]);
    expect(text(el)).toMatchSnapshot("overview");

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

    const env = await showTab(el, "Env");
    expect(text(env)).toMatchSnapshot("env");
    el.remove();
  });

  it("hides_tabs_and_buttons_the_runtime_cannot_serve", async () => {
    const el = await mountDrawer(["lifecycle", "fs"]);
    const tabs = [...(el.shadowRoot?.querySelectorAll(".dtabs button") ?? [])].map((b) => b.textContent?.trim());
    expect(tabs).toEqual(["Overview", "Files"]);
    const buttons = [...(el.shadowRoot?.querySelectorAll(".actions .btn") ?? [])].map((b) => b.textContent?.trim());
    expect(buttons).toEqual(["Pause", "Kill"]);
    expect(text(el)).not.toContain("Recent logs");
    // A tab that disappears (capabilities changed) falls back to Overview.
    el.tab = "snapshots";
    await el.updateComplete;
    expect(el.tab).toBe("overview");
    el.remove();
  });

  it("overview_shows_recent_logs_and_wires_snapshot_and_fork", async () => {
    ipc.calls = [];
    const el = await mountDrawer();
    await settle(el);
    expect(el.shadowRoot?.querySelector(".logs")?.textContent).toBe(
      "12:01:02 system  state starting → running\n12:01:03 pty     pty session 1 cols=96 rows=28"
    );
    expect(ipc.calls).toContainEqual(["logsRecent", "claude-a", 4]);
    const btn = (label: string) =>
      [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>(".actions .btn") ?? [])].find((b) => b.textContent?.trim() === label);
    btn("Snapshot")?.click();
    await vi.waitFor(() => expect(text(el)).toContain("Snapshot a3f9c1-new created"));
    btn("Fork")?.click();
    await vi.waitFor(() => expect(text(el)).toContain("Forked into claude-a-fork-1a2b (stopped)"));
    const actions: string[] = [];
    el.addEventListener("nsb-action", (e) => actions.push((e as CustomEvent<{ action: string }>).detail.action));
    btn("Pause")?.click();
    btn("Kill")?.click();
    expect(actions).toEqual(["pause", "kill"]);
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
    expect(sub<HTMLButtonElement & Lit>(el, '.dtabs [aria-selected="true"]').textContent?.trim()).toBe("Logs");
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

  it("env_sends_the_value_once_and_clears_it", async () => {
    ipc.calls = [];
    const el = await mountDrawer();
    const env = await showTab(el, "Env");
    expect(text(env)).toContain("GITHUB_TOKEN ••••••••");
    const [name, value] = [...(env.shadowRoot?.querySelectorAll<HTMLInputElement>("input") ?? [])];
    expect(value.type).toBe("password");
    name.value = "OPENAI_API_KEY";
    name.dispatchEvent(new Event("input"));
    value.value = "sk-test";
    await env.updateComplete;
    env.shadowRoot?.querySelector<HTMLButtonElement>('button[type="submit"]')?.click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["secretSet", "claude-a", "OPENAI_API_KEY", "sk-test"]));
    expect(value.value).toBe("");

    const asked: Confirm[] = [];
    el.addEventListener("nsb-confirm", (e) => asked.push((e as CustomEvent<Confirm>).detail));
    env.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-label="Remove GITHUB_TOKEN"]')?.click();
    expect(asked.map((c) => c.title)).toEqual(["Remove GITHUB_TOKEN?"]);
    expect(ipc.calls.some((c) => c[0] === "secretRemove")).toBe(false);
    await asked[0].run();
    expect(ipc.calls).toContainEqual(["secretRemove", "claude-a", "GITHUB_TOKEN"]);
    el.remove();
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
    await vi.waitFor(() => expect(text(files)).toContain("update Nanosandbox"));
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

describe("nsb-volumes", () => {
  async function mountVolumes(caps: string[] = ALL) {
    const el = document.createElement("nsb-volumes");
    el.capabilities = caps;
    document.body.append(el);
    await settle(el);
    await settle(el);
    return el;
  }

  it("renders_the_sketch_table", async () => {
    const el = await mountVolumes();
    expect(text(el)).toMatchSnapshot("volumes");
    const head = [...(el.shadowRoot?.querySelectorAll("th") ?? [])].map((t) => t.textContent);
    expect(head).toEqual(["Name", "Backing", "Size / quota", "Mounted in", ""]);
    expect(el.shadowRoot?.querySelector(".sub")?.textContent).toBe("2 · 1.8 GB");
    el.remove();
  });

  it("confirms_remove_and_validates_create", async () => {
    ipc.calls = [];
    const el = await mountVolumes();
    el.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-label="Remove scratch"]')?.click();
    await el.updateComplete;
    expect(text(el)).toContain("Remove volume scratch?");
    expect(ipc.calls.some((c) => c[0] === "volumeRemove")).toBe(false);
    el.shadowRoot?.querySelector<HTMLButtonElement>(".dialog .btn.danger")?.click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["volumeRemove", "scratch"]));
    await settle(el);

    el.name = "../etc";
    await el.create();
    expect(el.error).toContain("not a valid volume name");
    el.name = "cache";
    await el.create();
    expect(ipc.calls).toContainEqual(["volumeCreate", "cache", null]);
    el.remove();
  });

  it("says_when_the_runtime_has_no_volumes_capability", async () => {
    ipc.calls = [];
    const el = await mountVolumes(["lifecycle"]);
    expect(text(el)).toContain("does not advertise the volumes capability");
    expect(ipc.calls.some((c) => c[0] === "volumeList")).toBe(false);
    el.remove();
  });
});

describe("drawer helpers", () => {
  it("formats_paths_sizes_and_lines", () => {
    expect(drawerLib.parentPath("/a/b/")).toBe("/a");
    expect(drawerLib.parentPath("/a")).toBe("/");
    expect(drawerLib.joinPath("/", "x")).toBe("/x");
    expect(drawerLib.crumbs("/home/dev")).toEqual([
      ["/", "/"],
      ["home", "/home"],
      ["dev", "/home/dev"]
    ]);
    expect(drawerLib.sizeQuota(VOLUMES[0])).toBe("1.8 GB / 10 GB");
    expect(drawerLib.fileSize(512)).toBe("512 B");
    expect(drawerLib.logTime(0)).toBe("--:--:--");
    expect(drawerLib.validSecretKey("OPENAI_API_KEY")).toBe(true);
    expect(drawerLib.validSecretKey("9X")).toBe(false);
    expect(drawerLib.percent(5, 10)).toBe(50);
    const many = Array.from({ length: drawerLib.MAX_LOG_LINES + 5 }, (_, i) => ({ ...LINES[0], cursor: String(i) }));
    const kept = drawerLib.appendLines([], many);
    expect(kept.length).toBe(drawerLib.MAX_LOG_LINES);
    expect(kept[0].cursor).toBe("5");
  });
});
