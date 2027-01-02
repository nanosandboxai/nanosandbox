import { afterEach, describe, expect, it, vi } from "vitest";
import type { RecreateKeeps } from "../src/ipc/bindings/RecreateKeeps";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { StartupStep } from "../src/ipc/bindings/StartupStep";

const ipc = vi.hoisted(() => ({
  bootLogs: [] as number[],
  lines: ["INFO Pulling image", "INFO gvproxy networking active"] as string[],
  /** When set, each read waits for its own resolver (to finish reads out of order). */
  pending: null as ((lines: string[]) => void)[] | null,
  ptyOpens: 0,
  starts: [] as number[],
  /** `pane_start`'s `freshConversation`, per start. */
  freshStarts: [] as (boolean | undefined)[],
  /** `pane_start`'s `sessionId`, per start. */
  sessionStarts: [] as (string | null | undefined)[],
  /** `pane_new_conversation` calls. */
  newConversations: [] as number[],
  /** `pane_resume_session` calls. */
  resumes: [] as [number, string][],
  retries: [] as number[],
  /** `pane_retry`'s answer about a home in use, per retry. */
  homes: [] as (string | null)[],
  recreates: [] as string[],
  /** `sandbox_env_get`'s `recreate_blocked` (null: allowed). */
  recreateBlocked: null as string | null,
  recreateKeeps: null as unknown
}));

vi.mock("../src/ipc/env", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/env")>();
  return {
    ...real,
    sandboxEnvGet: async () => ({ recreate_blocked: ipc.recreateBlocked, recreate_keeps: ipc.recreateKeeps }),
    sandboxRecreate: async (name: string) => {
      ipc.recreates.push(name);
      return 7;
    }
  };
});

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
    paneRetry: async (id: number, home: string | null = null) => {
      ipc.retries.push(id);
      ipc.homes.push(home);
    },
    ptyOpen: async () => {
      ipc.ptyOpens += 1;
      return { pane_id: 0 };
    },
    paneStart: async (id: number, freshConversation?: boolean, sessionId?: string | null) => {
      ipc.starts.push(id);
      ipc.freshStarts.push(freshConversation);
      ipc.sessionStarts.push(sessionId);
    },
    paneSessions: async () => ({ sessions: [], current: null, supported: true }),
    paneResumeSession: async (id: number, sessionId: string) => {
      ipc.resumes.push([id, sessionId]);
    },
    paneNewConversation: async (id: number) => {
      ipc.newConversations.push(id);
    },
    onPtyExit: async () => () => {}
  };
});

const { recreateBody, recreateLabel } = await import("../src/env-vars");
const { NsbPane } = await import("../src/components/nsb-pane");
const { formatElapsed, pullPercent, showsStartup, stepTime, visibleSteps } = await import("../src/panes");
const { noticeStore } = await import("../src/notices");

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
    project_id: null, folders: [], project: null,
    branch: null,
    folder: false,
    mode: "Interactive",
    status: { kind: "Loading", step: "Image" },
    startup: { steps: pulling() },
    stopping: null,
    resumable: true,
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
const logButton = (el: HTMLElement) => el.shadowRoot?.querySelector<HTMLElement>(".startup .foot nsb-button.log") ?? null;
/** The state view's buttons (not Start's menu trigger). */
const buttons = (el: HTMLElement) => [...(el.shadowRoot?.querySelectorAll<HTMLElement>('.startup .foot nsb-button:not([slot="trigger"])') ?? [])];
const button = (el: HTMLElement, text: string) => buttons(el).find((b) => b.textContent?.trim() === text) ?? null;

afterEach(() => {
  document.body.innerHTML = "";
});

