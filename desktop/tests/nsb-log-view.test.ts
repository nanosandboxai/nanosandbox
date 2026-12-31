import { describe, expect, it, vi } from "vitest";
import type { LogEvent } from "../src/ipc/bindings/LogEvent";
import type { Pane } from "../src/ipc/bindings/Pane";

const ipc = vi.hoisted(() => ({
  follows: [] as [string, string | null][],
  stops: [] as number[],
  ptyOpens: 0,
  emit: null as ((ev: LogEvent) => void) | null
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    logsFollow: async (sandbox: string, cursor: string | null, onEvent: (ev: LogEvent) => void) => {
      ipc.follows.push([sandbox, cursor]);
      ipc.emit = onEvent;
      return { id: ipc.follows.length };
    },
    logsStop: async (handle: { id: number }) => {
      ipc.stops.push(handle.id);
    },
    ptyOpen: async () => {
      ipc.ptyOpens += 1;
      return { pane_id: 0 };
    },
    onPtyExit: async () => () => {}
  };
});

const { NsbPane } = await import("../src/components/nsb-pane");
const { canFollowLogs } = await import("../src/panes");

function pane(over: Partial<Pane> = {}): Pane {
  return {
    id: 3,
    sandbox: "codex-autorefactor",
    agent: "codex",
    display_name: null,
    model: null,
    project_id: null, folders: [], project: null,
    branch: null,
    folder: false,
    mode: "Headless",
    status: { kind: "Loading", step: "Attaching terminal" },
    startup: null,
    stopping: null,
    resumable: false,
    ...over
  };
}

async function mount(p: Pane) {
  ipc.follows = [];
  ipc.stops = [];
  ipc.ptyOpens = 0;
  const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
  el.pane = p;
  document.body.append(el);
  await el.updateComplete;
  return el;
}

const logView = (el: HTMLElement) => el.shadowRoot?.querySelector("nsb-log-view") ?? null;

describe("headless panes", () => {
  it("follow_only_once_the_sandbox_exists", () => {
    expect(canFollowLogs({ kind: "Loading", step: "Booting microVM" })).toBe(false);
    expect(canFollowLogs({ kind: "Loading", step: "Waiting for runtime" })).toBe(false);
    expect(canFollowLogs({ kind: "Loading", step: "Attaching terminal" })).toBe(true);
    expect(canFollowLogs({ kind: "Exited", code: 0 })).toBe(true);
    expect(canFollowLogs({ kind: "Error", msg: "x" })).toBe(true);
  });

  it("headless_pane_follows_logs_read_only", async () => {
    const el = await mount(pane());
    const view = logView(el);
    expect(view).not.toBeNull();
    expect(el.shadowRoot?.querySelector("nsb-terminal")).toBeNull();
    await vi.waitFor(() => expect(ipc.follows).toEqual([["codex-autorefactor", null]]));
    expect(ipc.ptyOpens).toBe(0);
    // No "starting" overlay or chip once the log view shows.
    expect(el.shadowRoot?.querySelector(".loading")).toBeNull();
    expect(el.shadowRoot?.textContent).not.toContain("starting");

    ipc.emit?.({ kind: "Line", line: { cursor: "7", timestamp_ms: 0, source: "stdout", data: "cargo test --workspace" } });
    await vi.waitFor(() => expect(view?.shadowRoot?.textContent).toContain("cargo test --workspace"));
    expect(view?.shadowRoot?.querySelector('[role="log"]')?.getAttribute("aria-label")).toContain("read-only");
    // Read-only: typed text goes nowhere.
    el.sendText("hello");

    // Hidden → the stream stops; shown again → it resumes after the last line.
    el.hidden = true;
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.stops).toEqual([1]));
    el.hidden = false;
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.follows.at(-1)).toEqual(["codex-autorefactor", "7"]));

    // Killed (the pane is removed) → stopped.
    el.remove();
    await vi.waitFor(() => expect(ipc.stops).toEqual([1, 2]));
  });

  it("a_pane_waiting_for_its_agent_does_not_follow_yet", async () => {
    const el = await mount(pane({ status: { kind: "Loading", step: "Booting microVM" } }));
    await el.updateComplete;
    expect(ipc.follows).toEqual([]);
    expect(el.shadowRoot?.querySelector(".loading")).not.toBeNull();
    el.remove();
  });

  it("a_pane_switched_to_headless_replaces_its_terminal", async () => {
    // A recreated (imported) sandbox has no exec channel: its pane turns headless.
    const el = await mount(pane({ mode: "Interactive", status: { kind: "Connected" } }));
    expect(el.shadowRoot?.querySelector("nsb-terminal")).not.toBeNull();
    el.pane = pane({ mode: "Headless", status: { kind: "Loading", step: "Attaching terminal" } });
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-terminal")).toBeNull();
    expect(logView(el)).not.toBeNull();
    await vi.waitFor(() => expect(ipc.follows.length).toBe(1));
    el.remove();
  });
});
