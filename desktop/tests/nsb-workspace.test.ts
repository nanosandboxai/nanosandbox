import { describe, expect, it, vi } from "vitest";
import type { CommandOutcome } from "../src/ipc/bindings/CommandOutcome";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { WorkspaceSnapshot } from "../src/ipc/bindings/WorkspaceSnapshot";

const ipc = vi.hoisted(() => ({
  calls: [] as string[],
  outcome: { kind: "Workspace" } as CommandOutcome,
  onWorkspace: null as ((s: WorkspaceSnapshot) => void) | null,
  onNotice: null as ((text: string) => void) | null,
  startup: [] as string[]
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  const record = (name: string) => async (...args: unknown[]) => {
    ipc.calls.push(`${name}(${args.map((a) => JSON.stringify(a)).join(",")})`);
  };
  return {
    ...real,
    onWorkspace: async (cb: (s: WorkspaceSnapshot) => void) => {
      ipc.onWorkspace = cb;
      return () => {};
    },
    onNotice: async (cb: (text: string) => void) => {
      ipc.onNotice = cb;
      return () => {};
    },
    startupNotices: async () => ipc.startup,
    workspaceSnapshot: async () => ({ panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0 }),
    paneFocus: record("paneFocus"),
    paneZoom: record("paneZoom"),
    paneHide: record("paneHide"),
    paneKill: async (id: number) => {
      ipc.calls.push(`paneKill(${id})`);
      return { teardown: { kind: "NoClone" }, message: `Killed pane ${id}.` };
    },
    commandRun: async (input: string) => {
      ipc.calls.push(`commandRun(${JSON.stringify(input)})`);
      return ipc.outcome;
    },
    paneChangedFiles: async () => [{ status: "M", path: "src/lib.rs" }],
    paneMcp: async () => [],
    paneDiff: async () => "M\tsrc/lib.rs",
    paneEnvList: async () => []
  };
});

// The pane (xterm) has its own tests; here a stand-in records what the
// workspace asks of it and whether it was ever disconnected.
const fake = vi.hoisted(() => ({ disconnects: 0, sent: [] as string[], copies: 0, reconnects: 0 }));
vi.mock("../src/components/nsb-pane", () => {
  class FakePane extends HTMLElement {
    pane: unknown = null;
    focused = false;
    zoomed = false;
    focusTerminal() {}
    sendText(t: string) {
      fake.sent.push(t);
    }
    async copy() {
      fake.copies++;
    }
    async reconnect() {
      fake.reconnects++;
    }
    disconnectedCallback() {
      fake.disconnects++;
    }
  }
  customElements.define("nsb-pane", FakePane);
  return { NsbPane: FakePane };
});

const { NsbWorkspace, shownPanes, workspaceKey } = await import("../src/components/nsb-workspace");
const { gridLayout } = await import("../src/grid");
const { runtimeChecks } = await import("../src/components/nsb-first-run");
const { UPLOAD_SOON } = await import("../src/components/nsb-ws-drawer");

function pane(id: number, extra: Partial<Pane> = {}): Pane {
  return {
    id,
    sandbox: `sb-${id}`,
    agent: "claude",
    display_name: null,
    model: null,
    project: null,
    branch: null,
    mode: "Interactive",
    status: { kind: "Connected" },
    ...extra
  };
}

function snap(n: number, extra: Partial<WorkspaceSnapshot> = {}): WorkspaceSnapshot {
  const panes = Array.from({ length: n }, (_, i) => pane(i + 1));
  const dims: Record<number, [number, number]> = { 0: [0, 0], 1: [1, 1], 2: [1, 2], 3: [2, 2], 4: [2, 2], 5: [2, 3], 6: [2, 3] };
  const [rows, cols] = dims[n] ?? [3, 3];
  return { panes, focused: n > 0 ? 1 : null, zoomed: null, hidden: [], rows, cols, ...extra };
}

async function mount(s: WorkspaceSnapshot): Promise<InstanceType<typeof NsbWorkspace>> {
  const el = document.createElement("nsb-workspace") as InstanceType<typeof NsbWorkspace>;
  document.body.append(el);
  await vi.waitFor(() => expect(ipc.onWorkspace).not.toBeNull());
  await new Promise((r) => setTimeout(r, 0));
  ipc.onWorkspace?.(s);
  await el.updateComplete;
  return el;
}

function panes(el: HTMLElement): HTMLElement[] {
  return Array.from(el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-pane") ?? []);
}

/** Text of `el`'s shadow tree, including nested components' shadow trees. */
function deep(root: ShadowRoot | null | undefined): string {
  if (!root) return "";
  let out = root.textContent ?? "";
  for (const child of root.querySelectorAll("*")) out += ` ${deep(child.shadowRoot)}`;
  return out;
}

function text(el: HTMLElement): string {
  return deep(el.shadowRoot).replace(/\s+/g, " ");
}

function sub<T extends HTMLElement>(el: HTMLElement, tag: string): T {
  const found = el.shadowRoot?.querySelector<T>(tag);
  if (!found) throw new Error(`no ${tag}`);
  return found;
}

function key(init: KeyboardEventInit): void {
  window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
}

describe("nsb-workspace", () => {
  it("renders_2x2_for_four_panes", async () => {
    const el = await mount(snap(4));
    const grid = el.shadowRoot?.querySelector<HTMLElement>(".grid");
    expect(grid?.getAttribute("style")).toContain("grid-template-columns: repeat(2, minmax(0, 1fr))");
    expect(grid?.getAttribute("style")).toContain("grid-template-rows: repeat(2, minmax(0, 1fr))");
    const placed = panes(el).map((p) => p.getAttribute("style"));
    expect(placed).toEqual([
      "grid-row: 1; grid-column: 1 / span 1;",
      "grid-row: 1; grid-column: 2 / span 1;",
      "grid-row: 2; grid-column: 1 / span 1;",
      "grid-row: 2; grid-column: 2 / span 1;"
    ]);
    expect(panes(el).every((p) => !p.hasAttribute("hidden"))).toBe(true);
    expect(panes(el)[0]?.hasAttribute("focused")).toBe(true);
    expect(text(el)).toContain("4 panels · 0 hidden");
    el.remove();
  });

  it("stretches_a_short_last_row_like_the_tui", () => {
    // 3 panes: two on top, one full-width below.
    expect(gridLayout(3, 2, 2)).toEqual({
      tracks: 2,
      rows: 2,
      cells: [
        { row: 1, col: 1, span: 1 },
        { row: 1, col: 2, span: 1 },
        { row: 2, col: 1, span: 2 }
      ]
    });
    // 5 panes: three on top, two below (6 tracks: 2 each on top, 3 each below).
    expect(gridLayout(5, 2, 3).cells.map((c) => [c.row, c.col, c.span])).toEqual([
      [1, 1, 2],
      [1, 3, 2],
      [1, 5, 2],
      [2, 1, 3],
      [2, 4, 3]
    ]);
  });

  it("hides_hidden_panes_and_shows_only_the_zoomed_one_without_unmounting", async () => {
    fake.disconnects = 0;
    const el = await mount(snap(3));
    const before = panes(el);
    ipc.onWorkspace?.(snap(3, { hidden: [2], rows: 1, cols: 2 }));
    await el.updateComplete;
    expect(panes(el).map((p) => p.hasAttribute("hidden"))).toEqual([false, true, false]);
    expect(text(el)).toContain("1 hidden");
    ipc.onWorkspace?.(snap(3, { zoomed: 3, rows: 1, cols: 1 }));
    await el.updateComplete;
    expect(panes(el).map((p) => p.hasAttribute("hidden"))).toEqual([true, true, false]);
    expect(panes(el)).toEqual(before); // same elements, never re-created
    expect(fake.disconnects).toBe(0);
    expect(shownPanes(snap(3, { zoomed: 3 })).map((p) => p.id)).toEqual([3]);
    el.remove();
  });

  it("maps_the_keymap", () => {
    const k = (init: Partial<KeyboardEvent>) =>
      workspaceKey({ metaKey: true, shiftKey: false, altKey: false, ctrlKey: false, key: "", ...init });
    expect(k({ key: "2" })).toEqual({ kind: "focus", index: 1 });
    expect(k({ key: "Enter" })).toEqual({ kind: "zoom" });
    expect(k({ key: "w" })).toEqual({ kind: "hide" });
    expect(k({ key: "K", shiftKey: true })).toEqual({ kind: "kill" });
    expect(k({ key: "k" })).toEqual({ kind: "palette" });
    expect(k({ key: "k", metaKey: false })).toBeNull();
  });

  it("drives_focus_zoom_and_hide_from_the_keyboard", async () => {
    ipc.calls = [];
    const el = await mount(snap(3, { hidden: [2] }));
    key({ key: "2", metaKey: true }); // second *visible* pane = id 3
    key({ key: "Enter", metaKey: true });
    key({ key: "w", metaKey: true });
    await vi.waitFor(() => expect(ipc.calls).toEqual(["paneFocus(3)", "paneZoom(1)", "paneHide(1)"]));
    el.active = false; // another view shows: shortcuts are off
    await el.updateComplete;
    key({ key: "w", metaKey: true });
    await new Promise((r) => setTimeout(r, 0));
    expect(ipc.calls).toHaveLength(3);
    el.remove();
  });

  it("asks_before_killing_and_kills_on_confirm", async () => {
    ipc.calls = [];
    const el = await mount(snap(2));
    key({ key: "K", metaKey: true, shiftKey: true });
    await el.updateComplete;
    const dialog = el.shadowRoot?.querySelector('[role="alertdialog"]');
    expect(dialog?.textContent).toContain("Kill claude?");
    expect(ipc.calls).toEqual([]);
    el.shadowRoot?.querySelector<HTMLButtonElement>(".btn.danger")?.click();
    await vi.waitFor(() => expect(ipc.calls).toEqual(["paneKill(1)"]));
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector('[role="alertdialog"]')).toBeNull();
    expect(text(el)).toContain("Killed pane 1.");
    el.remove();
  });

  it("runs_footer_commands_and_acts_on_the_outcome", async () => {
    ipc.calls = [];
    fake.sent = [];
    const el = await mount(snap(2));
    const run = async (line: string, outcome: CommandOutcome) => {
      ipc.outcome = outcome;
      await el.run(line);
      await el.updateComplete;
    };
    await run("/zoom", { kind: "Workspace" });
    expect(ipc.calls).toContain('commandRun("/zoom")');
    await run("/help", { kind: "Message", text: "Available commands:" });
    expect(text(el)).toContain("Available commands:");
    await run("/mounts", { kind: "Unsupported", reason: "mounts are not shown in the desktop app yet" });
    expect(text(el)).toContain("Not available in the desktop app: mounts are not shown");
    await run("/kill", { kind: "ConfirmKill", pane_id: 2, label: "codex" });
    expect(el.shadowRoot?.querySelector('[role="alertdialog"]')?.textContent).toContain("Kill codex?");
    await run("hello", { kind: "Input", pane_id: 2, text: "hello" });
    expect(fake.sent).toEqual(["hello"]);
    await run("/theme light", { kind: "Theme", theme: "light" });
    expect(document.documentElement.dataset.theme).toBe("light");
    await run("/copy", { kind: "Copy", pane_id: 1 });
    expect(fake.copies).toBe(1);
    el.remove();
  });

  it("shows_the_focused_panes_changed_files_in_the_drawer", async () => {
    const el = await mount(snap(1, { panes: [pane(1, { branch: "nanosb/a3f9c1", project: "/p/nanosandbox" })] }));
    await vi.waitFor(() => expect(text(el)).toContain("Changed files · 1"));
    expect(text(el)).toContain("src/lib.rs");
    expect(text(el)).toContain("nanosb/a3f9c1");
    el.remove();
  });

  // Sketch screen 1 `.side`: "<agent> · <id>" facts, changed files with coloured
  // status letters, View diff / Upload… / Env, MCP list.
  it("renders_the_sketch_side_drawer", async () => {
    const el = await mount(snap(1, { panes: [pane(1, { branch: "nanosb/a3f9c1", project: "/p/nanosandbox" })] }));
    const drawer = sub<HTMLElement & { updateComplete: Promise<boolean> }>(el, "nsb-ws-drawer");
    await vi.waitFor(() => expect(drawer.shadowRoot?.querySelector(".files .M")?.textContent).toBe("M"));
    const titles = [...(drawer.shadowRoot?.querySelectorAll("h4") ?? [])].map((h) => h.textContent?.replace(/\s+/g, " ").trim());
    expect(titles).toEqual(["claude · a3f9c1", "Changed files · 1 ↻", "MCP · 0"]);
    const buttons = [...(drawer.shadowRoot?.querySelectorAll<HTMLButtonElement>(".actions .btn") ?? [])];
    expect(buttons.map((b) => [b.textContent, b.disabled])).toEqual([
      ["View diff", false],
      ["Upload…", true],
      ["Env", false]
    ]);
    expect(buttons[1]?.title).toBe(UPLOAD_SOON);
    el.remove();
  });

  // Sketch `.ws-bar`: Grid/Zoom tabs, "N panels · M hidden", Layout ▾, Show hidden (n).
  it("renders_the_sketch_toolbar", async () => {
    const el = await mount(snap(5, { hidden: [5] }));
    const bar = sub<HTMLElement & { updateComplete: Promise<boolean> }>(el, "nsb-ws-bar");
    const t = deep(bar.shadowRoot).replace(/\s+/g, " ");
    expect(t).toContain("Grid Zoom");
    expect(t).toContain("4 panels · 1 hidden");
    expect(t).toContain("⊞ Layout ▾");
    expect(t).toContain("Show hidden (1)");
    // Layout ▾ toggles the side drawer (same as /mcp).
    bar.shadowRoot?.querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]')?.click();
    await bar.updateComplete;
    [...(bar.shadowRoot?.querySelectorAll<HTMLButtonElement>(".menu button") ?? [])].find((b) => b.textContent?.includes("Side drawer"))?.click();
    await el.updateComplete;
    expect(el.drawer).toBe(false);
    expect(el.shadowRoot?.querySelector("nsb-ws-drawer")).toBeNull();
    el.remove();
  });

  // Sketch screen 6: the empty Workspace.
  it("renders_the_first_run_empty_state", async () => {
    const el = await mount(snap(0));
    el.runtime = {
      helper_socket: "/home/u/.nanosandbox/helper.sock",
      runtime_version: "0.3.0",
      protocol_version: "1.0.0",
      capabilities: ["lifecycle", "exec_pty", "logs", "metrics", "fs", "volumes", "secrets", "snapshots"],
      source: "SpawnedBundled",
      compatible: true,
      runtime_exe: null
    };
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-ws-bar")).toBeNull();
    expect(el.shadowRoot?.querySelector(".input")).toBeNull();
    const first = sub<HTMLElement & { updateComplete: Promise<boolean>; recent: unknown[] }>(el, "nsb-first-run");
    await first.updateComplete;
    const root = first.shadowRoot;
    expect(root?.querySelector("h3")?.textContent).toBe("No agents running");
    const ctas = [...(root?.querySelectorAll<HTMLButtonElement>(".cta .btn") ?? [])];
    expect(ctas.map((b) => [b.textContent, b.disabled])).toEqual([
      ["＋ New agent ⌘N", false],
      ["Browse sandboxes ⌘2", false]
    ]);
    // New agent (and a recent project, below) open the sheet via the shell.
    const sheets: unknown[] = [];
    el.addEventListener("nsb-new-agent", (e) => sheets.push((e as CustomEvent<unknown>).detail));
    ctas[0]?.click();
    expect(sheets).toEqual([{}]);
    // No recent.json yet: the list is hidden.
    expect(root?.textContent).not.toContain("Recent projects");
    const checks = [...(root?.querySelectorAll(".checks div") ?? [])].map((d) => d.textContent?.replace(/\s+/g, " ").trim());
    expect(checks).toEqual([
      "✓ nanosb-runtime 0.3.0 (bundled) · helper.sock",
      "✓ protocol 1.0 · lifecycle exec_pty logs metrics fs volumes secrets snapshots",
      "○ images — not advertised by this runtime"
    ]);

    // Browse sandboxes (and ⌘2 while empty) navigate to Sandboxes.
    const views: string[] = [];
    el.addEventListener("nsb-navigate", (e) => views.push((e as CustomEvent<string>).detail));
    ctas[1]?.click();
    key({ key: "2", metaKey: true });
    expect(views).toEqual(["sandboxes", "sandboxes"]);

    first.recent = [{ path: "~/devdone-labs/nanosandbox", detail: "2 branches", when: "2h ago" }];
    await first.updateComplete;
    const item = [...(root?.querySelectorAll(".it > *") ?? [])].map((c) => c.textContent);
    expect(item).toEqual(["nanosandbox", "~/devdone-labs · 2 branches", "2h ago"]);
    expect(root?.textContent).toContain("Recent projects");
    root?.querySelector<HTMLButtonElement>("button.it")?.click();
    expect(sheets).toEqual([{}, { project: "~/devdone-labs/nanosandbox" }]);
    el.remove();
  });

  it("checks_say_when_the_runtime_is_missing_or_incompatible", () => {
    expect(runtimeChecks(null)).toEqual([{ ok: false, text: "nanosb-runtime — not connected" }]);
  });

  it("shows_background_notices_once", async () => {
    ipc.startup = ["Cleaned up 1 leftover project clone"];
    const el = await mount(snap(1));
    await vi.waitFor(() => expect(text(el)).toContain("Cleaned up 1 leftover project clone"));
    // The same notice arriving live as well is not shown twice; a new one is.
    ipc.onNotice?.("Cleaned up 1 leftover project clone");
    ipc.onNotice?.("Another notice");
    await el.updateComplete;
    expect(text(el)).toContain("Another notice");
    expect(text(el)).not.toContain("Cleaned up");
    ipc.startup = [];
    el.remove();
  });
});
