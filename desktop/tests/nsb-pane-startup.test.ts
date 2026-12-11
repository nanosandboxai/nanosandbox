import { afterEach, describe, expect, it, vi } from "vitest";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { StartupStep } from "../src/ipc/bindings/StartupStep";

const ipc = vi.hoisted(() => ({
  bootLogs: [] as number[],
  lines: ["INFO Pulling image", "INFO gvproxy networking active"] as string[],
  /** When set, each read waits for its own resolver (to finish reads out of order). */
  pending: null as ((lines: string[]) => void)[] | null,
  ptyOpens: 0
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    paneBootLog: async (paneId: number) => {
      ipc.bootLogs.push(paneId);
      const pending = ipc.pending;
      if (pending) return new Promise<string[]>((resolve) => pending.push(resolve));
      return ipc.lines;
    },
    ptyOpen: async () => {
      ipc.ptyOpens += 1;
      return { pane_id: 0 };
    },
    onPtyExit: async () => () => {}
  };
});

const { NsbPane } = await import("../src/components/nsb-pane");
const { formatElapsed, pullPercent, showsStartup, stepTime } = await import("../src/panes");

const NOW = 1_000_000;

function step(id: string, label: string, over: Partial<StartupStep> = {}): StartupStep {
  return { id, label, state: "pending", started_ms: null, elapsed_ms: null, detail: null, bytes_done: null, bytes_total: null, ...over };
}

/** A create mid-pull: three steps done, the image pulling 45 of 120 MB. */
function pulling(): StartupStep[] {
  return [
    step("clone", "Cloning project", { state: "done", started_ms: NOW - 3_500, elapsed_ms: 600 }),
    step("prepare", "Preparing sandbox", { state: "done", started_ms: NOW - 2_900, elapsed_ms: 300 }),
    step("admission", "Checking resources", { state: "done", started_ms: NOW - 2_600, elapsed_ms: 100 }),
    step("image", "Image", {
      state: "active",
      started_ms: NOW - 2_400,
      detail: "pulling ghcr.io/nanosandboxai/goose:1.12 45/120 MB",
      bytes_done: 45,
      bytes_total: 120
    }),
    step("rootfs", "Root filesystem"),
    step("network", "Network"),
    step("vm", "Starting microVM"),
    step("guest", "Guest boot"),
    step("agent", "Starting agent"),
    step("attach", "Attaching terminal")
  ];
}

function pane(over: Partial<Pane> = {}): Pane {
  return {
    id: 7,
    sandbox: "goose-c41d08",
    agent: "goose",
    display_name: null,
    model: null,
    project: null,
    branch: null,
    folder: false,
    mode: "Interactive",
    status: { kind: "Loading", step: "Image" },
    startup: { steps: pulling() },
    ...over
  };
}

async function mount(p: Pane) {
  ipc.bootLogs = [];
  const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
  el.pane = p;
  document.body.append(el);
  await el.updateComplete;
  el.now = NOW;
  await el.updateComplete;
  return el;
}

const rows = (el: HTMLElement) => [...(el.shadowRoot?.querySelectorAll(".startup .st") ?? [])];
const row = (el: HTMLElement, id: string) => el.shadowRoot?.querySelector<HTMLElement>(`.st[data-step="${id}"]`) ?? null;
const logButton = (el: HTMLElement) => el.shadowRoot?.querySelector<HTMLElement>(".startup .foot nsb-button") ?? null;

afterEach(() => {
  document.body.innerHTML = "";
});

describe("start-up helpers", () => {
  it("format_times_and_pull_progress", () => {
    expect(formatElapsed(1_234)).toBe("1.2 s");
    expect(formatElapsed(0)).toBe("0.0 s");
    expect(formatElapsed(125_000)).toBe("2 m 05 s");
    const [done, , , image, pending] = pulling();
    expect(stepTime(done, NOW)).toBe("0.6 s");
    expect(stepTime(image, NOW)).toBe("2.4 s");
    expect(stepTime(pending, NOW)).toBe("");
    expect(pullPercent(image)).toBe(37.5);
    expect(pullPercent(done)).toBeNull();
  });

  it("shows_the_steps_only_for_a_creating_or_failed_pane", () => {
    expect(showsStartup(pane())).toBe(true);
    expect(showsStartup(pane({ status: { kind: "Error", msg: "x" } }))).toBe(true);
    expect(showsStartup(pane({ startup: null }))).toBe(false);
    expect(showsStartup(pane({ status: { kind: "Connected" } }))).toBe(false);
    // A headless pane's log view takes over once it attaches.
    expect(showsStartup(pane({ mode: "Headless", status: { kind: "Loading", step: "Attaching terminal" } }))).toBe(false);
  });
});

