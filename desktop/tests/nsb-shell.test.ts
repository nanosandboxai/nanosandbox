import { describe, expect, it, vi } from "vitest";
import { bootstrapFixture } from "./fixtures";
import type { ApiError } from "../src/ipc/bindings/ApiError";
import type { AppBootstrap } from "../src/ipc/bindings/AppBootstrap";

const boot = vi.hoisted(() => ({
  next: null as AppBootstrap | null,
  error: { code: "RuntimeUnavailable", message: "no helper on helper.sock" } as ApiError,
  listError: null as ApiError | null,
  visibilityError: null as ApiError | null,
  attached: [] as unknown[],
  onWorkspace: null as ((s: unknown) => void) | null
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    appBootstrap: async () => {
      if (!boot.next) throw boot.error;
      return boot.next;
    },
    onRuntime: async () => () => {},
    sandboxesList: async () => {
      if (boot.listError) throw boot.listError;
      return [];
    },
    viewVisibility: async () => {
      if (boot.visibilityError) throw boot.visibilityError;
    },
    onWorkspace: async (cb: (s: unknown) => void) => {
      boot.onWorkspace = cb;
      return () => {};
    },
    workspaceSnapshot: async () => ({ panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0 }),
    paneAttach: async (req: unknown) => {
      boot.attached.push(req);
      return 1;
    },
    paneChangedFiles: async () => [],
    paneMcp: async () => [],
    recentProjects: async () => [{ path: "/Users/me/code/app", last_used_ms: Date.now() - 2 * 3_600_000 }],
    agentsCatalog: async () => [],
    agentAddCommand: async () => "/add claude",
    projectStatus: async () => "git, clean",
    envKeys: async () => [],
    paletteComplete: async () => []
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

const { NsbShell, SOON, projectName } = await import("../src/components/nsb-shell");

async function mount(): Promise<InstanceType<typeof NsbShell>> {
  const el = document.createElement("nsb-shell") as InstanceType<typeof NsbShell>;
  document.body.append(el);
  await el.load();
  await el.updateComplete;
  return el;
}

function text(el: HTMLElement): string {
  return (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
}

describe("nsb-shell", () => {
  it("shows_incompatible_banner", async () => {
    boot.next = bootstrapFixture({ runtime_version: "2.1.4", protocol_version: "2.1.0", compatible: false });
    const el = await mount();
    expect(text(el)).toContain(
      "Runtime 2.1 is incompatible with this app (needs protocol 1.x). Update Nanosandbox."
    );
    el.remove();
  });

  it("shows_incompatible_banner_when_helper_refuses_hello", async () => {
    boot.next = null;
    boot.error = { code: "RuntimeIncompatible", message: "refused" };
    const el = await mount();
    expect(text(el)).toContain("The running runtime is incompatible with this app (needs protocol 1.x).");
    el.remove();
  });

  it("shows_unavailable_banner_with_retry", async () => {
    boot.next = null;
    boot.error = { code: "RuntimeUnavailable", message: "no helper on helper.sock" };
    const el = await mount();
    expect(text(el)).toContain("Runtime unavailable: no helper on helper.sock");
    boot.next = bootstrapFixture();
    el.shadowRoot?.querySelector<HTMLButtonElement>(".banner button")?.click();
    await vi.waitFor(() => expect(el.error).toBeNull());
    await el.updateComplete;
    expect(text(el)).not.toContain("Runtime unavailable");
    el.remove();
  });

  // Sketch `tpl-rail`: five items, a spacer, Settings; coral bar on the active
  // one; the Sandboxes badge counts running sandboxes.
  it("rail_has_the_sketch_items_and_badge", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const rail = el.shadowRoot?.querySelector("nsb-rail");
    const items = [...(rail?.shadowRoot?.querySelectorAll("button") ?? [])];
    expect(items.map((b) => b.title)).toEqual(["Workspace", "Sandboxes", "Images", "Volumes", "Secrets", "Settings"]);
    expect(items[0]?.className).toBe("on");
    expect(rail?.shadowRoot?.querySelector(".sp")).not.toBeNull();
    expect(items.every((b) => b.querySelector("svg"))).toBe(true);
    expect(rail?.shadowRoot?.querySelector(".badge")).toBeNull(); // nothing running
    el.sandboxes = [
      { name: "a", image: "i", agent: null, model: null, state: "running", exit_code: null, ports: [], project: null, branch: null, started_at_ms: null, labels: {} },
      { name: "b", image: "i", agent: null, model: null, state: "starting", exit_code: null, ports: [], project: null, branch: null, started_at_ms: null, labels: {} }
    ];
    await el.updateComplete;
    await (rail as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    expect(items[1]?.querySelector(".badge")?.textContent).toBe("1");
    const bar = el.shadowRoot?.querySelector("nsb-statusbar");
    await (bar as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    expect(bar?.shadowRoot?.textContent).toContain("1 running · 1 starting");
    el.remove();
  });

  // Sketch `tpl-title`: project switcher, centred ⌕ search with ⌘K (opens the
  // palette), coral New agent (opens the sheet).
  it("title_bar_matches_the_sketch", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const root = el.shadowRoot;
    const proj = root?.querySelector<HTMLButtonElement>(".titlebar .proj");
    // No pane focused: the most recent project (recent.json) names it.
    await vi.waitFor(() => expect(proj?.textContent?.replace(/\s+/g, " ").trim()).toBe("◇ app ▾"));
    expect(proj?.title).toBe(SOON.project);
    const search = root?.querySelector<HTMLElement>(".titlebar .search");
    expect(search?.textContent?.replace(/\s+/g, " ").trim()).toBe("⌕ Search sandboxes, run /commands… ⌘K");
    const add = root?.querySelector<HTMLButtonElement>(".titlebar .btn.primary");
    expect([add?.textContent?.trim(), add?.disabled]).toEqual(["＋ New agent", false]);
    // The search box sits in the middle column of the title bar's grid.
    const bar = root?.querySelector<HTMLElement>(".titlebar");
    expect([...(bar?.children ?? [])].map((c) => c.className)).toEqual(["left", "search", "right"]);
    // The focused pane's project names the switcher.
    root?.querySelector("nsb-workspace")?.dispatchEvent(
      new CustomEvent("nsb-focus-project", { detail: "/Users/me/code/nanosandbox", bubbles: true, composed: true })
    );
    await el.updateComplete;
    expect(proj?.textContent?.replace(/\s+/g, " ").trim()).toBe("◇ nanosandbox ▾");
    expect(projectName("/a/b/")).toBe("b");
    el.remove();
  });

  it("opens_new_agent_and_the_palette_from_the_title_bar_and_keys", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    await vi.waitFor(() => expect(el.recentEntries.length).toBe(1));
    const root = el.shadowRoot;
    root?.querySelector<HTMLButtonElement>(".titlebar .btn.primary")?.click();
    await el.updateComplete;
    // The sheet starts in the most recent project.
    expect(el.sheet).toEqual({ project: "/Users/me/code/app" });
    expect(root?.querySelector(".scrim nsb-new-agent")).not.toBeNull();
    root?.querySelector("nsb-new-agent")?.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
    await el.updateComplete;
    expect(root?.querySelector("nsb-new-agent")).toBeNull();

    root?.querySelector<HTMLButtonElement>(".titlebar .search")?.click();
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
    // Recent projects reach the empty Workspace with a relative time.
    expect(el.recentProjects).toEqual([{ path: "/Users/me/code/app", when: "2h ago" }]);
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
    expect(text(el)).toContain("Could not load sandboxes: list exploded");
    boot.listError = null;
    el.shadowRoot?.querySelector<HTMLButtonElement>(".banner button")?.click();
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
        exit_code: null,
        ports: [],
        project: "/p/app",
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
      { sandbox: "claude-a", agent: "claude", model: "opus-4", project: "/p/app", branch: "nanosb/a3f9c1" }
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
          branch: null,
          mode: "Interactive",
          status: { kind: "Connected" }
        }
      ],
      focused: 1,
      zoomed: null,
      hidden: [],
      rows: 1,
      cols: 1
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
});