describe("start-up helpers", () => {
  it("lists_only_the_steps_done_and_running", () => {
    expect(visibleSteps(pulling()).map((s) => s.id)).toEqual(["clone", "prepare", "admission", "image"]);
    const failed = pulling().map((s, i) => (i === 3 ? { ...s, state: "failed" as const } : s));
    expect(visibleSteps(failed).map((s) => s.id)).toEqual(["clone", "prepare", "admission", "image"]);
  });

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
    // Every step, in the core's order: those to come too.
    expect(rows(el).map((r) => r.querySelector("span")?.textContent)).toEqual(pulling().map((s) => s.label));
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
    const network = row(el, "network");
    expect(network?.className.trim()).toBe("st next");
    expect(network?.querySelector(".t")?.textContent).toBe("");
    expect(network?.querySelector(".sr")?.textContent).toBe("to come");
    // The running step's time ticks.
    el.now = NOW + 1_000;
    await el.updateComplete;
    expect(row(el, "image")?.querySelector(".t")?.textContent).toBe("3.4 s");
    // No glyph characters as icons.
    expect(el.shadowRoot?.querySelector(".startup")?.textContent).not.toMatch(/[✓○●⟳…]/u);
  });

  it("shows_whose_start_it_is_over_the_steps", async () => {
    const el = await mount(pane());
    const top = el.shadowRoot?.querySelector(".startup > .top");
    expect(top?.querySelector("nsb-agent-icon")?.agent).toBe("goose");
    expect(top?.querySelector('[role="heading"]')?.textContent).toBe("Starting Goose");
    expect(top?.querySelector(".who")?.textContent).toBe(pane().sandbox);
    // A shell has no agent: the plain robot.
    el.pane = pane({ agent: null });
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-agent-icon")?.agent).toBeNull();
    expect(el.shadowRoot?.querySelector(".top .head")?.textContent).toBe("Starting sandbox");
  });

  it("a_screen_reader_hears_the_step_and_not_its_time", async () => {
    const el = await mount(pane());
    const said = () => [...(el.shadowRoot?.querySelectorAll('[role="status"]') ?? [])].map((s) => s.textContent);
    expect(said()).toEqual(["Starting Goose. Image"]);
    el.now = NOW + 60_000;
    await el.updateComplete;
    expect(said()).toEqual(["Starting Goose. Image"]);
    const steps = pulling();
    steps[3] = { ...steps[3], state: "failed", elapsed_ms: 2_900 };
    el.pane = pane({ status: { kind: "Error", msg: "image pull failed" }, startup: { steps } });
    await el.updateComplete;
    expect(said()[0]).toMatch(/^Could not start\. Image failed\. .*image pull failed/i);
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
    // The steps after it never come.
    expect(rows(el)).toHaveLength(4);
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

describe("a restart", () => {
  // /restart or Restart: the pane says Restarting (never Failed) while the
  // VM reboots, then reattaches its terminal once the core says Attaching.
  it("says_restarting_and_reattaches_the_terminal", async () => {
    const el = await mount(pane({ status: { kind: "Connected" }, startup: null }));
    await vi.waitFor(() => expect(ipc.ptyOpens).toBeGreaterThan(0));
    const before = ipc.ptyOpens;
    el.pane = pane({ status: { kind: "Loading", step: "Restarting" }, startup: null });
    await el.updateComplete;
    const chip = el.shadowRoot?.querySelector<HTMLElement>(".ph .chip.state");
    expect(chip?.textContent).toBe("Restarting");
    expect(el.shadowRoot?.textContent).not.toContain("Failed");
    el.pane = pane({ status: { kind: "Loading", step: "Attaching terminal" }, startup: null });
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.ptyOpens).toBe(before + 1));
  });

  // A pane still attaching its terminal when the restart began reopens
  // too (Loading → Loading), and no Reconnect is offered meanwhile.
  it("an_attaching_pane_reopens_and_offers_no_reconnect_meanwhile", async () => {
    const el = await mount(pane({ status: { kind: "Loading", step: "Attaching terminal" }, startup: null }));
    await vi.waitFor(() => expect(ipc.ptyOpens).toBeGreaterThan(0));
    const before = ipc.ptyOpens;
    el.pane = pane({ status: { kind: "Loading", step: "Restarting" }, startup: null });
    await el.updateComplete;
    el.shadowRoot?.querySelector<HTMLElement>('button[aria-label="More"]')?.click();
    await el.updateComplete;
    const items = () => [...(el.shadowRoot?.querySelectorAll('[role="menuitem"]') ?? [])].map((b) => b.textContent?.trim());
    expect(items()).not.toContain("Reconnect");
    el.pane = pane({ status: { kind: "Stopping" }, startup: null });
    await el.updateComplete;
    expect(items()).not.toContain("Reconnect");
    el.pane = pane({ status: { kind: "Loading", step: "Restarting" }, startup: null });
    await el.updateComplete;
    el.pane = pane({ status: { kind: "Loading", step: "Attaching terminal" }, startup: null });
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.ptyOpens).toBe(before + 1));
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

  it("heads_with_the_state_word_not_a_step_and_says_when_there_is_no_boot_log", async () => {
    const lines = ipc.lines;
    ipc.lines = [];
    try {
      const el = await mount(failed());
      const head = el.shadowRoot?.querySelector<HTMLElement>(".startup .head");
      expect(head?.textContent?.trim()).toBe("Could not start");
      // A heading, not a step: no step icon.
      expect(head?.querySelector("svg")).toBeNull();
      expect(head?.getAttribute("role")).toBe("heading");
      el.shadowRoot?.querySelector<HTMLElement>(".startup .foot nsb-button.log")?.click();
      await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".bootlog")?.textContent).toBe("The sandbox didn't start, so there is no boot log."));
    } finally {
      ipc.lines = lines;
    }
  });

  it("offers_retry_show_log_and_close_pane_whatever_the_recreate_rules", async () => {
    ipc.recreates = [];
    ipc.retries = [];
    // A git project whose clone no pane holds: Recreate would be refused,
    // but a failed create is retried from its own request.
    ipc.recreateBlocked = "This sandbox's project clone isn't open in a pane, so its work can't be saved before it is recreated.";
    const el = await mount(failed());
    expect(el.shadowRoot?.querySelector(".startup .head")?.textContent?.trim()).toBe("Could not start");
    await new Promise((r) => setTimeout(r, 10));
    await el.updateComplete;
    expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Retry", "Show log", "Close pane"]);
    button(el, "Retry")?.click();
    await vi.waitFor(() => expect(ipc.retries).toEqual([7]));
    expect(ipc.recreates).toEqual([]);
    ipc.recreateBlocked = null;
  });
});

