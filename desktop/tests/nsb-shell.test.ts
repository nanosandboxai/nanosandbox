import { beforeEach, describe, expect, it, vi } from "vitest";
import { bootstrapFixture, setPlatform } from "./fixtures";
import { takeManualRestart } from "../src/runtime-actions";
import type { ApiError } from "../src/ipc/bindings/ApiError";
import type { ProjectEntry } from "../src/ipc/bindings/ProjectEntry";
import type { AppBootstrap } from "../src/ipc/bindings/AppBootstrap";

const boot = vi.hoisted(() => ({
  next: null as AppBootstrap | null,
  error: { code: "RuntimeUnavailable", message: "no helper on helper.sock" } as ApiError,
  listError: null as ApiError | null,
  visibilityError: null as ApiError | null,
  attached: [] as unknown[],
  onWorkspace: null as ((s: unknown) => void) | null,
  project: null as { path: string; name: string; branch: string | null } | null,
  selected: [] as (string | null)[],
  dialog: null as string | null,
  runtimeCalls: [] as string[],
  sandboxes: [] as unknown[],
  /** `runtime_info` for the confirms; null: it fails (the shell falls back to its list). */
  info: null as Record<string, unknown> | null,
  /** `runtime_info`'s `fresh` argument, per call. */
  infoFresh: [] as boolean[],
  /** The known projects. */
  projects: [] as ProjectEntry[],
  onRuntimeState: null as ((s: unknown) => void) | null,
  /** `runtime_files`: the missing runtime files (none by default). */
  files: { problems: [], fix: "", can_repair: false } as Record<string, unknown>
}));

/** A project that is one folder. */
const known = (path: string, last_used_ms: number): ProjectEntry => ({ id: path, name: path.split("/").pop() ?? path, folders: [{ path, exists: true, git: true, address: null, branch: "main" }], repositories: [], last_used_ms });

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: async () => boot.dialog }));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    appBootstrap: async () => {
      if (!boot.next) throw boot.error;
      return boot.next;
    },
    onRuntime: async () => () => {},
    onRuntimeState: async (cb: (s: unknown) => void) => {
      boot.onRuntimeState = cb;
      return () => {};
    },
    runtimeState: async () => ({ kind: "Running" }),
    runtimeRestart: async () => {
      boot.runtimeCalls.push("restart");
      return bootstrapFixture().runtime;
    },
    runtimeRepair: async () => {
      boot.runtimeCalls.push("repair");
      return bootstrapFixture().runtime;
    },
    runtimeLogOpen: async () => {
      boot.runtimeCalls.push("log");
    },
    runtimeFiles: async () => boot.files,
    runtimeInfo: async (fresh?: boolean) => {
      boot.infoFresh.push(fresh ?? false);
      if (!boot.info) throw { code: "RuntimeUnavailable", message: "no info" };
      return boot.info;
    },
    sandboxesList: async () => {
      if (boot.listError) throw boot.listError;
      return { revision: 1, rows: boot.sandboxes };
    },
    viewVisibility: async () => {
      if (boot.visibilityError) throw boot.visibilityError;
    },
    onWorkspace: async (cb: (s: unknown) => void) => {
      boot.onWorkspace = cb;
      return () => {};
    },
    workspaceSnapshot: async () => ({ panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0, layout: "tabs" }),
    paneAttach: async (req: unknown) => {
      boot.attached.push(req);
      return 1;
    },
    paneChangedFiles: async () => [],
    agentsCatalog: async () => [],
    agentAddCommand: async () => "/add claude",
    projectStatus: async () => "git, clean",
    envKeys: async () => [],
    paletteComplete: async () => [],
    projectCurrent: async () => boot.project,
    projectsList: async () => boot.projects,
    projectAdd: async (path: string) => (boot.projects = [known(path, 1), ...boot.projects]),
    projectForget: async (path: string) => (boot.projects = boot.projects.filter((p) => p.id !== path)),
    projectSelect: async (path: string | null) => {
      boot.selected.push(path);
      if (path === "/gone") throw { code: "NotFound", message: "no such directory: /gone" };
      return path === null ? null : { path, name: path.split("/").pop() ?? path, branch: path.endsWith("nogit") ? null : "main" };
    },
    secretsOverview: async () => ({ sandboxes: [], rows: [], failed: [] }),
    settingsSnapshot: async () => {
      throw { code: "RuntimeUnavailable", message: "not in the app" };
    }
  };
});

// The terminal pane has its own tests (nsb-terminal.test.ts); here it is a
// placeholder (counting disconnects) so the shell's Workspace wiring can be
// checked without xterm.
const panes = vi.hoisted(() => ({ disconnects: 0 }));
vi.mock("../src/components/nsb-pane", () => {
  class FakePane extends HTMLElement {
    pane: unknown = null;
    disconnectedCallback() {
      panes.disconnects++;
    }
  }
  customElements.define("nsb-pane", FakePane);
  return { NsbPane: FakePane };
});

const { GO_TO_VIEWS, NsbShell, projectName } = await import("../src/components/nsb-shell");
const { typingTarget } = await import("../src/keymap");
const { noticeStore } = await import("../src/notices");
const { openSettings } = await import("../src/errors");

async function mount(): Promise<InstanceType<typeof NsbShell>> {
  const el = document.createElement("nsb-shell") as InstanceType<typeof NsbShell>;
  document.body.append(el);
  await el.load();
  await el.updateComplete;
  return el;
}

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

function titlebar(el: InstanceType<typeof NsbShell>): Lit {
  const t = el.shadowRoot?.querySelector<Lit>("nsb-titlebar");
  if (!t) throw new Error("no title bar");
  return t;
}