describe("pane start-up steps", () => {
  it("renders_each_step_with_its_state_time_and_detail", async () => {
    const el = await mount(pane());
    expect(rows(el).map((r) => r.querySelector("span")?.textContent)).toEqual([
      "Cloning project",
      "Preparing sandbox",
      "Checking resources",
      "Image",
      "Root filesystem",
      "Network",
      "Starting microVM",
      "Guest boot",
      "Starting agent",
      "Attaching terminal"
    ]);
    // Done: a check and its time; running: the kit spinner, ticking time,
    // the detail and a determinate bar; pending: a ring, no time.
    const clone = row(el, "clone");
    expect(clone?.classList.contains("done")).toBe(true);
    expect(clone?.querySelector("svg.i")).not.toBeNull();
    expect(clone?.querySelector(".t")?.textContent).toBe("0.6 s");
    const image = row(el, "image");
    expect(image?.classList.contains("now")).toBe(true);
    expect(image?.querySelector("nsb-progress[circular]")?.getAttribute("size")).toBe("16");
    expect(image?.querySelector(".t")?.textContent).toBe("2.4 s");
    expect(image?.querySelector(".det")?.textContent).toBe("pulling ghcr.io/nanosandboxai/goose:1.12 45/120 MB");
    const bar = image?.querySelector<HTMLElement & { value?: number }>("nsb-progress.bar");
    expect(bar?.value).toBe(37.5);
    const pending = row(el, "network");
    expect(pending?.classList.length).toBe(1);
    expect(pending?.querySelector(".t")?.textContent).toBe("");
    // The running step's time ticks.
    el.now = NOW + 1_000;
    await el.updateComplete;
    expect(row(el, "image")?.querySelector(".t")?.textContent).toBe("3.4 s");
    // No glyph characters as icons.
    expect(el.shadowRoot?.querySelector(".startup")?.textContent).not.toMatch(/[✓○●⟳…]/u);
  });

  it("show_log_expands_the_boot_log", async () => {
    const el = await mount(pane());
    expect(el.shadowRoot?.querySelector(".bootlog")).toBeNull();
    expect(logButton(el)?.textContent?.trim()).toBe("Show log");
    logButton(el)?.click();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".bootlog")?.textContent).toContain("gvproxy networking active"));
    expect(ipc.bootLogs).toEqual([7]);
    expect(logButton(el)?.textContent?.trim()).toBe("Hide log");
    expect(logButton(el)?.getAttribute("aria-expanded")).toBe("true");
    logButton(el)?.click();
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".bootlog")).toBeNull();
  });

  it("a_late_boot_log_read_never_replaces_newer_lines", async () => {
    const el = await mount(pane());
    ipc.pending = [];
    const pending = ipc.pending;
    const internals = el as unknown as { readBootLog(): Promise<void> };
    logButton(el)?.click();
    await el.updateComplete;
    const second = internals.readBootLog();
    expect(pending.length).toBe(2);
    // The newer read answers first, then the older one.
    pending[1](["newer line"]);
    await second;
    pending[0](["older line"]);
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".bootlog")?.textContent).toBe("newer line"));
    await new Promise((r) => setTimeout(r, 0));
    expect(el.shadowRoot?.querySelector(".bootlog")?.textContent).toBe("newer line");
    ipc.pending = null;
  });

  it("a_failure_marks_its_step_shows_the_error_and_opens_the_log", async () => {
    const el = await mount(pane());
    const steps = pulling();
    steps[3] = { ...steps[3], state: "failed", elapsed_ms: 2_900, bytes_done: null, bytes_total: null };
    el.pane = pane({ status: { kind: "Error", msg: "Supervisor did not start: image pull failed" }, startup: { steps } });
    await el.updateComplete;
    const image = row(el, "image");
    expect(image?.classList.contains("fail")).toBe(true);
    expect(image?.querySelector("nsb-progress")).toBeNull();
    expect(image?.querySelector("svg.i")).not.toBeNull();
    expect(image?.querySelector(".t")?.textContent).toBe("2.9 s");
    expect(el.shadowRoot?.querySelector(".startup .msg")?.textContent).toContain("image pull failed");
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".bootlog")?.textContent).toContain("Pulling image"));
    expect(ipc.bootLogs).toEqual([7]);
  });

  it("the_steps_go_once_the_terminal_connects", async () => {
    const el = await mount(pane());
    el.pane = pane({ status: { kind: "Connected" }, startup: null });
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".startup")).toBeNull();
    expect(el.shadowRoot?.querySelector(".loading")).toBeNull();
  });

  it("a_pane_without_start_up_steps_keeps_the_plain_list", async () => {
    const el = await mount(pane({ startup: null, status: { kind: "Loading", step: "Waiting for runtime" } }));
    expect(el.shadowRoot?.querySelector(".startup")).toBeNull();
    expect(el.shadowRoot?.querySelector(".loading .steps")?.textContent).toContain("Waiting for runtime");
  });
});