describe("a home in use", () => {
  const waiting = () =>
    pane({
      project: "/code/shop",
      status: { kind: "Error", msg: "the home volume 'shop' of this project is in use by the sandbox 'web', and only one can write to it" },
      startup: { steps: pulling(), home_in_use: { volume: "shop", by: "web" } }
    });

  it("is_a_question_with_ways_to_go_on_not_a_failure", async () => {
    ipc.retries = [];
    ipc.homes = [];
    const el = await mount(waiting());
    const view = el.shadowRoot?.querySelector(".startup");
    expect(view?.querySelector(".head")?.textContent).toBe("The home of shop is in use");
    expect(view?.querySelector(".head")?.classList.contains("fail")).toBe(false);
    expect(view?.querySelector(".msg")?.textContent).toContain("web is using it. Only one sandbox can use it at a time.");
    expect(view?.querySelector(".st")).toBeNull();
    // web has no pane.
    expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Use a copy", "Start empty", "Close pane"]);
    button(el, "Use a copy")?.click();
    await vi.waitFor(() => expect(ipc.homes).toEqual(["copy"]));
    await el.updateComplete;
    button(el, "Start empty")?.click();
    await vi.waitFor(() => expect(ipc.homes).toEqual(["copy", "off"]));
    expect(ipc.retries).toEqual([7, 7]);
  });

  it("offers_the_pane_of_the_sandbox_that_uses_it", async () => {
    const el = await mount(waiting());
    el.homePane = true;
    await el.updateComplete;
    const asked: string[] = [];
    el.addEventListener("nsb-open-pane", (e) => asked.push((e as CustomEvent<string>).detail));
    button(el, "Open web")?.click();
    expect(asked).toEqual(["web"]);
  });
});