/** The Workspace's title line (New sandbox, the project button). */
function wsBar(el: InstanceType<typeof NsbShell>): Lit {
  const t = el.shadowRoot?.querySelector("nsb-workspace")?.shadowRoot?.querySelector<Lit>("nsb-ws-bar");
  if (!t) throw new Error("no Workspace title line");
  return t;
}

/** The project button's shadow root, once it shows the latest project. */
async function projectSwitch(el: InstanceType<typeof NsbShell>): Promise<ShadowRoot | null | undefined> {
  await el.updateComplete;
  await el.shadowRoot?.querySelector("nsb-workspace")?.updateComplete;
  await wsBar(el).updateComplete;
  const sw = wsBar(el).shadowRoot?.querySelector<Lit>("nsb-project-switch");
  await sw?.updateComplete;
  return sw?.shadowRoot;
}

function text(el: HTMLElement): string {
  return (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
}

describe("nsb-shell", () => {
  beforeEach(() => {
    setPlatform("mac");
    // Forget an earlier test's manual Restart / Repair (its toast window).
    takeManualRestart(Number.NEGATIVE_INFINITY);
    boot.projects = [known("/Users/me/code/app", Date.now() - 2 * 3_600_000)];
    // A runtime that answers: no sandbox, no other client.
    boot.info = { running_sandboxes: 0, other_clients: 0, runtime_dir: null, runtime_dir_version: null };
  });

  it("shows_incompatible_banner", async () => {
    boot.next = bootstrapFixture({ runtime_version: "2.1.4", protocol_version: "2.1.0", compatible: false });
    const el = await mount();
    expect(text(el)).toContain(
      "Runtime 2.1 is incompatible with this app (needs protocol 1.x). Update Nanosandbox."
    );
    el.remove();
  });

  it("shows_outdated_banner_for_an_older_runtime", async () => {
    boot.next = bootstrapFixture({ runtime_version: "0.3.0", app_version: "0.3.1", outdated: true });
    const el = await mount();
    expect(text(el)).toContain("An older runtime (v0.3.0) is running. Restart it to use v0.3.1 — running sandboxes keep running.");
    // Decision R2: the banner offers Restart runtime (asks while sandboxes run).
    boot.runtimeCalls = [];
    const restart = el.shadowRoot?.querySelector<HTMLElement>(".banner.warn nsb-button");
    expect(restart?.textContent?.trim()).toBe("Restart runtime");
    restart?.click();
    await vi.waitFor(() => expect(boot.runtimeCalls).toEqual(["restart"]));
    el.remove();
    boot.next = bootstrapFixture();
    const current = await mount();
    expect(text(current)).not.toContain("An older runtime");
    current.remove();
  });

  it("shows_incompatible_banner_when_helper_refuses_hello", async () => {
    boot.next = null;
    boot.error = { code: "RuntimeIncompatible", message: "refused" };
    const el = await mount();
    expect(text(el)).toContain("The running runtime is incompatible with this app (needs protocol 1.x).");
    el.remove();
  });

  it("shows_unavailable_banner_with_restart_and_repair", async () => {
    boot.next = null;
    boot.runtimeCalls = [];
    boot.error = { code: "RuntimeUnavailable", message: "no helper on helper.sock" };
    const el = await mount();
    expect(text(el)).toContain("Runtime unavailable: no helper on helper.sock");
    const buttons = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".banner nsb-button") ?? [])];
    expect(buttons.map((b) => b.textContent?.trim())).toEqual(["Restart runtime", "Repair installation", "Open helper log"]);
    expect(text(el)).not.toContain("Retry");
    boot.next = bootstrapFixture();
    buttons[0].click();
    await vi.waitFor(() => expect(el.error).toBeNull());
    expect(boot.runtimeCalls).toEqual(["restart"]);
    await el.updateComplete;
    expect(text(el)).not.toContain("Runtime unavailable");
    el.remove();
  });

  it("unavailable_banner_shows_a_summary_and_details_and_keeps_its_actions", async () => {
    const { splitMessage, SUMMARY_MAX } = await import("../src/components/shell-banner");
    const message =
      "NANOSB_HOME path is too long for a Unix socket (188 bytes, limit 104). Use a shorter NANOSB_HOME.\nSocket: /private/tmp/a/very/long/home/helper.sock";
    boot.next = null;
    boot.error = { code: "RuntimeUnavailable", message };
    const el = await mount();
    const banner = el.shadowRoot?.querySelector<HTMLElement>(".banner");
    expect(banner?.querySelector(".msg")?.textContent?.replace(/\s+/g, " ").trim()).toBe(
      "Runtime unavailable: NANOSB_HOME path is too long for a Unix socket (188 bytes, limit 104). Use a shorter NANOSB_HOME."
    );
    const details = banner?.querySelector("details");
    expect(details?.open).toBe(false);
    expect(details?.querySelector("summary")?.textContent?.trim()).toBe("Details");
    expect(details?.querySelector("pre")?.textContent).toBe(message);
    expect(banner?.querySelector(".msg")?.textContent).not.toContain("helper.sock");
    boot.next = bootstrapFixture();
    banner?.querySelector<HTMLElement>("nsb-button")?.click();
    await vi.waitFor(() => expect(el.error).toBeNull());
    el.remove();
    // One-line messages have no disclosure; long single lines are cut and keep the whole under Details.
    expect(splitMessage("no helper on helper.sock")).toEqual({ summary: "no helper on helper.sock", details: null });
    const long = `started ${"/x".repeat(120)} but it did not answer`;
    const cut = splitMessage(long);
    expect([cut.summary.length, cut.summary.endsWith("…"), cut.details]).toEqual([SUMMARY_MAX, true, long]);
  });

  it("a_starting_runtime_shows_no_error_banner_and_says_so_in_the_status_bar", async () => {
    boot.next = null;
    boot.error = { code: "RuntimeUnavailable", message: "the runtime is starting — try again in a moment" };
    const el = await mount();
    el.applyRuntimeState({ kind: "Starting" });
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".banner")).toBeNull();
    const bar = el.shadowRoot?.querySelector<Lit>("nsb-statusbar");
    await bar?.updateComplete;
    expect(text(bar as HTMLElement)).toContain("Starting");
    expect(bar?.shadowRoot?.querySelector(".rt .dot")?.className).toBe("dot i");
    // Running: the app loads by itself.
    boot.next = bootstrapFixture();
    el.applyRuntimeState({ kind: "Running" });
    await vi.waitFor(() => expect(el.bootstrap).not.toBeNull());
    el.remove();
  });

  it("missing_runtime_files_show_a_banner_with_the_fix_while_the_runtime_runs", async () => {
    const reason = "The runtime files are incomplete: exec-agent is missing from /h/.nanosandbox-dev/guest-bin.";
    const copy = "Copy it from an installed runtime (~/.nanosandbox) or run scripts/install.sh.";
    boot.files = { problems: [{ file: "exec-agent", reason, interactive_only: true, warning: false }], fix: copy, can_repair: false };
    boot.next = bootstrapFixture();
    boot.runtimeCalls = [];
    try {
      const el = await mount();
      el.applyRuntimeState({ kind: "Running" });
      await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".banner")).not.toBeNull());
      const banner = el.shadowRoot?.querySelector<HTMLElement>(".banner");
      expect(banner?.querySelector(".msg")?.textContent?.replace(/\s+/g, " ").trim()).toBe(`Sandboxes cannot start: ${reason}`);
      expect(banner?.querySelector("pre")?.textContent).toContain(copy);
      // A dev build (no bundle): the action opens Settings → Runtime & storage.
      const buttons = [...(banner?.querySelectorAll<HTMLElement>("nsb-button") ?? [])];
      expect(buttons.map((b) => b.textContent?.trim())).toEqual(["Open runtime settings"]);
      // The runtime itself is fine: no "Runtime needs attention" or "Runtime unavailable".
      expect(text(el)).not.toMatch(/needs attention|unavailable|could not be reached/);
      // With a bundle: Repair installation, through the confirm.
      boot.files = { ...boot.files, fix: "Repair the installation (Settings → Runtime & storage).", can_repair: true };
      await el.loadRuntimeFiles();
      await el.updateComplete;
      const repair = el.shadowRoot?.querySelector<HTMLElement>(".banner nsb-button");
      expect(repair?.textContent?.trim()).toBe("Repair installation");
      repair?.click();
      const dialog = el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
      await vi.waitFor(() => expect(dialog?.open).toBe(true));
      // Fixed: a repair checks again and the banner goes.
      boot.files = { problems: [], fix: "", can_repair: true };
      dialog?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
      await vi.waitFor(() => expect(boot.runtimeCalls).toEqual(["repair"]));
      await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".banner")).toBeNull());
      el.remove();
    } finally {
      boot.files = { problems: [], fix: "", can_repair: false };
    }
  });

  it("a_missing_gvproxy_is_a_warning_banner_not_a_block", async () => {
    const reason = "gvproxy is missing from /h/bin — sandboxes use simpler networking and may clash on ports.";
    boot.files = { problems: [{ file: "gvproxy", reason, interactive_only: false, warning: true }], fix: "Repair the installation (Settings → Runtime & storage).", can_repair: true };
    boot.next = bootstrapFixture();
    try {
      const el = await mount();
      await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".banner")).not.toBeNull());
      const banner = el.shadowRoot?.querySelector<HTMLElement>(".banner");
      expect(banner?.classList.contains("warn")).toBe(true);
      expect(banner?.querySelector(".msg")?.textContent?.trim()).toBe(reason);
      expect(text(el)).not.toContain("Sandboxes cannot start");
      el.remove();
    } finally {
      boot.files = { problems: [], fix: "", can_repair: false };
    }
  });

  it("a_notifications_repair_installation_runs_the_banners_confirm", async () => {
    boot.next = bootstrapFixture();
    boot.runtimeCalls = [];
    const el = await mount();
    const { requestRepair } = await import("../src/errors");
    requestRepair();
    const dialog = el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    await vi.waitFor(() => expect(dialog?.open).toBe(true));
    expect(dialog?.getAttribute("heading")).toBe("Repair the installation?");
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    el.remove();
  });

  it("needs_attention_shows_the_reason_the_log_line_and_both_actions", async () => {
    boot.next = bootstrapFixture();
    boot.runtimeCalls = [];
    const el = await mount();
    el.applyRuntimeState({ kind: "Restarting", attempt: 1 });
    el.applyRuntimeState({ kind: "NeedsAttention", reason: "Runtime helper exited: bind failed.", log_line: "Error: bind failed (EADDRINUSE)" });
    await el.updateComplete;
    const banner = el.shadowRoot?.querySelector<HTMLElement>(".banner");
    expect(banner?.querySelector(".msg")?.textContent?.replace(/\s+/g, " ").trim()).toBe("Runtime needs attention: Runtime helper exited: bind failed.");
    expect(banner?.querySelector("pre")?.textContent).toContain("Helper log: Error: bind failed (EADDRINUSE)");
    const buttons = [...(banner?.querySelectorAll<HTMLElement>("nsb-button") ?? [])];
    // Repair asks first; Cancel does nothing.
    buttons[1].click();
    const dialog = el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    await vi.waitFor(() => expect(dialog?.open).toBe(true));
    expect(dialog?.getAttribute("heading")).toBe("Repair the installation?");
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    await el.updateComplete;
    expect(boot.runtimeCalls).toEqual([]);
    buttons[1].click();
    await vi.waitFor(() => expect(dialog?.open).toBe(true));
    dialog?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(boot.runtimeCalls).toEqual(["repair"]));
    // Open helper log.
    buttons[2].click();
    await vi.waitFor(() => expect(boot.runtimeCalls).toEqual(["repair", "log"]));
    el.remove();
  });

  it("restart_asks_first_only_while_sandboxes_run", async () => {
    boot.next = bootstrapFixture();
    boot.runtimeCalls = [];
    boot.sandboxes = [{ name: "web", state: "running" }];
    // runtime_info fails: the shell's own list counts the sandboxes, and
    // the other clients are unknown.
    boot.info = null;
    const el = await mount();
    await vi.waitFor(() => expect(el.sandboxes.length).toBe(1));
    el.applyRuntimeState({ kind: "NeedsAttention", reason: "Runtime helper exited.", log_line: null });
    await el.updateComplete;
    el.shadowRoot?.querySelector<HTMLElement>(".banner nsb-button")?.click();
    const dialog = el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    await vi.waitFor(() => expect(dialog?.open).toBe(true));
    expect(dialog?.textContent).toContain("1 sandbox is running. They keep running");
    expect(dialog?.textContent).toContain("Other tools connected to the runtime may be disconnected.");
    dialog?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(boot.runtimeCalls).toEqual(["restart"]));
    boot.sandboxes = [];
    el.remove();
  });

  it("a_double_click_on_restart_runtime_asks_once_and_restarts_once", async () => {
    boot.next = bootstrapFixture();
    boot.runtimeCalls = [];
    boot.infoFresh = [];
    boot.sandboxes = [];
    boot.info = { running_sandboxes: 1, other_clients: 0, runtime_dir: null, runtime_dir_version: null };
    const el = await mount();
    el.applyRuntimeState({ kind: "NeedsAttention", reason: "Runtime helper exited.", log_line: null });
    await el.updateComplete;
    const restart = el.shadowRoot?.querySelector<HTMLElement>(".banner nsb-button");
    restart?.click();
    restart?.click();
    const dialog = () => el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    await vi.waitFor(() => expect(dialog()?.open).toBe(true));
    expect(boot.infoFresh, "one fresh runtime_info for the confirm").toEqual([true]);
    restart?.click(); // behind the open confirm: ignored
    dialog()?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(boot.runtimeCalls).toEqual(["restart"]));
    await el.updateComplete;
    expect(boot.runtimeCalls).toEqual(["restart"]);
    expect(boot.infoFresh).toEqual([true]);
    boot.info = null;
    el.remove();
  });

  it("restart_asks_when_another_client_is_connected_and_repair_always_asks", async () => {
    boot.next = bootstrapFixture();
    boot.runtimeCalls = [];
    boot.sandboxes = [];
    boot.info = { running_sandboxes: 0, other_clients: 1, runtime_dir: null, runtime_dir_version: null };
    const el = await mount();
    el.applyRuntimeState({ kind: "NeedsAttention", reason: "Runtime helper exited.", log_line: null });
    await el.updateComplete;
    const [restart, repair] = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".banner nsb-button") ?? [])];
    const dialog = () => el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    restart.click();
    await vi.waitFor(() => expect(dialog()?.open).toBe(true));
    expect(dialog()?.textContent).toContain("Another program (CLI, TUI or SDK) is connected to the runtime. Open terminal sessions through the runtime will disconnect.");
    dialog()?.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    await vi.waitFor(() => expect(dialog()?.open).toBe(false));
    repair.click();
    await vi.waitFor(() => expect(dialog()?.open).toBe(true));
    expect(dialog()?.textContent).toContain("Copies the runtime bundled with this app into its own runtime folder again");
    dialog()?.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    expect(boot.runtimeCalls).toEqual([]);
    boot.info = null;
    el.remove();
  });

  it("a_restart_that_ends_well_says_runtime_restarted_and_reattaches_panes", async () => {
    boot.next = bootstrapFixture();
    const restarted = () => noticeStore.items.filter((n) => n.title === "Runtime restarted").length;
    const before = restarted();
    const el = await mount();
    let reattached = 0;
    const onRestarted = () => reattached++;
    window.addEventListener("nsb-runtime-restarted", onRestarted);
    el.applyRuntimeState({ kind: "Running" });
    el.applyRuntimeState({ kind: "Restarting", attempt: 1 });
    expect(restarted()).toBe(before);
    el.applyRuntimeState({ kind: "Running" });
    expect(restarted()).toBe(before + 1);
    expect(reattached).toBe(1);
    window.removeEventListener("nsb-runtime-restarted", onRestarted);
    el.remove();
  });

  it("a_manual_restart_says_so_once_not_twice", async () => {
    boot.next = bootstrapFixture();
    boot.runtimeCalls = [];
    boot.sandboxes = [];
    const restarted = () => noticeStore.items.filter((n) => n.title === "Runtime restarted").length;
    const el = await mount();
    el.applyRuntimeState({ kind: "NeedsAttention", reason: "Runtime helper exited.", log_line: null });
    await el.updateComplete;
    const before = restarted();
    el.shadowRoot?.querySelector<HTMLElement>(".banner nsb-button")?.click();
    await vi.waitFor(() => expect(boot.runtimeCalls).toEqual(["restart"]));
    await vi.waitFor(() => expect(restarted()).toBe(before + 1));
    // The state event trails the reply: no second toast.
    el.applyRuntimeState({ kind: "Restarting", attempt: 1 });
    el.applyRuntimeState({ kind: "Running" });
    expect(restarted()).toBe(before + 1);
    // A later automatic restart still says so.
    el.applyRuntimeState({ kind: "Restarting", attempt: 1 });
    el.applyRuntimeState({ kind: "Running" });
    expect(restarted()).toBe(before + 2);
    el.remove();
  });

  it("rail_starts_with_the_workspace_item_and_has_no_logo", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const root = el.shadowRoot?.querySelector("nsb-rail")?.shadowRoot;
    const kids = [...(root?.children ?? [])].filter((c) => c.tagName !== "STYLE");
    expect(kids.map((c) => c.className)).toEqual(["scroll", "foot"]);
    // The logo lives in About only (polish 4).
    expect(root?.querySelector("img, .mark, .divider")).toBeNull();
    expect([...(root?.querySelectorAll("nav button") ?? [])].slice(0, 2).map((b) => b.getAttribute("title"))).toEqual(["Search", "Overview"]);
    el.remove();
  });

  // Sketch `tpl-rail`: eight items, a spacer, Settings; coral bar on the active
  // one; the Sandboxes badge counts running sandboxes.
  it("rail_has_the_sketch_items_and_badge", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const rail = el.shadowRoot?.querySelector("nsb-rail");
    const items = [...(rail?.shadowRoot?.querySelectorAll("button") ?? [])];
    expect(items.map((b) => b.title)).toEqual(["Search", "Overview", "Workspace", "Sandboxes", "Projects", "Skills", "MCP servers", "Secrets", "Environment", "Artifacts", "Images", "Volumes", "Account and settings", "Widen menu"]);
    expect(items[2]?.className.trim()).toBe("on");
    expect(items.every((b) => b.querySelector("svg"))).toBe(true);
    expect(rail?.shadowRoot?.querySelector(".badge")).toBeNull(); // nothing running
    el.sandboxes = [
      { name: "a", image: "i", agent: null, model: null, state: "running", overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project_id: null, folders: [], project: null, branch: null, started_at_ms: null, labels: {} },
      { name: "b", image: "i", agent: null, model: null, state: "starting", overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project_id: null, folders: [], project: null, branch: null, started_at_ms: null, labels: {} }
    ];
    await el.updateComplete;
    await (rail as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    expect(items[3]?.querySelector(".badge")?.textContent).toBe("1");
    const bar = el.shadowRoot?.querySelector("nsb-statusbar");
    await (bar as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    expect(bar?.shadowRoot?.textContent).toContain("1 running · 1 starting");
    el.remove();
  });

  // Variant A of toolbar-variants.html: window dots, separator, project pill
  // (folder, name, violet ⎇ branch, chevron), search with ⌘K (opens the
  // palette), bell, split New sandbox (opens the sheet).
  it("title_bar_matches_the_sketch", async () => {
    boot.next = bootstrapFixture();
    boot.project = { path: "/Users/me/code/nanosandbox", name: "nanosandbox", branch: "main" };
    const el = await mount();
    const bar = titlebar(el);
    await vi.waitFor(() => expect(el.project?.name).toBe("nanosandbox"));
    await bar.updateComplete;
    const root = bar.shadowRoot;
    const proj = (await projectSwitch(el))?.querySelector<HTMLButtonElement>(".proj");
    expect(proj?.textContent?.replace(/\s+/g, " ").trim()).toBe("nanosandbox⎇ main");
    expect(proj?.querySelector(".br")?.textContent).toBe("⎇ main");
    // The search and the notifications are in the menu.
    expect(root?.querySelector(".search, nsb-notifications")).toBeNull();
    // The project button and New sandbox are in the page's title line; the bar draws no logo.
    expect(root?.querySelector("nsb-split-button, nsb-project-switch, img, .lights")).toBeNull();
    expect(projectName("/a/b/")).toBe("b");
    boot.project = null;
    el.remove();
  });

  it("project_switcher_lists_recent_selects_and_opens_a_folder", async () => {
    boot.next = bootstrapFixture();
    boot.project = null;
    boot.selected = [];
    const el = await mount();
    await vi.waitFor(() => expect(el.recentEntries.length).toBe(1));
    const root = await projectSwitch(el);
    const proj = root?.querySelector<HTMLButtonElement>(".proj");
    expect(proj?.textContent?.replace(/\s+/g, " ").trim()).toBe("All projects");
    const open = async () => {
      proj?.click();
      await projectSwitch(el);
      const menu = root?.querySelector<Lit>("nsb-project-menu");
      await menu?.updateComplete;
      return [...(menu?.shadowRoot?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') ?? [])];
    };
    const items = await open();
    expect(items.map((b) => b.textContent?.replace(/\s+/g, " ").trim())).toEqual(["All projects0 sandboxes", "app—", "Open folder"]);
    // A recent project: selected, saved, shown with its branch; New sandbox starts there.
    items[1]?.click();
    await vi.waitFor(() => expect(el.project?.path).toBe("/Users/me/code/app"));
    await projectSwitch(el);
    expect(proj?.textContent?.replace(/\s+/g, " ").trim()).toBe("app⎇ main");
    expect(root?.querySelector("nsb-project-menu")).toBeNull();
    expect(el.shadowRoot?.querySelector("nsb-workspace")?.project).toBe("/Users/me/code/app");
    el.openSheet();
    expect(el.sheet?.project).toBe("/Users/me/code/app");
    el.sheet = null;
    // Open folder → the dialog's directory (no branch when not git).
    boot.dialog = "/Users/me/code/nogit";
    (await open()).at(-1)?.click();
    await vi.waitFor(() => expect(el.project?.path).toBe("/Users/me/code/nogit"));
    await projectSwitch(el);
    expect(proj?.textContent?.replace(/\s+/g, " ").trim()).toBe("nogit");
    // All projects clears it.
    (await open())[0]?.click();
    await vi.waitFor(() => expect(el.project).toBeNull());
    expect(boot.selected).toEqual(["/Users/me/code/app", "/Users/me/code/nogit", null]);
    // A refused selection shows why, and the bell keeps it.
    await el.selectProject("/gone");
    await el.updateComplete;
    expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not open the project", detail: "No such directory: /gone." });
    el.remove();
  });

  it("toolbar_import_opens_the_import_sheet_over_the_view", async () => {
    boot.next = bootstrapFixture();
    boot.dialog = "/Users/me/code/app/sandbox.yml";
    const el = await mount();
    wsBar(el).dispatchEvent(new CustomEvent("nsb-import", { bubbles: true, composed: true }));
    await vi.waitFor(() => expect(el.importPath).toBe("/Users/me/code/app/sandbox.yml"));
    await el.updateComplete;
    expect(el.view).toBe("workspace");
    const sheet = el.shadowRoot?.querySelector<HTMLElementTagNameMap["nsb-import-sheet"]>(".scrim nsb-import-sheet");
    expect(sheet?.path).toBe("/Users/me/code/app/sandbox.yml");
    sheet?.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-import-sheet")).toBeNull();
    // A cancelled pick opens nothing.
    boot.dialog = null;
    await el.requestImport();
    expect(el.importPath).toBeNull();
    el.remove();
  });

  it("palette_import_opens_the_import_sheet", async () => {
    boot.next = bootstrapFixture();
    boot.dialog = "/Users/me/code/app/sandbox.yml";
    const el = await mount();
    el.palette = "";
    await el.updateComplete;
    el.shadowRoot?.querySelector("nsb-palette")?.dispatchEvent(
      new CustomEvent("nsb-palette-action", { detail: { kind: "app", action: "importSandbox" }, bubbles: true, composed: true })
    );
    await vi.waitFor(() => expect(el.importPath).toBe("/Users/me/code/app/sandbox.yml"));
    expect(el.palette).toBeNull();
    boot.dialog = null;
    el.remove();
  });

  it("routes_the_secrets_environment_skills_and_settings_pages", async () => {
    boot.next = bootstrapFixture({ capabilities: ["lifecycle", "secrets"] });
    const el = await mount();
    el.view = "secrets";
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-secrets")).not.toBeNull();
    // Environment: its own page, also in the palette's Go to group.
    expect(GO_TO_VIEWS.map((v) => v.key)).toContain("environment");
    el.shadowRoot?.querySelector("nsb-rail")?.shadowRoot?.querySelector<HTMLButtonElement>('button[title="Environment"]')?.click();
    await el.updateComplete;
    expect(el.view).toBe("environment");
    expect(el.shadowRoot?.querySelector("nsb-environment")).not.toBeNull();
    // Skills: after Environment on the rail, also in Go to.
    expect(GO_TO_VIEWS.map((v) => v.key)).toContain("skills");
    el.shadowRoot?.querySelector("nsb-rail")?.shadowRoot?.querySelector<HTMLButtonElement>('button[title="Skills"]')?.click();
    await el.updateComplete;
    expect(el.view).toBe("skills");
    expect(el.shadowRoot?.querySelector("nsb-skills")).not.toBeNull();
    el.view = "settings";
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-settings")).not.toBeNull();
    expect(text(el)).not.toContain("Nothing to show yet");
    el.remove();
  });

  it("an_errors_open_storage_shows_settings_runtime_and_storage", async () => {
    const el = await mount();
    expect(el.view).toBe("workspace");
    openSettings("storage");
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector("nsb-settings")?.section).toBe("storage"));
    expect(el.view).toBe("settings");
    el.remove();
  });

  it("open_provider_keys_from_new_sandbox_keeps_the_form_for_the_next_open", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    await vi.waitFor(() => expect(el.recentEntries.length).toBe(1));
    el.openSheet();
    await el.updateComplete;
    const kept = { agent: "goose", model: "gpt-5", name: "deps-bump", project: "/Users/me/code/app" };
    el.shadowRoot?.querySelector("nsb-new-agent")?.dispatchEvent(new CustomEvent("nsb-keep-sheet", { detail: kept, bubbles: true, composed: true }));
    openSettings("keys");
    await vi.waitFor(() => expect(el.view).toBe("settings"));
    expect(el.sheet).toBeNull();
    // The next plain New sandbox starts from it, once.
    el.openSheet();
    expect(el.sheet).toEqual(kept);
    el.sheet = null;
    el.openSheet();
    expect(el.sheet).toEqual({ project: "/Users/me/code/app" });
    el.sheet = null;
    // A New sandbox opened with a prefill (a recent project) never gets the
    // kept form, and the kept form is dropped.
    el.shadowRoot?.querySelector("nsb-new-agent");
    el.openSheet();
    el.shadowRoot && (await el.updateComplete);
    el.shadowRoot?.querySelector("nsb-new-agent")?.dispatchEvent(new CustomEvent("nsb-keep-sheet", { detail: kept, bubbles: true, composed: true }));
    el.sheet = null;
    el.openSheet({ project: "/Users/me/code/other" });
    expect(el.sheet).toEqual({ project: "/Users/me/code/other" });
    el.sheet = null;
    el.openSheet();
    expect(el.sheet).toEqual({ project: "/Users/me/code/app" });
    el.remove();
  });

  it("opens_new_sandbox_and_the_palette_from_the_menu_and_keys", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    await vi.waitFor(() => expect(el.recentEntries.length).toBe(1));
    const root = el.shadowRoot;
    wsBar(el).shadowRoot?.querySelector("nsb-split-button")?.shadowRoot?.querySelector<HTMLButtonElement>(".btn.main")?.click();
    await el.updateComplete;
    // The sheet starts in the most recent project.
    expect(el.sheet).toEqual({ project: "/Users/me/code/app" });
    expect(root?.querySelector(".scrim nsb-new-agent")).not.toBeNull();
    root?.querySelector("nsb-new-agent")?.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
    await el.updateComplete;
    expect(root?.querySelector("nsb-new-agent")).toBeNull();

    root?.querySelector("nsb-rail")?.shadowRoot?.querySelector("nsb-menu")?.dispatchEvent(new CustomEvent("select", { detail: { value: "palette" } }));
    await el.updateComplete;
    expect(root?.querySelector(".scrim nsb-palette")).not.toBeNull();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "n", metaKey: true }));
    await el.updateComplete;
    expect(root?.querySelector("nsb-palette")).toBeNull();
    expect(root?.querySelector("nsb-new-agent")).not.toBeNull();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", metaKey: true }));
    await el.updateComplete;
    expect(el.palette).toBe("");
    // A palette view jump closes it and switches the view.
    root?.querySelector("nsb-palette")?.dispatchEvent(
      new CustomEvent("nsb-palette-action", { detail: { kind: "view", view: "sandboxes" }, bubbles: true, composed: true })
    );
    await el.updateComplete;
    expect([el.palette, el.view]).toEqual([null, "sandboxes"]);
    // The palette's "New sandbox" action opens the sheet.
    el.openPalette("new");
    await el.updateComplete;
    root?.querySelector("nsb-palette")?.dispatchEvent(
      new CustomEvent("nsb-palette-action", { detail: { kind: "app", action: "newSandbox" }, bubbles: true, composed: true })
    );
    await el.updateComplete;
    expect(root?.querySelector("nsb-new-agent")).not.toBeNull();
    el.sheet = null;
    await el.updateComplete;
    // Recent projects reach the empty Workspace with a relative time.
    expect(el.recentProjects).toEqual([{ path: "/Users/me/code/app", when: "2h ago" }]);
    el.remove();
  });

  it("linux_ctrl_shift_p_opens_palette", async () => {
    setPlatform("linux");
    boot.next = bootstrapFixture();
    const el = await mount();
    const plain = new KeyboardEvent("keydown", { key: "k", ctrlKey: true, cancelable: true });
    window.dispatchEvent(plain);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "n", ctrlKey: true }));
    await el.updateComplete;
    expect([el.palette, el.sheet, plain.defaultPrevented]).toEqual([null, null, false]);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "P", ctrlKey: true, shiftKey: true }));
    await el.updateComplete;
    expect(el.palette).toBe("");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "N", ctrlKey: true, shiftKey: true }));
    await el.updateComplete;
    expect([el.palette, el.sheet !== null]).toEqual([null, true]);
    const items = el.shadowRoot?.querySelector("nsb-rail")?.shadowRoot?.querySelector("nsb-menu")?.items ?? [];
    expect(items.find((i) => "value" in i && i.value === "palette")).not.toHaveProperty("shortcut");
    el.remove();
  });

  it("adds_opens_and_forgets_a_project", async () => {
    boot.next = bootstrapFixture();
    boot.project = null;
    boot.projects = [];
    const el = await mount();
    await vi.waitFor(() => expect(el.projects).toEqual([]));
    const body = el.shadowRoot?.querySelector(".body");
    const fire = (name: string, detail: unknown) => body?.dispatchEvent(new CustomEvent(name, { detail }));
    boot.dialog = "/Users/me/code/shop";
    fire("nsb-open-folder", null);
    await vi.waitFor(() => expect(el.project?.path).toBe("/Users/me/code/shop"));
    expect(el.projects?.map((p) => p.name)).toEqual(["shop"]);
    el.view = "projects";
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-projects")?.projects).toBe(el.projects);
    // A folder that can't be opened leaves the page as it is.
    fire("nsb-open-project", "/gone");
    await vi.waitFor(() => expect(boot.selected.at(-1)).toBe("/gone"));
    await el.updateComplete;
    expect(el.view).toBe("projects");
    fire("nsb-open-project", "/Users/me/code/shop");
    await vi.waitFor(() => expect(el.view).toBe("workspace"));
    fire("nsb-forget-project", "/Users/me/code/shop");
    await vi.waitFor(() => expect(el.projects).toEqual([]));
    el.remove();
  });

  it("navigates_via_the_rail", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const rail = el.shadowRoot?.querySelector("nsb-rail");
    rail?.shadowRoot?.querySelector<HTMLButtonElement>('button[title="Sandboxes"]')?.click();
    await el.updateComplete;
    expect(el.view).toBe("sandboxes");
    el.remove();
  });

  it("shows_a_banner_when_loading_sandboxes_fails_and_retries", async () => {
    boot.next = bootstrapFixture();
    boot.listError = { code: "Internal", message: "list exploded" };
    const el = await mount();
    await vi.waitFor(() => expect(el.sandboxesError?.message).toBe("list exploded"));
    await el.updateComplete;
    expect(text(el)).toContain("Could not load sandboxes: List exploded.");
    boot.listError = null;
    el.shadowRoot?.querySelector<HTMLElement>(".banner nsb-button")?.click();
    await vi.waitFor(() => expect(el.sandboxesError).toBeNull());
    await el.updateComplete;
    expect(text(el)).not.toContain("Could not load sandboxes");
    el.remove();
  });

  it("warns_when_the_visibility_report_fails", async () => {
    boot.next = bootstrapFixture();
    boot.visibilityError = { code: "Internal", message: "no backend" };
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const el = await mount();
    await vi.waitFor(() => expect(warn).toHaveBeenCalledWith(expect.stringContaining("view_visibility(workspace, true) failed: no backend")));
    warn.mockRestore();
    boot.visibilityError = null;
    el.remove();
  });

  it("opens_a_terminal_as_a_workspace_pane", async () => {
    boot.next = bootstrapFixture();
    boot.attached = [];
    const el = await mount();
    el.sandboxes = [
      {
        name: "claude-a",
        image: "claude",
        agent: "claude",
        model: "opus-4",
        state: "running",
        overdue: false, saving_bytes: null, ends_with_run: null,
        exit_code: null,
        ports: [],
        project_id: null, folders: [], project: "/p/app",
        branch: "nanosb/a3f9c1",
        started_at_ms: null,
        labels: {}
      }
    ];
    el.view = "sandboxes";
    await el.updateComplete;
    el.shadowRoot
      ?.querySelector("nsb-sandboxes")
      ?.dispatchEvent(new CustomEvent("nsb-open-terminal", { detail: { name: "claude-a" }, bubbles: true, composed: true }));
    await vi.waitFor(() => expect(el.view).toBe("workspace"));
    expect(boot.attached).toEqual([
      { sandbox: "claude-a", agent: "claude", model: "opus-4", project: "/p/app", branch: "nanosb/a3f9c1", project_id: null, folders: [] }
    ]);
    el.remove();
  });

  // Ruling 1: switching views never unmounts panes (no pty_close, agent keeps running).
  it("panes_stay_mounted_across_view_switches", async () => {
    boot.next = bootstrapFixture();
    panes.disconnects = 0;
    const el = await mount();
    const ws = el.shadowRoot?.querySelector("nsb-workspace");
    await vi.waitFor(() => expect(boot.onWorkspace).not.toBeNull());
    await new Promise((r) => setTimeout(r, 0));
    boot.onWorkspace?.({
      panes: [
        {
          id: 1,
          sandbox: "claude-a",
          agent: "claude",
          display_name: null,
          model: null,
          project: null,
          project_id: null,
          folders: [],
          branch: null,
          mode: "Interactive",
          status: { kind: "Connected" }
        }
      ],
      focused: 1,
      zoomed: null,
      hidden: [],
      rows: 1,
      cols: 1,
      layout: "tabs"
    });
    await (ws as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    const pane = ws?.shadowRoot?.querySelector("nsb-pane");
    expect(pane).not.toBeNull();
    for (const view of ["sandboxes", "images", "workspace", "settings", "workspace"] as const) {
      el.view = view;
      await el.updateComplete;
      expect(el.shadowRoot?.querySelector("nsb-workspace")).toBe(ws);
      expect(ws?.hasAttribute("hidden")).toBe(view !== "workspace");
    }
    expect(ws?.shadowRoot?.querySelector("nsb-pane")).toBe(pane);
    expect(panes.disconnects).toBe(0);
    el.remove();
  });

  // `/` opens the palette pre-filled with `/` (the Workspace has no command line).
  it("slash_outside_terminal_opens_palette", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const slash = new KeyboardEvent("keydown", { key: "/", bubbles: true, composed: true, cancelable: true });
    document.body.dispatchEvent(slash);
    await el.updateComplete;
    expect([el.palette, slash.defaultPrevented]).toEqual(["/", true]);
    // With a modifier it is not the palette's.
    el.palette = null;
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "/", metaKey: true, cancelable: true }));
    await el.updateComplete;
    expect(el.palette).toBeNull();
    // The Workspace has no footer command line any more.
    const ws = el.shadowRoot?.querySelector("nsb-workspace");
    expect(ws?.shadowRoot?.querySelector("input")).toBeNull();
    el.remove();
  });

  it("slash_in_terminal_reaches_shell", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    // xterm's DOM: a helper textarea inside `.xterm`.
    const term = document.createElement("div");
    term.className = "xterm";
    const helper = document.createElement("textarea");
    term.append(helper);
    document.body.append(term);
    const slash = new KeyboardEvent("keydown", { key: "/", bubbles: true, composed: true, cancelable: true });
    helper.dispatchEvent(slash);
    await el.updateComplete;
    expect([el.palette, slash.defaultPrevented]).toEqual([null, false]);
    expect(typingTarget([document.createElement("span"), term])).toBe(true);
    term.remove();
    el.remove();
  });

  it("slash_in_text_field_types", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const field = document.createElement("input");
    const editable = document.createElement("div");
    editable.contentEditable = "true";
    document.body.append(field, editable);
    const events = [field, editable].map((t) => {
      const ev = new KeyboardEvent("keydown", { key: "/", bubbles: true, composed: true, cancelable: true });
      t.dispatchEvent(ev);
      return ev;
    });
    await el.updateComplete;
    expect([el.palette, ...events.map((e) => e.defaultPrevented)]).toEqual([null, false, false]);
    expect(typingTarget([document.createElement("textarea")])).toBe(true);
    expect(typingTarget([document.createElement("button"), document.body])).toBe(false);
    field.remove();
    editable.remove();
    el.remove();
  });
});