describe("recreate in place", () => {
  it("a_running_pane_created_again_reopens_its_terminal_once_attached", async () => {
    const el = await mount(pane({ status: { kind: "Connected" }, startup: null }));
    await vi.waitFor(() => expect(ipc.ptyOpens).toBeGreaterThan(0));
    const before = ipc.ptyOpens;
    el.pane = pane({ status: { kind: "Loading", step: "Preparing sandbox" }, startup: null });
    await el.updateComplete;
    el.pane = pane({ status: { kind: "Loading", step: "Attaching terminal" } });
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.ptyOpens).toBe(before + 1));
    // A runtime wait is not a recreate: no extra open.
    el.pane = pane({ status: { kind: "Connected" }, startup: null });
    await el.updateComplete;
    el.pane = pane({ status: { kind: "Loading", step: "Waiting for runtime" }, startup: null });
    await el.updateComplete;
    el.pane = pane({ status: { kind: "Connected" }, startup: null });
    await el.updateComplete;
    await new Promise((r) => setTimeout(r, 20));
    expect(ipc.ptyOpens).toBe(before + 1);
  });
});

describe("a failed create", () => {
  /** The create failed at its start: the host could not stage the exec agent. */
  function failed(): Pane {
    const steps = pulling().map((s, i) => (i === 0 ? { ...s, state: "failed" as const, elapsed_ms: 10 } : { ...s, state: "pending" as const, elapsed_ms: null, started_ms: null }));
    return pane({
      status: {
        kind: "Error",
        msg: "Interactive mode needs the exec agent: exec agent not found at /h/.nanosandbox-dev/guest-bin/exec-agent; build it with:\n  cd guest/crates/exec-agent && cargo build\n  then copy it to /h/.nanosandbox-dev/guest-bin"
      },
      startup: { steps }
    });
  }

  it("never_opens_its_terminal", async () => {
    ipc.ptyOpens = 0;
    const el = await mount(pane());
    el.pane = failed();
    await el.updateComplete;
    await new Promise((r) => setTimeout(r, 20));
    expect(ipc.ptyOpens).toBe(0);
    expect(el.shadowRoot?.querySelector("nsb-terminal")?.active).toBe(false);
  });

  it("shows_the_cause_in_plain_words_and_offers_no_reconnect", async () => {
    const el = await mount(failed());
    const msg = el.shadowRoot?.querySelector<HTMLElement>(".startup .msg");
    expect(msg?.textContent).toBe("The runtime files are incomplete: exec-agent is missing from /h/.nanosandbox-dev/guest-bin.");
    expect(msg?.title).toContain("exec agent not found at");
    el.shadowRoot?.querySelector<HTMLElement>('button[aria-label="More"]')?.click();
    await el.updateComplete;
    const items = [...(el.shadowRoot?.querySelectorAll('[role="menuitem"]') ?? [])].map((b) => b.textContent?.trim());
    expect(items).not.toContain("Reconnect");
    expect(items).toContain("Kill");
  });
});