describe("the centred start-up view", () => {
  it("keeps_the_steps_in_the_middle_row_and_the_log_below_them", async () => {
    const el = await mount(pane());
    const view = el.shadowRoot?.querySelector<HTMLElement>(".loading.centred");
    expect(view).not.toBeNull();
    const steps = view?.querySelector(".startup");
    const logRow = view?.querySelector(".logrow");
    // Three rows: the steps in the middle, the log in the last; the same
    // structure whether the log is shown or not (no jump on toggle).
    expect([...(view?.children ?? [])].map((c) => [...c.classList].join(" "))).toEqual(["steps startup", "logrow"]);
    logButton(el)?.click();
    await vi.waitFor(() => expect(logRow?.querySelector(".bootlog")).not.toBeNull());
    expect(steps?.querySelector(".bootlog")).toBeNull();
    expect(el.shadowRoot?.querySelector(".loading.centred .startup")).toBe(steps);
    const css = (NsbPane as unknown as { styles: { cssText: string } }).styles.cssText;
    expect(css).toMatch(/\.loading\.centred\s*\{[^}]*grid-template-rows:\s*minmax\(0, 1fr\) minmax\(0, auto\) minmax\(0, 1fr\)/);
  });
});

describe("the state view's alignment", () => {
  it("marks_a_view_without_steps_bare_and_one_with_steps_not", async () => {
    const withSteps = await mount(pane());
    const column = withSteps.shadowRoot?.querySelector(".startup");
    expect(column?.querySelector(".st")).not.toBeNull();
    expect(column?.classList.contains("bare")).toBe(false);
    const stopped = await mount(pane({ status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true }, startup: null }));
    const bare = stopped.shadowRoot?.querySelector(".startup");
    expect(bare?.querySelector(".st")).toBeNull();
    expect(bare?.classList.contains("bare")).toBe(true);
    // The message is a block of its own (not a flex row), so it can follow the column's alignment;
    // the geometry itself is checked in a browser: e2e/pane-centre.spec.ts.
    expect(bare?.querySelector(":scope > .msg")?.textContent).toBe("The sandbox is not running.");
  });
});

describe("a stop under way", () => {
  // Stop, Kill, Remove or Recreate asked by the app: the session's end it
  // causes is not a failure (pty.rs session_end).
  it("shows_stopping_never_failed", async () => {
    const el = await mount(pane({ status: { kind: "Stopping" }, startup: null }));
    const chip = el.shadowRoot?.querySelector<HTMLElement>(".ph .chip.state");
    expect(chip?.textContent).toBe("Stopping");
    expect(chip?.classList.contains("e")).toBe(false);
    expect(chip?.title).toBe("The sandbox is stopping");
    expect(el.shadowRoot?.querySelector(".ph .dot")?.classList.contains("e")).toBe(false);
    expect(el.shadowRoot?.textContent).not.toContain("Failed");
    // Its stop view over the terminal (never a black body), no Stopped state view, no new session.
    expect(el.shadowRoot?.querySelector(".startup .head")?.textContent?.trim()).toBe("Stopping goose");
    expect(el.shadowRoot?.querySelector(".startup .foot nsb-button")?.textContent?.trim()).toBe("Show log");
    expect(el.shadowRoot?.querySelector("nsb-terminal")?.active).toBe(false);
  });
});

