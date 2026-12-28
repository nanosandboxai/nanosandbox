import { beforeEach, describe, expect, it, vi } from "vitest";
import { bootstrapFixture, setPlatform } from "./fixtures";
import { REMOVING_EVENT } from "../src/quit-guard";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import type { CommandOutcome } from "../src/ipc/bindings/CommandOutcome";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { WorkspaceSnapshot } from "../src/ipc/bindings/WorkspaceSnapshot";
import wsUploadRs from "../src-tauri/src/commands/ws_upload.rs?raw";

const ipc = vi.hoisted(() => ({
unsaved: null as string | null,
  calls: [] as string[],
  outcome: { kind: "Workspace" } as CommandOutcome,
  confirmed: { kind: "Message", text: "done" } as CommandOutcome,
  onWorkspace: null as ((s: WorkspaceSnapshot) => void) | null,
  onNotice: null as ((text: string) => void) | null,
  startup: [] as string[],
  uploads: [] as unknown[][],
  onUpload: null as ((p: unknown) => void) | null,
  uploadError: null as unknown,
  drawerWidth: 340,
  drawerWidthGet: null as (() => Promise<number>) | null
}));

const dialog = vi.hoisted(() => ({ picked: null as string[] | null }));
vi.mock("../src/ipc/env", () => ({
  sandboxEnvGet: async (name: string) => ({ sandbox: name, own: [], inherited: [], env_file: null, env_file_error: null, pending: false }),
  envVarsGet: async () => ({ vars: [], store: "encrypted secret store", import_login_shell: false, login_shell: { ran: false, imported: [], error: null } })
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: async () => dialog.picked }));
// The panel's groups per repository have their own tests: here the plain list.
vi.mock("../src/ipc/branch", async (importOriginal) => ({ ...(await importOriginal<object>()), paneRepos: async () => [] }));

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
    workspaceSnapshot: async () => ({ panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0, layout: "tabs" }),
    drawerWidthGet: async () => (ipc.drawerWidthGet ? ipc.drawerWidthGet() : ipc.drawerWidth),
    drawerWidthSet: async (width: number) => {
      ipc.calls.push(`drawerWidthSet(${width})`);
      return width;
    },
    paneFocus: record("paneFocus"),
    paneZoom: record("paneZoom"),
    paneHide: record("paneHide"),
    paneKill: async (id: number, keepClone = false) => {
      ipc.calls.push(keepClone ? `paneKill(${id}, keep)` : `paneKill(${id})`);
      if (keepClone) return { teardown: { kind: "Left", clone: "/c/web", cleanup: "nanosb cleanup --clone /c/web" }, message: "" };
      if (ipc.unsaved !== null) throw { code: "SaveFailed", message: ipc.unsaved };
      return { teardown: { kind: "NoClone" }, message: `Killed pane ${id}.` };
    },
    commandRun: async (input: string) => {
      ipc.calls.push(`commandRun(${JSON.stringify(input)})`);
      return ipc.outcome;
    },
    commandConfirm: async (action: unknown) => {
      ipc.calls.push(`commandConfirm(${JSON.stringify(action)})`);
      return ipc.confirmed;
    },
    paneChangedFiles: async () => [{ status: "M", path: "src/lib.rs", added: 3, removed: 1, changed_ms: null }],
    snapshotList: async () => [],
    sandboxAction: record("sandboxAction"),
    paneDiff: async () => "M\tsrc/lib.rs",
    fsUploadWorkspace: async (...args: unknown[]) => {
      ipc.uploads.push(args);
      if (ipc.uploadError) throw ipc.uploadError;
      return { upload_id: 7 };
    },
    onUpload: async (cb: (p: unknown) => void) => {
      ipc.onUpload = cb;
      return () => {};
    }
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

const { DRAWER_WAIT_MS, NsbWorkspace, killedNotice, projectView, shownPanes, workspaceKey } = await import("../src/components/nsb-workspace");
const { DRAWER_WIDTH, clampDrawer, drawerBounds, gridDims } = await import("../src/workspace");
const { shortcut } = await import("../src/keymap");
const { noticeStore } = await import("../src/notices");
const { WORKSPACE_UPLOAD_DEST } = await import("../src/components/nsb-ws-drawer");

function pane(id: number, extra: Partial<Pane> = {}): Pane {
  return {
    id,
    sandbox: `sb-${id}`,
    agent: "claude",
    display_name: null,
    model: null,
    project: null,
    branch: null,
    folder: false,
    mode: "Interactive",
    status: { kind: "Connected" },
    startup: null,
    stopping: null,
    resumable: false,
    ...extra
  };
}

function snap(n: number, extra: Partial<WorkspaceSnapshot> = {}): WorkspaceSnapshot {
  const panes = Array.from({ length: n }, (_, i) => pane(i + 1));
  const dims: Record<number, [number, number]> = { 0: [0, 0], 1: [1, 1], 2: [1, 2], 3: [2, 2], 4: [2, 2], 5: [2, 3], 6: [2, 3] };
  const [rows, cols] = dims[n] ?? [3, 3];
  // These tests cover the grid; nsb-workspace-tabs.test.ts covers Tabs (the default).
  return { panes, focused: n > 0 ? 1 : null, zoomed: null, hidden: [], rows, cols, layout: "grid", ...extra };
}

/** A runtime whose helper relays uploads (`fs_write_relay`). */
const RELAY_RUNTIME = bootstrapFixture({ capabilities: ["lifecycle", "exec_pty", "fs", "fs_write_relay"] }).runtime;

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


type KitDialog = HTMLElement & { open: boolean; heading: string; tone: string };

/** The Workspace's kill confirm (the kit's danger dialog). */
function killDialog(el: Element): KitDialog | null {
  return el.shadowRoot?.querySelector<KitDialog>("nsb-dialog.confirm") ?? null;
}

describe("nsb-workspace", () => {
  // ⌘ shortcuts by default; the Linux tests switch to Ctrl+Shift.
  beforeEach(() => setPlatform("mac"));

  it("a_failed_create_is_notified_once_with_its_cause_and_has_no_metrics", async () => {
    const raw = "Interactive mode needs the exec agent: exec agent not found at /h/.nanosandbox-dev/guest-bin/exec-agent; build it with: …";
    const step = { id: "prepare", label: "Preparing sandbox", started_ms: 1, elapsed_ms: null, detail: null, bytes_done: null, bytes_total: null };
    const creating = pane(1, { sandbox: "claude-4ed436ca", status: { kind: "Loading", step: "Preparing sandbox" }, startup: { steps: [{ ...step, state: "active" }] } });
    const failed = pane(1, { sandbox: "claude-4ed436ca", status: { kind: "Error", msg: raw }, startup: { steps: [{ ...step, state: "failed", elapsed_ms: 5 }] } });
    const el = await mount(snap(0));
    el.drawer = true;
    const panels: (string | null)[] = [];
    el.addEventListener("nsb-panel-sandbox", (e) => panels.push((e as CustomEvent<string | null>).detail));
    ipc.onWorkspace?.({ ...snap(0), panes: [creating], focused: 1 });
    await el.updateComplete;
    const before = noticeStore.items.length;
    ipc.onWorkspace?.({ ...snap(0), panes: [failed], focused: 1 });
    await el.updateComplete;
    ipc.onWorkspace?.({ ...snap(0), panes: [failed], focused: 1 });
    await el.updateComplete;
    const added = noticeStore.items.slice(0, noticeStore.items.length - before);
    expect(added).toHaveLength(1);
    expect(added[0]).toMatchObject({
      tone: "error",
      title: "Could not start claude-4ed436ca",
      detail: "The runtime files are incomplete: exec-agent is missing from /h/.nanosandbox-dev/guest-bin.",
      raw: `Internal: ${raw}`
    });
    expect(added[0].action?.label).toBe("Open runtime settings");
    expect(text(el)).not.toContain("could not be reached");
    // The panel's meters asked for the creating sandbox, then for nothing.
    expect(panels).toContain("claude-4ed436ca");
    expect(panels.at(-1)).toBeNull();
    el.drawer = false;
    el.remove();
  });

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
    // The bar no longer counts panes; nothing hidden leaves "Show hidden" off.
    expect(text(el)).toContain("Show hidden (0)");
    el.remove();
  });

  it("hides_hidden_panes_and_shows_only_the_zoomed_one_without_unmounting", async () => {
    fake.disconnects = 0;
    const el = await mount(snap(3));
    const before = panes(el);
    ipc.onWorkspace?.(snap(3, { hidden: [2], rows: 1, cols: 2 }));
    await el.updateComplete;
    expect(panes(el).map((p) => p.hasAttribute("hidden"))).toEqual([false, true, false]);
    expect(text(el)).toContain("Show hidden (1)");
    ipc.onWorkspace?.(snap(3, { zoomed: 3, rows: 1, cols: 1 }));
    await el.updateComplete;
    expect(panes(el).map((p) => p.hasAttribute("hidden"))).toEqual([true, true, false]);
    expect(panes(el)).toEqual(before); // same elements, never re-created
    expect(fake.disconnects).toBe(0);
    expect(shownPanes(snap(3, { zoomed: 3 })).map((p) => p.id)).toEqual([3]);
    el.remove();
  });

  it("linux_plain_ctrl_reaches_terminal", async () => {
    setPlatform("linux");
    for (const k of ["w", "k", "n", "1", "Enter", "p"]) {
      expect(workspaceKey({ metaKey: false, shiftKey: false, altKey: false, ctrlKey: true, key: k })).toBeNull();
    }
    ipc.calls = [];
    const el = await mount(snap(3));
    const events = ["w", "k", "n", "1"].map(
      (k) => new KeyboardEvent("keydown", { key: k, ctrlKey: true, bubbles: true, cancelable: true })
    );
    for (const ev of events) window.dispatchEvent(ev);
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
    // Nothing consumed: the keys go on to the focused terminal.
    expect(events.map((e) => e.defaultPrevented)).toEqual([false, false, false, false]);
    expect(ipc.calls).toEqual([]);
    expect(killDialog(el)?.open).toBe(false);
    el.remove();
  });

  it("linux_ctrl_shift_k_kills", async () => {
    setPlatform("linux");
    ipc.calls = [];
    const el = await mount(snap(2));
    key({ key: "K", ctrlKey: true, shiftKey: true });
    await el.updateComplete;
    expect([killDialog(el)?.open, killDialog(el)?.heading]).toEqual([true, "Kill claude?"]);
    // …and Ctrl+Shift+2 / Ctrl+Shift+W drive focus and hide.
    killDialog(el)?.querySelector<HTMLElement>('[data-close="cancel"]')?.click();
    key({ key: "@", code: "Digit2", ctrlKey: true, shiftKey: true });
    key({ key: "W", ctrlKey: true, shiftKey: true });
    await vi.waitFor(() => expect(ipc.calls).toEqual(["paneFocus(2)", "paneHide(1)"]));
    el.remove();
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
    // The kit's danger dialog with the old wording.
    const dialog = killDialog(el);
    expect([dialog?.open, dialog?.heading, dialog?.tone]).toEqual([true, "Kill claude?", "danger"]);
    expect(dialog?.textContent).toContain("Work in its project clone is committed and fetched back");
    expect([...(dialog?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim())).toEqual(["Cancel", "Kill"]);
    expect(ipc.calls).toEqual([]);
    dialog?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(ipc.calls).toEqual(["paneKill(1)"]));
    await el.updateComplete;
    expect(killDialog(el)?.open).toBe(false);
    // The bell's card: "Killed" with the sandbox as its chip and the teardown in plain words.
    expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "Killed", subject: "sb-1" });
    expect(noticeStore.items[0]?.detail).toContain("teardown was skipped");
    el.remove();
  });

  it("a_pane_gone_with_unsaved_edits_in_the_editor_says_they_were_discarded", async () => {
    const el = await mount(snap(2));
    el.file = { paneId: 1, repo: "", path: "out/report.md", reference: null };
    await el.updateComplete;
    const editor = el.shadowRoot!.querySelector("nsb-editor-view")!;
    editor.dirty = true;
    noticeStore.reset();
    ipc.onWorkspace?.({ ...snap(2), panes: [pane(2)], focused: 2 });
    await el.updateComplete;
    expect(el.file).toBeNull();
    expect(noticeStore.items[0]).toMatchObject({ tone: "warning", title: "Unsaved changes to report.md were discarded" });
    el.remove();
  });

  it("asks_about_unsaved_edits_only_for_its_sandbox_and_is_read_only_while_removed", async () => {
    const el = await mount(snap(2));
    el.file = { paneId: 1, repo: "", path: "out/report.md", reference: null };
    await el.updateComplete;
    const editor = el.shadowRoot!.querySelector("nsb-editor-view")!;
    // Nothing unsaved: nothing to ask.
    expect(el.hasUnsaved(null)).toBe(false);
    expect(await el.askUnsaved(["sb-1"])).toBe(true);
    editor.dirty = true;
    expect([el.hasUnsaved(null), el.hasUnsaved(["sb-1"]), el.hasUnsaved(["sb-2"])]).toEqual([true, true, false]);
    // Another sandbox's remove does not ask.
    const asked = vi.spyOn(editor, "requestClose").mockResolvedValue(false);
    expect(await el.askUnsaved(["sb-2"])).toBe(true);
    expect(asked).not.toHaveBeenCalled();
    // Its own: the drawer's answer (Cancel here).
    expect(await el.askUnsaved(["sb-1"])).toBe(false);
    expect(asked).toHaveBeenCalledTimes(1);
    // The app removes sb-1: its file is read-only meanwhile, from the
    // remove's start (its stop included), before its row says so.
    expect(editor.removing).toBe(false);
    const tell = (name: string, removing: boolean) =>
      window.dispatchEvent(new CustomEvent(REMOVING_EVENT, { detail: { name, removing } }));
    tell("sb-2", true);
    await el.updateComplete;
    expect(editor.removing).toBe(false);
    tell("sb-1", true);
    await el.updateComplete;
    expect(editor.removing).toBe(true);
    tell("sb-1", false);
    await el.updateComplete;
    expect(editor.removing).toBe(false);
    el.sandboxes = [{ name: "sb-1", state: "removing" } as SandboxRow];
    await el.updateComplete;
    expect(editor.removing).toBe(true);
    el.remove();
  });

  it("offers_to_keep_the_clone_when_its_work_cannot_be_saved", async () => {
    ipc.calls = [];
    ipc.unsaved = "sb-1 is stopped, but its project work could not be saved: disk full. Its clone (/c/web) was kept.";
    const el = await mount(snap(2));
    const confirm = async () => {
      await el.updateComplete;
      killDialog(el)?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    };
    key({ key: "K", metaKey: true, shiftKey: true });
    await confirm();
    await vi.waitFor(() => expect(killDialog(el)?.heading).toBe("Close claude without saving its work?"));
    expect(killDialog(el)?.open).toBe(true);
    expect(killDialog(el)?.textContent).toContain("disk full. Its clone (/c/web) was kept.");
    expect(killDialog(el)?.querySelector('[data-close="confirm"]')?.textContent?.trim()).toBe("Close pane, keep the clone");
    await confirm();
    await vi.waitFor(() => expect(ipc.calls).toEqual(["paneKill(1)", "paneKill(1, keep)"]));
    await vi.waitFor(() => expect(noticeStore.items[0]?.detail).toContain("nanosb cleanup --clone /c/web"));
    // `/kill --keep-clone` asks that at once.
    ipc.outcome = { kind: "ConfirmKill", pane_id: 2, label: "codex", keep_clone: true };
    await el.run("/kill 2 --keep-clone");
    await el.updateComplete;
    expect(killDialog(el)?.heading).toBe("Close codex without saving its work?");
    ipc.unsaved = null;
    el.remove();
  });

  // `/stop` and `/restart` of a sandbox whose files end with its run (sketch 2c⁗⁗), and Kill.
  it("a_command_that_ends_files_asks_and_runs_after_a_yes", async () => {
    ipc.calls = [];
    const el = await mount(snap(1));
    const sandbox = snap(1).panes[0].sandbox;
    const ends = "An older nanosb runs it, and its files end with that run.";
    const dialog = () => el.renderRoot.querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.confirm")!;
    const note = () => (dialog().querySelector("nsb-ends-note") as { ends: string[] } | null)?.ends;
    for (const [action, title] of [
      ["stop", `Stop ${sandbox}?`],
      ["restart", `Restart ${sandbox}?`]
    ] as const) {
      const ran = `sandboxAction(${JSON.stringify(sandbox)},${JSON.stringify(action)})`;
      for (const answer of ["cancel", "confirm"]) {
        ipc.outcome = { kind: "EndsWithRun", sandbox, action, ends };
        await el.run(`/${action}`);
        await el.updateComplete;
        expect([dialog().open, dialog().heading, note()]).toEqual([true, title, [ends]]);
        expect(ipc.calls).not.toContain(ran);
        dialog().querySelector<HTMLElement>(`nsb-button[data-close="${answer}"]`)!.click();
        await vi.waitFor(() => expect(dialog().open).toBe(false));
      }
      await vi.waitFor(() => expect(ipc.calls.filter((c) => c === ran)).toHaveLength(1));
    }
    el.sandboxes = [{ name: sandbox, state: "running", ends_with_run: ends } as SandboxRow];
    ipc.outcome = { kind: "ConfirmKill", pane_id: 1, label: "claude", keep_clone: false };
    await el.run("/kill");
    await el.updateComplete;
    expect([dialog().heading, note()]).toEqual(["Kill claude?", [ends]]);
    dialog().querySelector<HTMLElement>('nsb-button[data-close="cancel"]')!.click();
    await vi.waitFor(() => expect(dialog().open).toBe(false));
    // (happy-dom trips over a focus that a closed dialog left behind.)
    (document.activeElement as HTMLElement | null)?.blur();
    el.remove();
  });

  // The palette runs slash commands through `run` (the Workspace has no command line).
  it("runs_palette_commands_and_acts_on_the_outcome", async () => {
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
    await run("/exec ls", { kind: "Unsupported", reason: "type the command in the pane's terminal instead" });
    expect(noticeStore.items[0]).toMatchObject({ tone: "warning", title: "Not available in the desktop app", detail: "type the command in the pane's terminal instead" });
    await run("/kill", { kind: "ConfirmKill", pane_id: 2, label: "codex", keep_clone: false });
    expect([killDialog(el)?.open, killDialog(el)?.heading]).toEqual([true, "Kill codex?"]);
    await run("hello", { kind: "Input", pane_id: 2, text: "hello" });
    expect(fake.sent).toEqual(["hello"]);
    await run("/theme light", { kind: "Theme", theme: "light" });
    expect(document.documentElement.dataset.theme).toBe("light");
    await run("/copy", { kind: "Copy", pane_id: 1 });
    expect(fake.copies).toBe(1);
    await run("/clearhistory", { kind: "ClearHistory" });
    expect(noticeStore.items[0]).toMatchObject({ tone: "info", title: "No command history to clear" });
    expect(el.shadowRoot?.querySelector("input")).toBeNull();
    el.remove();
  });

  it("renders_tables_and_details_from_commands", async () => {
    const el = await mount(snap(1));
    ipc.outcome = {
      kind: "Table",
      title: "nanosb state disk usage",
      columns: ["Directory", "Size"],
      rows: [["clones", "1.0 KiB"]],
      note: "Under /tmp/nsb"
    };
    await el.run("/disk");
    await el.updateComplete;
    const out = sub<HTMLElement>(el, "nsb-cmd-output");
    await (out as unknown as { updateComplete: Promise<unknown> }).updateComplete;
    const cells = [...(out.shadowRoot?.querySelectorAll("th, td") ?? [])].map((c) => c.textContent);
    expect(cells).toEqual(["Directory", "Size", "clones", "1.0 KiB"]);
    expect(text(el)).toContain("Under /tmp/nsb");

    ipc.outcome = {
      kind: "Details",
      title: "Skill: tdd",
      fields: [{ key: "Version", value: "1.0" }],
      body: "# TDD"
    };
    await el.run("/skills show tdd");
    await el.updateComplete;
    await (out as unknown as { updateComplete: Promise<unknown> }).updateComplete;
    const kv = [...(out.shadowRoot?.querySelectorAll(".kv span") ?? [])].map((c) => c.textContent);
    expect(kv).toEqual(["Version", "1.0"]);
    expect(out.shadowRoot?.querySelector(".body")?.textContent).toBe("# TDD");
    out.shadowRoot?.querySelector<HTMLButtonElement>(".x")?.click();
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-cmd-output")).toBeNull();
    el.remove();
  });

  it("confirms_destructive_commands_before_running_them", async () => {
    ipc.calls = [];
    const el = await mount(snap(1));
    ipc.outcome = {
      kind: "Confirm",
      action: { kind: "Discard", pane_id: 1 },
      title: "Discard claude's changes?",
      body: "The project clone is reset to its base commit.",
      items: ["clone /c/a3f9c1", "reset --hard 4e1c2a9"],
      confirm: "Discard"
    };
    await el.run("/discard");
    await el.updateComplete;
    const dlg = sub<HTMLElement>(el, "nsb-cmd-confirm");
    await (dlg as unknown as { updateComplete: Promise<unknown> }).updateComplete;
    const kit = () => dlg.shadowRoot?.querySelector<KitDialog>("nsb-dialog") ?? null;
    expect([kit()?.open, kit()?.heading, kit()?.tone]).toEqual([true, "Discard claude's changes?", "danger"]);
    expect([...(dlg.shadowRoot?.querySelectorAll("li") ?? [])].map((l) => l.textContent)).toEqual(["clone /c/a3f9c1", "reset --hard 4e1c2a9"]);
    // Cancel runs nothing.
    kit()?.querySelector<HTMLElement>('[data-close="cancel"]')?.click();
    await el.updateComplete;
    expect(el.confirmCmd).toBeNull();
    expect(ipc.calls.some((c) => c.startsWith("commandConfirm"))).toBe(false);

    await el.run("/discard");
    await el.updateComplete;
    ipc.confirmed = { kind: "Message", text: "Discarded agent changes; clone reset to 4e1c2a9." };
    const again = sub<HTMLElement>(el, "nsb-cmd-confirm");
    await (again as unknown as { updateComplete: Promise<unknown> }).updateComplete;
    again.shadowRoot?.querySelector<HTMLElement>('nsb-dialog [data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(ipc.calls).toContain('commandConfirm({"kind":"Discard","pane_id":1})'));
    await vi.waitFor(() => expect(text(el)).toContain("Discarded agent changes; clone reset to 4e1c2a9."));
    expect(el.confirmCmd).toBeNull();
    el.remove();
  });

  it("opens_logs_and_reports_project_changes_to_the_shell", async () => {
    const el = await mount(snap(1));
    const seen: unknown[] = [];
    el.addEventListener("nsb-open-logs", (e) => seen.push((e as CustomEvent).detail));
    el.addEventListener("nsb-projects-changed", () => seen.push("projects"));
    ipc.outcome = { kind: "OpenLogs", sandbox: "sb-1", tail: 20 };
    await el.run("/logs 20");
    ipc.outcome = { kind: "ProjectsChanged", text: "Forgot project '/p'." };
    await el.run("/projects forget /p");
    await el.updateComplete;
    expect(seen).toEqual([{ sandbox: "sb-1", tail: 20 }, "projects"]);
    expect(text(el)).toContain("Forgot project '/p'.");
    el.remove();
  });

  it("shows_the_focused_panes_changed_files_in_the_drawer", async () => {
    const el = await mount(snap(1, { panes: [pane(1, { branch: "nanosb/a3f9c1", project: "/p/nanosandbox" })] }));
    const drawer = sub<HTMLElement & { updateComplete: Promise<boolean> }>(el, "nsb-ws-drawer");
    await vi.waitFor(() => expect(drawer.shadowRoot?.querySelector<HTMLElement & { count: unknown }>("section.files nsb-disclosure")?.count).toBe(1));
    expect(text(el)).toContain("src/lib.rs");
    expect(text(el)).toContain("nanosb/a3f9c1");
    el.remove();
  });

  // panel-variants.html C: summary card, changed files, actions bar; the
  // panel gets the splitter's width and the sandbox's live metrics.
  it("renders_the_sandbox_panel", async () => {
    const el = await mount(snap(1, { panes: [pane(1, { branch: "nanosb/a3f9c1", project: "/p/nanosandbox" })] }));
    el.runtime = RELAY_RUNTIME;
    el.metrics = { "sb-1": { name: "sb-1", cpu_pct: 38, cpus: 2, host_mem_bytes: 0, mem_bytes: 1, mem_total_bytes: 4, disk_bytes: 0 } };
    await el.updateComplete;
    const drawer = sub<HTMLElement & { updateComplete: Promise<boolean>; width: number; metrics: unknown }>(el, "nsb-ws-drawer");
    await vi.waitFor(() => expect(drawer.shadowRoot?.querySelector(".st.M")?.textContent).toBe("M"));
    expect(drawer.width).toBe(340);
    expect(drawer.metrics).toMatchObject({ name: "sb-1", cpu_pct: 38 });
    expect(drawer.shadowRoot?.querySelector(".summary .name")?.textContent).toBe("claude");
    const refresh = drawer.shadowRoot?.querySelector<HTMLElement & { label: string }>('section.files nsb-icon-button[slot="actions"]');
    expect([refresh?.label, refresh?.querySelector("svg.i") !== null]).toEqual(["Refresh changes", true]);
    const buttons = [...(drawer.shadowRoot?.querySelectorAll<HTMLElement & { disabled: boolean }>(".bar nsb-button") ?? [])];
    expect(buttons.map((b) => [b.textContent?.trim(), b.disabled])).toEqual([
      ["Diff", false],
      ["Upload", false],
      ["Env", false]
    ]);
    expect(buttons[1]?.title).toBe(`Upload host files into sb-1:${WORKSPACE_UPLOAD_DEST}`);
    // The Rust command is the source of the folder; this copy must match it.
    expect(wsUploadRs).toContain(`pub const UPLOAD_DIR: &str = "${WORKSPACE_UPLOAD_DEST}";`);
    el.remove();
  });

  // Shell focuses the pane's terminal; Kill asks the Workspace's confirm.
  it("panel_kill_goes_through_the_workspace", async () => {
    const el = await mount(snap(2, { focused: 2 }));
    const drawer = sub<HTMLElement & { updateComplete: Promise<boolean>; onMenu(v: string): Promise<void> }>(el, "nsb-ws-drawer");
    await drawer.updateComplete;
    await drawer.onMenu("kill");
    await el.updateComplete;
    expect(text(el)).toContain("Kill claude?");
    el.remove();
  });

  // The panel asks the shell for its sandbox's metrics (none while it is closed).
  it("reports_the_panel_sandbox_for_its_metrics", async () => {
    const seen: (string | null)[] = [];
    const el = document.createElement("nsb-workspace") as InstanceType<typeof NsbWorkspace>;
    el.addEventListener("nsb-panel-sandbox", (e) => seen.push((e as CustomEvent<string | null>).detail));
    document.body.append(el);
    await vi.waitFor(() => expect(ipc.onWorkspace).not.toBeNull());
    await new Promise((r) => setTimeout(r, 0));
    ipc.onWorkspace?.(snap(2, { focused: 2 }));
    await el.updateComplete;
    el.drawer = false;
    await el.updateComplete;
    expect(seen).toEqual([null, "sb-2", null]);
    el.remove();
  });

  // A helper without fs_write_relay (0.3.0) hangs every upload: disabled.
  it("upload_is_disabled_without_the_relay_capability", async () => {
    ipc.uploads = [];
    const el = await mount(snap(1, { panes: [pane(1)] }));
    el.runtime = bootstrapFixture({ capabilities: ["lifecycle", "fs"] }).runtime;
    await el.updateComplete;
    const drawer = sub<HTMLElement & { updateComplete: Promise<boolean> }>(el, "nsb-ws-drawer");
    await drawer.updateComplete;
    const upload = [...(drawer.shadowRoot?.querySelectorAll<HTMLElement & { disabled: boolean }>(".bar nsb-button") ?? [])][1];
    expect(upload?.textContent?.trim()).toBe("Upload");
    expect(upload?.disabled).toBe(true);
    expect(upload?.title).toContain("update Nanosandbox");
    await (drawer as unknown as { uploadPaths(p: string[]): Promise<void> }).uploadPaths(["/Users/me/a"]);
    expect(ipc.uploads).toEqual([]);
    el.remove();
  });

  // Upload… uses the Files tab's upload (fs_upload: same plan, limits and
  // symlink rules) into the focused pane's sandbox, with progress.
  it("uploads_into_the_focused_panes_sandbox_with_progress", async () => {
    ipc.uploads = [];
    const el = await mount(snap(2, { focused: 2 }));
    el.runtime = RELAY_RUNTIME;
    await el.updateComplete;
    const drawer = sub<HTMLElement & { updateComplete: Promise<boolean> }>(el, "nsb-ws-drawer");
    await vi.waitFor(() => expect(ipc.onUpload).not.toBeNull());
    dialog.picked = ["/Users/me/notes.md", "/Users/me/data"];
    const upload = () => [...(drawer.shadowRoot?.querySelectorAll<HTMLElement & { disabled: boolean }>(".bar nsb-button") ?? [])][1];
    upload()?.click();
    await vi.waitFor(() => expect(ipc.uploads).toEqual([["sb-2", ["/Users/me/notes.md", "/Users/me/data"]]]));
    await drawer.updateComplete;
    expect(upload()?.disabled).toBe(true);
    const progress = { upload_id: 7, sandbox: "sb-2", file: "/home/developer/.uploads/notes.md", sent: 50, total: 200, done: false, error: null, skipped: [] };
    ipc.onUpload?.({ ...progress, upload_id: 3 }); // another upload (the Files tab's): ignored
    ipc.onUpload?.(progress);
    await drawer.updateComplete;
    expect(drawer.shadowRoot?.querySelector('.upload [role="status"]')?.textContent?.replace(/\s+/g, " ")).toContain("Uploading notes.md 25%");
    ipc.onUpload?.({ ...progress, sent: 200, done: true, skipped: ["/Users/me/data/link (symlink)"] });
    await el.updateComplete;
    expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "Uploaded 200 B into sb-2:/home/developer/.uploads", detail: "Skipped 1: /Users/me/data/link (symlink)." });
    await drawer.updateComplete;
    expect(upload()?.disabled).toBe(false);
    // The uploads folder could not be created: the reason is shown, nothing runs.
    ipc.uploadError = { code: "Internal", message: "cannot create /home/developer/.uploads: permission denied" };
    upload()?.click();
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Upload to sb-2 failed" }));
    expect(noticeStore.items[0].detail).toBe("Permission denied. Check that Nanosandbox may use this file or folder.");
    expect(noticeStore.items[0].raw).toContain("cannot create /home/developer/.uploads: permission denied");
    // A refused plan (e.g. a file over 100 MB) is shown, nothing runs.
    ipc.uploadError = { code: "Conflict", message: "big.iso is 120 MB; the limit is 100 MB" };
    upload()?.click();
    await vi.waitFor(() => expect(noticeStore.items[0]?.detail).toBe("big.iso is 120 MB; the limit is 100 MB."));
    expect(noticeStore.items[0].title).toBe("Upload to sb-2 failed");
    ipc.uploadError = null;
    dialog.picked = null;
    el.remove();
  });

  it("filters_the_grid_by_the_selected_project", async () => {
    const s = snap(4, {
      panes: [
        pane(1, { project: "/p/app" }),
        pane(2, { project: "/p/other" }),
        pane(3, { project: "/p/app/" }),
        pane(4, { project: null })
      ],
      focused: 2
    });
    const v = projectView(s, "/p/app");
    expect(v.panes.map((p) => p.id)).toEqual([1, 3]);
    expect([v.focused, v.rows, v.cols]).toEqual([null, 1, 2]);
    expect(projectView(s, null)).toBe(s);
    expect(projectView({ ...s, zoomed: 2, hidden: [3] }, "/p/app")).toMatchObject({ zoomed: null, hidden: [3], rows: 1, cols: 1 });
    expect([1, 2, 3, 5, 7, 10].map((n) => gridDims(n))).toEqual([
      { rows: 1, cols: 1 },
      { rows: 1, cols: 2 },
      { rows: 2, cols: 2 },
      { rows: 2, cols: 3 },
      { rows: 3, cols: 3 },
      { rows: 3, cols: 4 }
    ]);

    const el = await mount(s);
    el.project = "/p/app";
    await el.updateComplete;
    // Every pane stays mounted; only the project's are placed.
    expect(panes(el).map((p) => p.hasAttribute("hidden"))).toEqual([false, true, false, true]);
    const bar = sub<HTMLElement & { updateComplete: Promise<boolean> }>(el, "nsb-ws-bar");
    await bar.updateComplete;
    expect(deep(bar.shadowRoot).replace(/\s+/g, " ")).toContain("Tabs Grid Show hidden (0)");
    // ⌘2 focuses the project's second pane.
    ipc.calls = [];
    key({ key: "2", metaKey: true });
    await vi.waitFor(() => expect(ipc.calls).toEqual(["paneFocus(3)"]));
    el.project = "/p/none";
    await el.updateComplete;
    expect(text(el)).toContain("No panes in none. Choose All projects in the title bar to see all 4.");
    el.project = null;
    await el.updateComplete;
    expect(panes(el).every((p) => !p.hasAttribute("hidden"))).toBe(true);
    el.remove();
  });

  it("words_each_teardown_as_a_bell_card", () => {
    expect(killedNotice("goose-e612fa68", { teardown: { kind: "NoClone" }, message: "" })).toMatchObject({
      tone: "success",
      title: "Killed",
      subject: "goose-e612fa68",
      detail: "No project clone on record, so teardown was skipped. `nanosb cleanup` reclaims leftover clones."
    });
    expect(killedNotice("codex-1", { teardown: { kind: "Done", clone: "/c", notes: ["HEAD saved under refs/nanosb/x-moved-1"] }, message: "" })).toMatchObject({
      tone: "success",
      title: "Killed",
      subject: "codex-1",
      detail: "Work committed and fetched back to the project; clone removed. HEAD saved under refs/nanosb/x-moved-1."
    });
    // A fork works in the clone: it is not saved yet, and the user is told what saves it.
    expect(killedNotice("codex-1", { teardown: { kind: "Shared", clone: "/c/a1", with: "codex-1-fork", why: "Its project clone /c/a1 stays, because the sandbox 'codex-1-fork' works in it too." }, message: "" })).toMatchObject({
      tone: "success",
      title: "Killed, its clone stays",
      subject: "codex-1",
      detail: "Its project clone /c/a1 stays, because the sandbox 'codex-1-fork' works in it too."
    });
    // Many: the first three, and all of them under the details.
    const notes = Array.from({ length: 40 }, (_, n) => `its branch b${n} was saved as refs/nanosb/x-moved-${n + 1}`);
    const many = killedNotice("codex-1", { teardown: { kind: "Done", clone: "/c", notes }, message: "" });
    expect(many.detail).toContain("x-moved-3.");
    expect(many.detail).not.toContain("x-moved-4.");
    expect(many.detail).toContain("And 37 more");
    expect(many.raw?.split("\n")).toHaveLength(40);
    expect(killedNotice("codex-1", { teardown: { kind: "Failed", error: "git fetch failed" }, message: "" })).toMatchObject({
      tone: "error",
      title: "Killed, but the project teardown failed",
      subject: "codex-1",
      detail: "The clone was left in place.",
      raw: "git fetch failed"
    });
  });

  // ws-bar-variants.html as chosen: Tabs | Grid and Show hidden (n) on the
  // left, the sandbox panel toggle on the right; no Zoom, count or Layout menu.
  it("renders_the_sketch_toolbar", async () => {
    const el = await mount(snap(5, { hidden: [5] }));
    const bar = sub<HTMLElement & { updateComplete: Promise<boolean> }>(el, "nsb-ws-bar");
    const root = bar.shadowRoot;
    expect(deep(root).replace(/\s+/g, " ").trim()).toBe("Tabs Grid Show hidden (1)");
    const tabs = [...(root?.querySelectorAll<HTMLButtonElement>(".seg .tab") ?? [])];
    expect(tabs.map((b) => [b.textContent?.trim(), b.getAttribute("aria-pressed"), b.querySelector("svg.i") !== null])).toEqual([
      ["Tabs", "false", true],
      ["Grid", "true", true]
    ]);
    expect(root?.querySelector('button[aria-haspopup="menu"]')?.textContent?.trim()).toBe("Show hidden (1)");
    expect(root?.querySelector("button.hidden svg.i")).not.toBeNull();
    // Show hidden opens the list of hidden panes; picking one shows it.
    root?.querySelector<HTMLButtonElement>("button.hidden")?.click();
    await bar.updateComplete;
    const hidden = [...(root?.querySelectorAll<HTMLButtonElement>(".menu button") ?? [])];
    expect(hidden.map((b) => b.textContent?.replace(/\s+/g, " ").trim())).toEqual(["claude · sb-5"]);
    ipc.calls = [];
    hidden[0]?.click();
    await vi.waitFor(() => expect(ipc.calls).toEqual(["paneFocus(5)"]));
    // The right-hand icon shows or hides the sandbox panel (same as /mcp).
    const panel = root?.querySelector<HTMLButtonElement>(".r button.drawer");
    expect([panel?.getAttribute("aria-label"), panel?.getAttribute("aria-pressed"), panel?.title]).toEqual(["Sandbox panel", "true", "Hide the sandbox panel (/mcp)"]);
    panel?.click();
    await el.updateComplete;
    expect(el.drawer).toBe(false);
    expect(el.shadowRoot?.querySelector("nsb-ws-drawer")).toBeNull();
    await bar.updateComplete;
    expect([panel?.getAttribute("aria-pressed"), panel?.title]).toEqual(["false", "Show the sandbox panel (/mcp)"]);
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
      runtime_exe: null,
      app_version: "0.3.0",
      outdated: false
    };
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-ws-bar")).toBeNull();
    expect(el.shadowRoot?.querySelector(".input")).toBeNull();
    const first = sub<HTMLElement & { updateComplete: Promise<boolean>; recent: unknown[] }>(el, "nsb-first-run");
    await first.updateComplete;
    const root = first.shadowRoot;
    expect(root?.querySelector("h3")?.textContent).toBe("No sandbox running");
    // The Nanosandbox logo replaces the sketch's ◇ mark.
    const logo = root?.querySelector<HTMLImageElement>("img.logo");
    expect(logo?.getAttribute("src")).toMatch(/logo\.svg$|^data:image\/svg\+xml/);
    expect(logo?.alt).toBe("Nanosandbox");
    expect(root?.querySelector(".mark")).toBeNull();
    const ctas = [...(root?.querySelectorAll<HTMLButtonElement>(".cta .btn") ?? [])];
    expect(ctas.map((b) => [b.textContent, b.disabled])).toEqual([
      [`New sandbox ${shortcut("N")}`, false],
      [`Browse sandboxes ${shortcut("2")}`, false]
    ]);
    // New sandbox (and a recent project, below) open the sheet via the shell.
    const sheets: unknown[] = [];
    el.addEventListener("nsb-new-agent", (e) => sheets.push((e as CustomEvent<unknown>).detail));
    ctas[0]?.click();
    expect(sheets).toEqual([{}]);
    // No recent.json yet: the list is hidden.
    expect(root?.textContent).not.toContain("Recent projects");
    // No runtime details or palette hint (they live in Settings → Runtime & storage).
    expect(root?.querySelector(".checks")).toBeNull();
    expect(root?.querySelector(".hint")).toBeNull();
    expect(root?.textContent).not.toContain("nanosb-runtime");
    expect(root?.textContent).not.toContain("command palette");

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

  it("clamps_the_panel_width_to_its_range_and_half_the_workspace", () => {
    expect(DRAWER_WIDTH).toEqual({ default: 340, min: 260, max: 560 });
    expect(drawerBounds(0)).toEqual({ min: 260, max: 560 });
    expect(drawerBounds(1400)).toEqual({ min: 260, max: 560 });
    expect(drawerBounds(900)).toEqual({ min: 260, max: 450 });
    // Narrower than 2 × 260: half the Workspace wins over the minimum.
    expect(drawerBounds(400)).toEqual({ min: 200, max: 200 });
    expect(clampDrawer(100, 1400)).toBe(260);
    expect(clampDrawer(9000, 1400)).toBe(560);
    expect(clampDrawer(500, 900)).toBe(450);
    expect(clampDrawer(333.6, 1400)).toBe(334);
  });

  it("lays_out_the_panes_only_once_the_saved_width_is_read", async () => {
    let release: (w: number) => void = () => {};
    const pending = new Promise<number>((r) => (release = r));
    ipc.drawerWidthGet = () => pending;
    const el = await mount(snap(2));
    await el.updateComplete;
    // No first paint at the default 340: nothing is laid out yet.
    expect(el.shadowRoot?.querySelector(".ws")).toBeNull();
    release(480);
    await vi.waitFor(() => expect(el.drawerReady).toBe(true));
    await el.updateComplete;
    expect(sub<HTMLElement>(el, ".ws").style.getPropertyValue("--drawer-w")).toBe("480px");
    ipc.drawerWidthGet = null;
    el.remove();
  });

  it("lays_out_at_the_default_when_the_saved_width_is_slow_then_applies_it", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let release: (w: number) => void = () => {};
    ipc.drawerWidthGet = () => new Promise<number>((r) => (release = r));
    const el = await mount(snap(2));
    expect(el.shadowRoot?.querySelector(".ws")).toBeNull();
    await vi.advanceTimersByTimeAsync(DRAWER_WAIT_MS);
    await el.updateComplete;
    // Never blank for long: the default width after the wait.
    expect(sub<HTMLElement>(el, ".ws").style.getPropertyValue("--drawer-w")).toBe("340px");
    release(480);
    await vi.waitFor(() => expect(el.drawerWidth).toBe(480));
    await el.updateComplete;
    expect(sub<HTMLElement>(el, ".ws").style.getPropertyValue("--drawer-w")).toBe("480px");
    vi.useRealTimers();
    ipc.drawerWidthGet = null;
    el.remove();
  });

  it("lays_out_the_panes_at_the_default_when_the_width_cannot_be_read", async () => {
    ipc.drawerWidthGet = () => Promise.reject({ code: "internal", message: "gone" });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const el = await mount(snap(2));
    await vi.waitFor(() => expect(el.drawerReady).toBe(true));
    await el.updateComplete;
    expect(sub<HTMLElement>(el, ".ws").style.getPropertyValue("--drawer-w")).toBe("340px");
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
    ipc.drawerWidthGet = null;
    el.remove();
  });

  it("resizes_the_panel_with_the_splitter_and_saves_on_change_only", async () => {
    ipc.drawerWidth = 420;
    ipc.calls.length = 0;
    const el = await mount(snap(2));
    await vi.waitFor(() => expect(el.drawerWidth).toBe(420));
    await el.updateComplete;
    const ws = sub<HTMLElement>(el, ".ws");
    const split = sub<HTMLElement & { value: number; min: number; max: number; reverse: boolean }>(el, "nsb-splitter");
    // Splitter between the panes and the panel, right of the panes, reversed.
    expect(ws.children[1]).toBe(split);
    expect(ws.children[2]?.tagName.toLowerCase()).toBe("nsb-ws-drawer");
    expect(split.reverse).toBe(true);
    expect(split.value).toBe(420);
    expect(split.min).toBe(260);
    expect(ws.style.getPropertyValue("--drawer-w")).toBe("420px");

    // input (during a drag): the layout follows, nothing is saved.
    split.dispatchEvent(new CustomEvent("input", { detail: { value: 500 } }));
    await el.updateComplete;
    expect(ws.style.getPropertyValue("--drawer-w")).toBe("500px");
    expect(ipc.calls.filter((c) => c.startsWith("drawerWidthSet"))).toEqual([]);

    // change (drag end / key): saved once.
    split.dispatchEvent(new CustomEvent("change", { detail: { value: 510 } }));
    await el.updateComplete;
    expect(ws.style.getPropertyValue("--drawer-w")).toBe("510px");
    expect(ipc.calls.filter((c) => c.startsWith("drawerWidthSet"))).toEqual(["drawerWidthSet(510)"]);

    // double-click: back to the default, saved.
    split.dispatchEvent(new CustomEvent("reset"));
    await el.updateComplete;
    expect(ws.style.getPropertyValue("--drawer-w")).toBe("340px");
    expect(ipc.calls.filter((c) => c.startsWith("drawerWidthSet"))).toEqual(["drawerWidthSet(510)", "drawerWidthSet(340)"]);

    // A saved width wider than half the Workspace shows clamped (the choice is kept).
    el.wsWidth = 800;
    el.drawerWidth = 560;
    await el.updateComplete;
    expect(split.max).toBe(400);
    expect(ws.style.getPropertyValue("--drawer-w")).toBe("400px");
    expect(el.drawerWidth).toBe(560);

    // On that narrow Workspace, End (or a drag to the end) reaches the half
    // limit: the wider saved width is kept, only the display is clamped.
    ipc.calls.length = 0;
    split.dispatchEvent(new CustomEvent("change", { detail: { value: 400 } }));
    await el.updateComplete;
    expect(el.drawerWidth).toBe(560);
    expect(ws.style.getPropertyValue("--drawer-w")).toBe("400px");
    expect(ipc.calls.filter((c) => c.startsWith("drawerWidthSet"))).toEqual(["drawerWidthSet(560)"]);
    // Below the limit the new width is saved as is.
    split.dispatchEvent(new CustomEvent("change", { detail: { value: 300 } }));
    await el.updateComplete;
    expect(el.drawerWidth).toBe(300);
    // Reaching the limit from a narrower saved width saves the limit.
    split.dispatchEvent(new CustomEvent("change", { detail: { value: 400 } }));
    await el.updateComplete;
    expect(el.drawerWidth).toBe(400);
    expect(ipc.calls.filter((c) => c.startsWith("drawerWidthSet"))).toEqual([
      "drawerWidthSet(560)",
      "drawerWidthSet(300)",
      "drawerWidthSet(400)"
    ]);
    // Widening the window shows the saved width again.
    el.drawerWidth = 480;
    el.wsWidth = 1400;
    await el.updateComplete;
    expect(ws.style.getPropertyValue("--drawer-w")).toBe("480px");

    // Hiding the drawer removes the splitter too.
    el.drawer = false;
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-splitter")).toBeNull();
    ipc.drawerWidth = 340;
    el.remove();
  });
});