describe("a stopped sandbox", () => {
  const LIB = "the VM exited (code 1): Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2";

  function stopped(over: Partial<Pane> = {}): Pane {
    return pane({ status: { kind: "Stopped", code: 1, failed: true, reason: LIB, startable: true }, startup: null, ...over });
  }

  it("shows_what_happened_with_start_and_never_a_terminal", async () => {
    ipc.ptyOpens = 0;
    ipc.recreateBlocked = null;
    const el = await mount(stopped());
    await new Promise((r) => setTimeout(r, 20));
    expect(ipc.ptyOpens).toBe(0);
    expect(el.shadowRoot?.querySelector("nsb-terminal")?.active).toBe(false);
    expect(el.shadowRoot?.querySelector(".startup .head")?.textContent?.trim()).toBe("Failed");
    const msg = el.shadowRoot?.querySelector<HTMLElement>(".startup .msg");
    expect(msg?.textContent).toBe("The VM could not start: libkrunfw.5.dylib could not be loaded.");
    expect(msg?.title).toBe(LIB);
    await vi.waitFor(() => expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Start", "Recreate", "Show log", "Close pane"]));
    // The chip: short words, the detail in its tooltip.
    const chip = el.shadowRoot?.querySelector<HTMLElement>(".ph .chip.e");
    expect(chip?.textContent).toBe("Failed");
    expect(chip?.title).toBe(LIB);
    // The menu offers Start, not Reconnect.
    el.shadowRoot?.querySelector<HTMLElement>('button[aria-label="More"]')?.click();
    await el.updateComplete;
    const items = [...(el.shadowRoot?.querySelectorAll('[role="menuitem"]') ?? [])].map((b) => b.textContent?.trim());
    expect(items).toContain("Start");
    expect(items).not.toContain("Reconnect");
  });

  it("a_plain_stop_says_so_and_recreate_follows_its_rule", async () => {
    ipc.recreateBlocked = "No saved request";
    const el = await mount(stopped({ status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true } }));
    expect(el.shadowRoot?.querySelector(".startup .head")?.textContent?.trim()).toBe("Stopped");
    expect(el.shadowRoot?.querySelector(".startup .msg")?.textContent).toBe("The sandbox is not running.");
    expect(el.shadowRoot?.querySelector(".ph .chip")?.textContent).toBe("Stopped");
    await new Promise((r) => setTimeout(r, 10));
    await el.updateComplete;
    expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Start", "Show log", "Close pane"]);
    ipc.recreateBlocked = null;
  });

  it("a_run_that_ended_unseen_is_stopped_with_its_reason", async () => {
    const reason = "It ended without a word: the computer restarted, or its process was killed.";
    const el = await mount(stopped({ status: { kind: "Stopped", code: null, failed: false, reason, startable: true } }));
    expect(el.shadowRoot?.querySelector(".startup .head")?.textContent?.trim()).toBe("Stopped");
    expect(el.shadowRoot?.querySelector(".startup .msg.plain")?.textContent).toBe(reason);
    expect(el.shadowRoot?.querySelector(".ph .chip")?.textContent).toBe("Stopped");
  });

  it("a_sandbox_that_cannot_be_started_again_offers_no_start", async () => {
    ipc.recreateBlocked = null;
    ipc.starts = [];
    // Its project clone is gone (or it never ran): Start would be refused.
    const el = await mount(stopped({ status: { kind: "Stopped", code: 1, failed: true, reason: LIB, startable: false } }));
    await vi.waitFor(() => expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Recreate", "Show log", "Close pane"]));
    expect(button(el, "Recreate")?.getAttribute("variant")).toBe("filled");
    el.shadowRoot?.querySelector<HTMLElement>('button[aria-label="More"]')?.click();
    await el.updateComplete;
    const items = [...(el.shadowRoot?.querySelectorAll('[role="menuitem"]') ?? [])].map((b) => b.textContent?.trim());
    expect(items).not.toContain("Start");
    expect(items).not.toContain("Reconnect");
    await el.start();
    expect(ipc.starts).toEqual([]);
  });

  it("start_runs_the_start_and_shows_its_steps", async () => {
    ipc.starts = [];
    const el = await mount(stopped());
    button(el, "Start")?.click();
    await vi.waitFor(() => expect(ipc.starts).toEqual([7]));
    // The core answers with the start's steps, the first one running.
    const steps = [
      step("admission", "Checking resources", { state: "active", started_ms: NOW }),
      step("image", "Image"),
      step("guest", "Guest boot"),
      step("attach", "Attaching terminal")
    ];
    el.pane = pane({ status: { kind: "Loading", step: "Checking resources" }, startup: { steps } });
    await el.updateComplete;
    expect(rows(el).map((r) => r.getAttribute("data-step"))).toEqual(["admission", "image", "guest", "attach"]);
    expect(el.shadowRoot?.querySelector(".startup .head")?.textContent).toBe("Starting Goose");
    steps[0] = { ...steps[0], state: "done", elapsed_ms: 100 };
    steps[1] = { ...steps[1], state: "active", started_ms: NOW };
    el.pane = pane({ status: { kind: "Loading", step: "Image" }, startup: { steps: [...steps] } });
    await el.updateComplete;
    expect(rows(el).map((r) => r.getAttribute("data-step"))).toHaveLength(4);
    expect(rows(el).findIndex((r) => r.classList.contains("now"))).toBe(1);
  });

  // Start continues the agent's last conversation; its menu starts a new one or opens Conversations.
  it("start_menu_continues_starts_new_or_chooses_a_conversation", async () => {
    ipc.starts = [];
    ipc.freshStarts = [];
    ipc.sessionStarts = [];
    const el = await mount(stopped());
    const menu = () => el.shadowRoot?.querySelector("nsb-menu");
    expect(menu()?.items.map((i) => ("label" in i ? i.label : ""))).toEqual(["Continue last conversation", "New conversation", "Choose conversation"]);
    expect(el.shadowRoot?.querySelector('nsb-button[slot="trigger"]')?.getAttribute("label")).toBe("More ways to start");
    button(el, "Start")?.click();
    await vi.waitFor(() => expect(ipc.starts).toEqual([7]));
    expect(ipc.freshStarts).toEqual([false]);
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
    menu()?.dispatchEvent(new CustomEvent("select", { detail: { value: "new" } }));
    await vi.waitFor(() => expect(ipc.starts).toEqual([7, 7]));
    expect(ipc.freshStarts).toEqual([false, true]);
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
    // Choose conversation: the sheet, for a stopped pane; Resume starts the sandbox on it.
    menu()?.dispatchEvent(new CustomEvent("select", { detail: { value: "choose" } }));
    await el.updateComplete;
    const sheet = el.shadowRoot?.querySelector("nsb-conversations");
    expect(sheet?.open).toBe(true);
    expect(sheet?.stopped).toBe(true);
    sheet?.dispatchEvent(new CustomEvent("nsb-conversation", { detail: { sessionId: "abc" } }));
    await vi.waitFor(() => expect(ipc.starts).toEqual([7, 7, 7]));
    expect(ipc.freshStarts).toEqual([false, true, false]);
    expect(ipc.sessionStarts).toEqual([null, null, "abc"]);
    expect(sheet?.open).toBe(false);
  });

  // The core says which panes can continue (`Pane.resumable`), not the agent's name.
  it("a_pane_that_cannot_continue_offers_no_new_conversation", async () => {
    ipc.recreateBlocked = "No saved request";
    for (const over of [{ resumable: false }, { agent: "aider", resumable: false }]) {
      const el = await mount(stopped(over));
      await new Promise((r) => setTimeout(r, 10));
      await el.updateComplete;
      expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Start", "Show log", "Close pane"]);
      el.remove();
    }
    ipc.recreateBlocked = null;
  });

  it("reconnect_on_a_stopped_sandbox_offers_start_instead", async () => {
    ipc.ptyOpens = 0;
    const el = await mount(stopped());
    noticeStore.reset();
    await el.reconnect();
    expect(ipc.ptyOpens).toBe(0);
    expect(noticeStore.items.length).toBe(1);
    expect(noticeStore.items[0].action?.label).toBe("Start");
  });

  it("recreate_asks_first", async () => {
    ipc.recreates = [];
    ipc.recreateBlocked = null;
    const el = await mount(stopped());
    await vi.waitFor(() => expect(button(el, "Recreate")).not.toBeNull());
    button(el, "Recreate")?.click();
    await el.updateComplete;
    expect((el as unknown as { confirm: { label: string } | null }).confirm?.label).toBe("Recreate");
    expect(ipc.recreates).toEqual([]);
  });

  it("a_damaged_disk_offers_recreate_not_start", async () => {
    ipc.recreateBlocked = null;
    ipc.recreateKeeps = { work: "Clone", disk: "Replaced", headless: false };
    const el = await mount(stopped());
    await vi.waitFor(() => expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Recreate", "Show log", "Close pane"]));
    (el as unknown as { menuOpen: boolean }).menuOpen = true;
    await el.updateComplete;
    const items = [...(el.shadowRoot?.querySelectorAll('[role="menuitem"]') ?? [])].map((b) => b.textContent?.trim());
    expect(items).not.toContain("Start");
    ipc.recreateKeeps = null;
  });

  it("recreate_says_what_it_keeps_for_each_kind_of_sandbox", () => {
    const say = (work: string, disk: string) => recreateBody({ work, disk, headless: false } as RecreateKeeps);
    expect(say("Clone", "Kept")).toMatch(/committed to its branch first.*\.env and node_modules, are not kept.*packages.*stay/);
    expect(say("Clones", "Kept")).toContain("loose files outside the repositories are not kept");
    for (const work of ["Folder", "None"]) expect(say(work, "Kept")).not.toMatch(/branch|\.env/);
    expect(say("None", "New")).toMatch(/packages and other files outside the project are lost/);
    expect(say("Clone", "Replaced")).toMatch(/damaged disk is replaced.*are lost\. The agent's conversations and sign-ins stay/);
    expect(say("Clone", "SetAside")).toMatch(/Its old one is kept in its folder.*only there\. The agent's conversations and sign-ins stay/);
    expect(say("Clone", "SetAside")).not.toMatch(/damaged|lost/);
    // It works on its own disk: what the new one won't have, and a button that says so.
    const loses = { work: "Clone", disk: "Kept", headless: true, loses: "Its last save was X." } as RecreateKeeps;
    expect(recreateBody(loses)).toMatch(/Its last save was X\. The new sandbox works in a clone.*conversations and sign-ins stay\. It runs its saved prompt again/);
    expect(recreateBody(loses)).not.toContain("committed to its branch first");
    expect(recreateBody(loses)).not.toContain("packages");
    // Its disk goes as well: said too.
    expect(recreateBody({ ...loses, disk: "New" })).toMatch(/does not have this\. Installed packages.*are lost too\. The agent's conversations and sign-ins stay/);
    expect(recreateBody({ ...loses, disk: "Replaced" })).toMatch(/does not have this\. Its damaged disk is replaced: installed packages.*are lost too\./);
    expect(recreateBody({ ...loses, disk: "SetAside" })).toMatch(/does not have this\. It gets a new disk\. Its old one is kept/);
    expect([recreateLabel(loses), recreateLabel(loses, "Apply and recreate"), recreateLabel(null)]).toEqual(["Recreate anyway", "Apply and recreate anyway", "Recreate"]);
    expect(recreateBody(null)).toBe("The sandbox stops and is created again from its saved settings.");
  });
});

describe("a new conversation", () => {
  const menuItems = (el: HTMLElement) => [...(el.shadowRoot?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? [])];

  it("the_menu_reopens_a_running_agent_on_a_new_conversation", async () => {
    ipc.newConversations = [];
    const el = await mount(pane({ status: { kind: "Connected" }, startup: null }));
    await vi.waitFor(() => expect(ipc.ptyOpens).toBeGreaterThan(0));
    const before = ipc.ptyOpens;
    el.shadowRoot?.querySelector<HTMLElement>('button[aria-label="More"]')?.click();
    await el.updateComplete;
    expect(menuItems(el).map((b) => b.textContent?.trim())).toEqual(["Reconnect", "New conversation", "Conversations", "Copy output", "Kill"]);
    menuItems(el)
      .find((b) => b.textContent?.trim() === "New conversation")
      ?.click();
    await vi.waitFor(() => expect(ipc.ptyOpens).toBe(before + 1));
    // Asked before the terminal reopens, so that open starts fresh.
    expect(ipc.newConversations).toEqual([7]);
  });

  // Conversations: the sheet; a chosen one is asked for, then the terminal reopens on it.
  it("conversations_reopens_the_agent_on_the_chosen_one", async () => {
    ipc.resumes = [];
    ipc.newConversations = [];
    const el = await mount(pane({ status: { kind: "Connected" }, startup: null }));
    await vi.waitFor(() => expect(ipc.ptyOpens).toBeGreaterThan(0));
    const before = ipc.ptyOpens;
    el.shadowRoot?.querySelector<HTMLElement>('button[aria-label="More"]')?.click();
    await el.updateComplete;
    menuItems(el)
      .find((b) => b.textContent?.trim() === "Conversations")
      ?.click();
    await el.updateComplete;
    const sheet = el.shadowRoot?.querySelector("nsb-conversations");
    expect(sheet?.open).toBe(true);
    expect(sheet?.stopped).toBe(false);
    sheet?.dispatchEvent(new CustomEvent("nsb-conversation", { detail: { sessionId: "s-2" } }));
    await vi.waitFor(() => expect(ipc.ptyOpens).toBe(before + 1));
    expect(ipc.resumes).toEqual([[7, "s-2"]]);
    // New conversation in the sheet is the menu's New conversation.
    sheet?.dispatchEvent(new CustomEvent("nsb-conversation", { detail: { sessionId: null } }));
    await vi.waitFor(() => expect(ipc.ptyOpens).toBe(before + 2));
    expect(ipc.newConversations).toEqual([7]);
  });

  it("is_not_offered_for_aider_a_shell_or_a_stopped_sandbox", async () => {
    // A custom command (`resumable` false although the agent is claude), Aider, a stopped sandbox.
    for (const over of [{ agent: "claude", resumable: false }, { agent: "aider", resumable: false }, { status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true }, startup: null }] as Partial<Pane>[]) {
      const el = await mount(pane({ status: { kind: "Connected" }, startup: null, ...over }));
      el.shadowRoot?.querySelector<HTMLElement>('button[aria-label="More"]')?.click();
      await el.updateComplete;
      expect(menuItems(el).map((b) => b.textContent?.trim())).not.toContain("New conversation");
      expect(menuItems(el).map((b) => b.textContent?.trim())).not.toContain("Conversations");
      // A stopped sandbox keeps the sheet for its Start menu's Choose conversation.
      if (over.resumable === false) expect(el.shadowRoot?.querySelector("nsb-conversations")).toBeNull();
      el.remove();
    }
  });
});

describe("the pane header", () => {
  it("names the pane in Grid, and leaves the name to the tab in Tabs", async () => {
    const el = await mount(pane({ status: { kind: "Connected" }, startup: null }));
    const head = () => el.shadowRoot?.querySelector(".ph");
    expect(head()?.querySelector(".n")).not.toBeNull();
    expect(head()?.querySelector(".m")).not.toBeNull();
    el.tabbed = true;
    await el.updateComplete;
    expect(head()?.querySelector(".n")).toBeNull();
    expect(head()?.querySelector(".m")).toBeNull();
    expect(head()?.querySelector(".dot")).toBeNull();
    // Its actions stay, and the pane is still named for assistive tech.
    expect(head()?.querySelector(".act")).not.toBeNull();
    expect(el.getAttribute("role")).toBe("region");
    expect(el.getAttribute("aria-label")).toMatch(/\S+ \S+/);
  });
});
