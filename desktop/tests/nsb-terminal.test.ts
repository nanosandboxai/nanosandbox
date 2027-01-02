import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { PtyExit } from "../src/ipc/bindings/PtyExit";

// A stand-in for xterm.js: happy-dom has no canvas/WebGL, and these tests are
// about the pane's wiring (IPC, flow control, URL detection), not rendering.
const xterm = vi.hoisted(() => {
  class FakeTerminal {
    static last: FakeTerminal | null = null;
    cols = 80;
    rows = 24;
    written: (string | Uint8Array)[] = [];
    unicode = { activeVersion: "6" };
    options: Record<string, unknown> = {};
    buffer = {
      active: {
        type: "normal" as "normal" | "alternate",
        length: 2,
        getLine: (i: number) => ({ translateToString: () => ["hello", "world   "][i] ?? "" })
      }
    };
    dataHandler: ((s: string) => void) | null = null;
    binaryHandler: ((s: string) => void) | null = null;
    disposed = false;
    resets = 0;
    reset() {
      this.resets++;
    }
    constructor(opts: Record<string, unknown> = {}) {
      this.options = { ...opts };
      FakeTerminal.last = this;
    }
    loadAddon(addon: { activate?: (t: FakeTerminal) => void }) {
      addon.activate?.(this);
    }
    open() {}
    focus() {}
    write(data: string | Uint8Array, cb?: () => void) {
      this.written.push(data);
      cb?.();
    }
    onData(h: (s: string) => void) {
      this.dataHandler = h;
    }
    onBinary(h: (s: string) => void) {
      this.binaryHandler = h;
    }
    dispose() {
      this.disposed = true;
    }
  }
  class Addon {
    activate() {}
    fit() {}
    onContextLoss() {}
    dispose() {}
  }
  return { FakeTerminal, Addon };
});

vi.mock("@xterm/xterm", () => ({ Terminal: xterm.FakeTerminal }));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: xterm.Addon }));
vi.mock("@xterm/addon-unicode11", () => ({ Unicode11Addon: xterm.Addon }));
vi.mock("@xterm/addon-web-links", () => ({ WebLinksAddon: xterm.Addon }));
vi.mock("@xterm/addon-webgl", () => ({ WebglAddon: xterm.Addon }));
vi.mock("@xterm/xterm/css/xterm.css?inline", () => ({ default: "" }));

const opener = vi.hoisted(() => ({ opened: [] as string[] }));
vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: async (url: string) => {
    opener.opened.push(url);
  }
}));

const ipc = vi.hoisted(() => ({
  opened: [] as { paneId: number; sandbox: string; cols: number; rows: number }[],
  onData: null as ((b: Uint8Array) => void) | null,
  onExit: null as ((e: PtyExit) => void) | null,
  inputs: [] as number[][],
  resizes: [] as [number, number][],
  acks: [] as number[],
  closed: [] as number[],
  /** When set, ptyOpen waits for this promise (an open in flight). */
  gate: null as Promise<void> | null,
  /** When set, ptyOpen rejects with it. */
  openError: null as { code: string; message: string } | null,
  /** The agent the session starts (`PtyHandle.agent`; null: a login shell). */
  agent: null as string | null,
  /** The agent continues its last conversation (`PtyHandle.resumed`). */
  resumed: false,
  /** It only may continue (`PtyHandle.resume_uncertain`: Goose). */
  uncertain: false,
  /** It opens a conversation chosen in Conversations (`PtyHandle.resumed_by_id`). */
  byId: false,
  /** `pane_new_conversation` calls. */
  newConversations: [] as number[]
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    ptyOpen: async (paneId: number, sandbox: string, cols: number, rows: number, onData: (b: Uint8Array) => void) => {
      ipc.opened.push({ paneId, sandbox, cols, rows });
      ipc.onData = onData;
      if (ipc.gate) await ipc.gate;
      if (ipc.openError) throw ipc.openError;
      return { pane_id: paneId, agent: ipc.agent, resumed: ipc.resumed, resume_uncertain: ipc.uncertain, resumed_by_id: ipc.byId };
    },
    paneNewConversation: async (id: number) => {
      ipc.newConversations.push(id);
    },
    ptyInput: async (_paneId: number, data: Uint8Array) => {
      ipc.inputs.push(Array.from(data));
    },
    ptyAck: async (_paneId: number, total: number) => {
      ipc.acks.push(total);
    },
    ptyClose: async (paneId: number) => {
      ipc.closed.push(paneId);
    },
    ptyResize: async (_paneId: number, cols: number, rows: number) => {
      ipc.resizes.push([cols, rows]);
    },
    onPtyExit: async (cb: (e: PtyExit) => void) => {
      ipc.onExit = cb;
      return () => {};
    }
  };
});

const { NsbPane, canOpenTerminal, loadingSteps, paneStatusText, shortId } = await import("../src/components/nsb-pane");
const { paneStatusDetail } = await import("../src/panes");
const { AckBatcher, AuthUrlScanner } = await import("../src/components/nsb-terminal");
const { noticeHeading, noticeStore } = await import("../src/notices");

const enc = new TextEncoder();

/** Deliver output on the open pane's channel. */
function feed(bytes: Uint8Array): void {
  const onData = ipc.onData;
  if (!onData) throw new Error("no pane is open");
  onData(bytes);
}

let nextId = 100;

function paneFixture(sandbox: string): Pane {
  return {
    id: ++nextId,
    sandbox,
    agent: "claude",
    display_name: null,
    model: "opus-4",
    project_id: null, folders: [], project: null,
    branch: "nanosb/a3f9c1",
    folder: false,
    mode: "Interactive",
    status: { kind: "Connected" },
    startup: null,
    stopping: null,
    resumable: true
  };
}

async function mountPane(sandbox = "claude-a"): Promise<InstanceType<typeof NsbPane>> {
  ipc.onData = null;
  const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
  el.pane = paneFixture(sandbox);
  document.body.append(el);
  await el.updateComplete;
  await vi.waitFor(() => expect(ipc.onData).not.toBeNull());
  return el;
}

function lastTerm(): InstanceType<typeof xterm.FakeTerminal> {
  const t = xterm.FakeTerminal.last;
  if (!t) throw new Error("no terminal");
  return t;
}

function writtenText(): string {
  const dec = new TextDecoder();
  return lastTerm()
    .written.map((w) => (typeof w === "string" ? w : dec.decode(w)))
    .join("");
}

/** Let pending promise callbacks run. */
const tick = () => new Promise((r) => setTimeout(r, 0));

function paneText(el: HTMLElement): string {
  return (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
}

describe("restored panes", () => {
  it("only_connect_when_the_runtime_answered_and_the_sandbox_lives", () => {
    expect(canOpenTerminal({ kind: "Loading", step: "Waiting for runtime" })).toBe(false);
    expect(canOpenTerminal({ kind: "Loading", step: "Reattaching terminal" })).toBe(true);
    expect(canOpenTerminal({ kind: "Loading", step: "Attaching terminal" })).toBe(true);
    // An agent still being created has no terminal to open yet.
    expect(canOpenTerminal({ kind: "Loading", step: "Cloning project" })).toBe(false);
    expect(canOpenTerminal({ kind: "Loading", step: "Booting microVM" })).toBe(false);
    expect(canOpenTerminal({ kind: "Exited", code: 0 })).toBe(false);
    expect(canOpenTerminal({ kind: "Connected" })).toBe(true);
    expect(canOpenTerminal({ kind: "Error", msg: "x" })).toBe(true);
  });

  it("waits_for_the_runtime_then_reattaches_once", async () => {
    ipc.onData = null;
    ipc.opened = [];
    const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
    const p = paneFixture("claude-r");
    el.pane = { ...p, status: { kind: "Loading", step: "Waiting for runtime" } };
    document.body.append(el);
    await el.updateComplete;
    await tick();
    await tick();
    expect(ipc.opened).toEqual([]);
    expect(paneText(el)).toContain("Waiting for runtime");

    el.pane = { ...p, status: { kind: "Loading", step: "Reattaching terminal" } };
    await el.updateComplete;
    await vi.waitFor(() => expect(ipc.opened).toHaveLength(1));
    // Later status changes do not open a second session.
    el.pane = { ...p, status: { kind: "Connected" } };
    await el.updateComplete;
    await tick();
    expect(ipc.opened).toHaveLength(1);
    el.remove();
  });

  it("an_exited_sandbox_never_opens_but_reconnect_does", async () => {
    ipc.onData = null;
    ipc.opened = [];
    const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
    el.pane = { ...paneFixture("claude-x"), status: { kind: "Exited", code: 1 } };
    document.body.append(el);
    await el.updateComplete;
    await tick();
    await tick();
    expect(ipc.opened).toEqual([]);
    expect(paneText(el)).toContain("Exited 1");
    await el.reconnect();
    expect(ipc.opened).toHaveLength(1);
    el.remove();
  });
});

describe("nsb-terminal", () => {
  it("opens_a_session_and_writes_output_bytes", async () => {
    const el = await mountPane();
    expect(ipc.opened.at(-1)).toMatchObject({ sandbox: "claude-a", cols: 80, rows: 24 });
    feed(enc.encode("hello ─"));
    const term = xterm.FakeTerminal.last;
    expect(term?.written.at(-1)).toEqual(enc.encode("hello ─"));
    el.remove();
  });

  it("applies_terminal_settings_to_new_and_open_terminals", async () => {
    const { resetSettingsForTests, defaultSettings, SETTINGS_EVENT } = await import("../src/settings");
    const base = defaultSettings();
    resetSettingsForTests({ ...base, terminal: { font_size: 14, scrollback: 20000, cursor_style: "bar", cursor_blink: false } });
    const el = await mountPane();
    expect(lastTerm().options).toMatchObject({ fontSize: 14, scrollback: 20000, cursorStyle: "bar", cursorBlink: false });
    const next = { ...base, terminal: { font_size: 18, scrollback: 1000, cursor_style: "underline" as const, cursor_blink: true } };
    resetSettingsForTests(next);
    window.dispatchEvent(new CustomEvent(SETTINGS_EVENT, { detail: next }));
    expect(lastTerm().options).toMatchObject({ fontSize: 18, scrollback: 1000, cursorStyle: "underline", cursorBlink: true });
    el.remove();
    resetSettingsForTests();
  });

  it("sends_keystrokes_as_utf8_and_binary_as_bytes", async () => {
    ipc.inputs = [];
    const el = await mountPane();
    const term = xterm.FakeTerminal.last;
    term?.dataHandler?.("é\r");
    term?.binaryHandler?.("\x80\xff");
    await vi.waitFor(() => expect(ipc.inputs).toHaveLength(2));
    expect(ipc.inputs[0]).toEqual([0xc3, 0xa9, 0x0d]);
    expect(ipc.inputs[1]).toEqual([0x80, 0xff]);
    el.remove();
  });

  it("offers_a_detected_sign_in_link_through_notify", async () => {
    opener.opened = [];
    noticeStore.reset();
    const el = await mountPane();
    feed(enc.encode("Open https://claude.ai/oauth/authorize?code=true to sign in\r\n"));
    await vi.waitFor(() => expect(noticeStore.items).toHaveLength(1));
    const n = noticeStore.items[0];
    // The agent is the card's chip and the URL its link line (the toast shows both too).
    expect(n).toMatchObject({ tone: "info", title: "Sign-in link detected", link: "https://claude.ai/oauth/authorize?code=true", source: "pane" });
    expect(n.detail).toBeUndefined();
    expect(noticeHeading(n)).toBe(n.subject ? `Sign-in link detected · ${n.subject}` : "Sign-in link detected");
    // The pane draws no toast of its own: the shell's toaster shows it.
    expect(el.shadowRoot?.querySelector("nsb-toast")).toBeNull();
    expect(n.action?.label).toBe("Open in browser");
    n.action?.run();
    await vi.waitFor(() => expect(opener.opened).toEqual(["https://claude.ai/oauth/authorize?code=true"]));
    el.remove();
  });

  it("closes_the_session_on_removal_but_not_after_exit", async () => {
    ipc.closed = [];
    const el = await mountPane();
    const paneId = ipc.opened.at(-1)?.paneId ?? -1;
    ipc.onExit?.({ pane_id: paneId + 1000, code: 1, error: null, bytes: 0, stopped: false }); // another pane: ignored
    el.remove();
    await tick();
    expect(ipc.closed).toEqual([paneId]);

    const el2 = await mountPane();
    const id2 = ipc.opened.at(-1)?.paneId ?? -1;
    ipc.onExit?.({ pane_id: id2, code: 3, error: null, bytes: 0, stopped: false });
    expect(writtenText()).toContain("[process exited with code 3]");
    el2.remove();
    await tick();
    expect(ipc.closed).toEqual([paneId]); // an ended session is not closed again
  });

  it("moving_the_terminal_keeps_its_session", async () => {
    ipc.closed = [];
    const el = await mountPane();
    const other = document.createElement("div");
    document.body.append(other);
    other.append(el); // re-insert in the same task
    await tick();
    expect(ipc.closed).toEqual([]);
    expect(lastTerm().disposed).toBe(false);
    el.remove();
    other.remove();
    await tick();
    expect(ipc.closed).toHaveLength(1);
  });

  // Ruling 2a: keystrokes typed while pty_open is in flight are sent after it.
  it("keystrokes_typed_before_open_are_sent_after_it_in_order", async () => {
    ipc.inputs = [];
    let release = () => {};
    ipc.gate = new Promise<void>((r) => (release = r));
    const el = await mountPane();
    lastTerm().dataHandler?.("ab");
    lastTerm().dataHandler?.("c\r");
    await tick();
    expect(ipc.inputs).toEqual([]);
    release();
    ipc.gate = null;
    await vi.waitFor(() => expect(ipc.inputs).toEqual([[0x61, 0x62, 0x63, 0x0d]]));
    lastTerm().dataHandler?.("d");
    await vi.waitFor(() => expect(ipc.inputs).toHaveLength(2));
    el.remove();
  });

  // Ruling 2a: a resize during the open is applied once it resolves.
  it("a_resize_during_open_is_applied_after_it", async () => {
    ipc.resizes = [];
    let release = () => {};
    ipc.gate = new Promise<void>((r) => (release = r));
    const el = await mountPane();
    expect(ipc.opened.at(-1)).toMatchObject({ cols: 80, rows: 24 });
    const term = lastTerm();
    term.cols = 120;
    term.rows = 40;
    const terminal = el.shadowRoot?.querySelector("nsb-terminal") as unknown as { scheduleResize(): void };
    terminal.scheduleResize();
    await new Promise((r) => setTimeout(r, 80)); // past the debounce
    expect(ipc.resizes).toEqual([]);
    release();
    ipc.gate = null;
    await vi.waitFor(() => expect(ipc.resizes).toEqual([[120, 40]]));
    el.remove();
  });

  // Ruling 2d: an exit before pty_open resolves leaves the pane exited.
  it("an_exit_before_open_resolves_leaves_the_pane_exited", async () => {
    ipc.inputs = [];
    ipc.closed = [];
    let release = () => {};
    ipc.gate = new Promise<void>((r) => (release = r));
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const el = await mountPane();
    const paneId = ipc.opened.at(-1)?.paneId ?? -1;
    ipc.onExit?.({ pane_id: paneId, code: 0, error: null, bytes: 0, stopped: false });
    release();
    ipc.gate = null;
    await tick();
    lastTerm().dataHandler?.("x");
    await tick();
    expect(ipc.inputs).toEqual([]);
    expect(writtenText()).toContain("[process exited with code 0]");
    el.remove();
    await tick();
    expect(ipc.closed).toEqual([]);
    expect(warn).not.toHaveBeenCalled();
    warn.mockRestore();
  });

  // Ruling 2d: the exit line follows every byte sent before the exit.
  it("the_exit_line_renders_after_output_sent_before_it", async () => {
    const el = await mountPane();
    const paneId = ipc.opened.at(-1)?.paneId ?? -1;
    feed(enc.encode("12345"));
    ipc.onExit?.({ pane_id: paneId, code: 7, error: null, bytes: 10, stopped: false });
    expect(writtenText()).not.toContain("[process");
    feed(enc.encode("67890"));
    expect(writtenText()).toMatch(/1234567890\r\n.*\[process exited with code 7\]/);
    el.remove();
  });

  // Ruling 2b: a writer-thread failure arrives as PtyExit.error and is shown.
  it("a_writer_failure_is_shown_in_the_exit_line", async () => {
    const el = await mountPane();
    const paneId = ipc.opened.at(-1)?.paneId ?? -1;
    ipc.onExit?.({ pane_id: paneId, code: null, error: "terminal input failed: broken pipe", bytes: 0, stopped: false });
    expect(writtenText()).toContain("[process disconnected: terminal input failed: broken pipe]");
    el.remove();
  });

  // A session ended by its sandbox's stop (asked by the app, or seen by the
  // core): a plain line, no error, and nothing to reconnect.
  it("a_stopped_sandbox_ends_the_session_with_a_plain_line", async () => {
    const el = await mountPane();
    const paneId = ipc.opened.at(-1)?.paneId ?? -1;
    const opens = () => ipc.opened.filter((o) => o.paneId === paneId).length;
    ipc.onExit?.({ pane_id: paneId, code: null, error: "stream closed", bytes: 0, stopped: true });
    expect(writtenText()).toContain("[sandbox stopped]");
    expect(writtenText()).not.toContain("disconnected");
    expect(writtenText()).not.toContain("stream closed");
    window.dispatchEvent(new Event("nsb-runtime-restarted"));
    await tick();
    expect(opens()).toBe(1);
    el.remove();
  });

  it("a_session_cut_by_a_runtime_restart_reopens_when_it_answers_again", async () => {
    const el = await mountPane();
    const paneId = ipc.opened.at(-1)?.paneId ?? -1;
    const opens = () => ipc.opened.filter((o) => o.paneId === paneId).length;
    // A clean exit is not reopened.
    ipc.onExit?.({ pane_id: paneId, code: 0, error: null, bytes: 0, stopped: false });
    window.dispatchEvent(new Event("nsb-runtime-restarted"));
    await tick();
    expect(opens()).toBe(1);
    // A stream lost without an exit status is.
    ipc.onExit?.({ pane_id: paneId, code: null, error: "connection reset by peer", bytes: 0, stopped: false });
    window.dispatchEvent(new Event("nsb-runtime-restarted"));
    await vi.waitFor(() => expect(opens()).toBe(2));
    expect(writtenText()).toContain("[reconnecting…]");
    // Once reopened, a further restart event does nothing.
    window.dispatchEvent(new Event("nsb-runtime-restarted"));
    await tick();
    expect(opens()).toBe(2);
    el.remove();
  });

  it("a_sandbox_that_is_not_running_is_said_so_and_not_reopened_by_a_runtime_restart", async () => {
    ipc.openError = { code: "Conflict", message: "claude-b is not running: its terminal opens only while it runs" };
    try {
      const el = await mountPane("claude-b");
      const paneId = ipc.opened.at(-1)?.paneId ?? -1;
      const opens = () => ipc.opened.filter((o) => o.paneId === paneId).length;
      await vi.waitFor(() => expect(writtenText()).toContain("claude-b is not running: its terminal opens only while it runs."));
      expect(writtenText()).not.toContain("could not be reached");
      window.dispatchEvent(new Event("nsb-runtime-restarted"));
      await tick();
      expect(opens()).toBe(1);
      el.remove();
      // The helper's own socket failing is a lost session: a restart reopens it.
      ipc.openError = { code: "RuntimeUnavailable", message: "connect failed: helper.sock" };
      const again = await mountPane("claude-c");
      const id = ipc.opened.at(-1)?.paneId ?? -1;
      await tick();
      ipc.openError = null;
      window.dispatchEvent(new Event("nsb-runtime-restarted"));
      await vi.waitFor(() => expect(ipc.opened.filter((o) => o.paneId === id).length).toBe(2));
      again.remove();
    } finally {
      ipc.openError = null;
    }
  });

  it("acks_the_cumulative_rendered_total", async () => {
    ipc.acks = [];
    const el = await mountPane();
    feed(new Uint8Array(300 * 1024));
    feed(new Uint8Array(10));
    await vi.waitFor(() => expect(ipc.acks).toEqual([300 * 1024, 300 * 1024 + 10]));
    el.remove();
  });

  it("copies_the_buffer_text", async () => {
    const el = await mountPane();
    const writes: string[] = [];
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: async (t: string) => void writes.push(t) }
    });
    await el.copy();
    expect(writes).toEqual(["hello\nworld"]);
    el.remove();
  });

  it("renders_the_sketch_header", async () => {
    const el = await mountPane("nanosb-claude-1");
    const text = paneText(el);
    expect(text).toContain("claude");
    expect(text).toContain("a3f9c1");
    expect(text).toContain("nanosb/a3f9c1");
    expect(text).toContain("opus-4");
    expect(el.shadowRoot?.querySelectorAll(".act button")).toHaveLength(3);
    el.remove();
  });

  // Sketch screen 1 `.ph`: dot, bold agent, mono id, violet branch chip, model chip, Zoom / Hide / More icons.
  it("header_has_the_sketch_branch_and_model_chips", async () => {
    const el = await mountPane("claude-a3f9c1");
    const root = el.shadowRoot;
    expect(root?.querySelector(".ph .dot")?.className).toBe("dot ");
    expect(root?.querySelector(".ph .n")?.textContent).toBe("claude");
    expect(root?.querySelector(".ph .m")?.textContent).toBe("a3f9c1");
    expect(root?.querySelector(".ph .chip.br")?.textContent).toBe("nanosb/a3f9c1");
    expect([...(root?.querySelectorAll(".ph .chip:not(.br)") ?? [])].map((c) => c.textContent)).toEqual(["opus-4"]);
    const acts = [...(root?.querySelectorAll(".act button") ?? [])];
    expect(acts.map((b) => [b.getAttribute("aria-label"), b.classList.contains("ib"), b.querySelector("svg.i") !== null, b.textContent?.trim()])).toEqual([
      ["Zoom", true, true, ""],
      ["Hide", true, true, ""],
      ["More", true, true, ""]
    ]);
    el.remove();
  });

  // Sketch: the loading pane lists done (check, green), current (spinner, amber), pending (ring) steps.
  it("loading_pane_lists_its_steps_and_only_the_more_action", async () => {
    const el = await mountPane("goose-c41d08");
    const base = el.pane;
    if (!base) throw new Error("no pane");
    for (const step of ["Pulled image goose:1.12 (cached)", "Cloned project → nanosb/c41d08", "Booting microVM… 1.4s"]) {
      el.pane = { ...base, status: { kind: "Loading", step } };
      await el.updateComplete;
    }
    const root = el.shadowRoot;
    const steps = [...(root?.querySelectorAll(".steps div") ?? [])].map((d) => [
      d.className,
      d.querySelector("svg.i") ? "icon" : d.querySelector("nsb-progress[circular]") ? "spinner" : "none",
      d.textContent?.trim()
    ]);
    expect(steps).toEqual([
      ["done", "icon", "Pulled image goose:1.12 (cached)"],
      ["done", "icon", "Cloned project → nanosb/c41d08"],
      ["now", "spinner", "Booting microVM… 1.4s"],
      ["pending", "icon", "Attaching terminal"]
    ]);
    expect(root?.querySelector(".ph .dot")?.className).toBe("dot w");
    expect([...(root?.querySelectorAll(".ph .chip") ?? [])].map((c) => c.textContent)).toEqual(["Starting"]);
    expect([...(root?.querySelectorAll(".act button") ?? [])].map((b) => b.getAttribute("aria-label"))).toEqual(["More"]);
    // Connected: the step list goes away and the terminal shows.
    el.pane = { ...base, status: { kind: "Connected" } };
    await el.updateComplete;
    expect(root?.querySelector(".steps")).toBeNull();
    expect(el.steps).toEqual([]);
    el.remove();
  });

  it("headless_exited_pane_shows_the_headless_chip_and_an_idle_dot", async () => {
    const el = await mountPane("opencode-91aa4e");
    const base = el.pane;
    if (!base) throw new Error("no pane");
    el.pane = { ...base, agent: "opencode", branch: null, model: null, mode: "Headless", status: { kind: "Exited", code: 0 } };
    await el.updateComplete;
    const root = el.shadowRoot;
    expect(root?.querySelector(".ph .m")?.textContent).toBe("91aa4e");
    expect(root?.querySelector(".ph .dot")?.className).toBe("dot i");
    expect([...(root?.querySelectorAll(".ph .chip") ?? [])].map((c) => c.textContent)).toEqual(["headless"]);
    el.remove();
  });
});

describe("AckBatcher", () => {
  it("batches_until_the_threshold_or_the_timer", async () => {
    const sent: number[] = [];
    const acks = new AckBatcher((n) => sent.push(n), 100, 5);
    acks.add(40);
    acks.add(40);
    expect(sent).toEqual([]);
    acks.add(40);
    expect(sent).toEqual([120]);
    acks.add(7);
    await vi.waitFor(() => expect(sent).toEqual([120, 127]));
    acks.dispose();
  });

  // Ruling 2c: totals are cumulative, so losing one ack loses nothing.
  it("acks_are_cumulative_so_a_lost_ack_is_repaired", () => {
    const sent: number[] = [];
    let drop = true;
    const acks = new AckBatcher((n) => {
      if (drop) drop = false; // the first ack is lost in transit
      else sent.push(n);
    }, 10, 1000);
    acks.add(10);
    acks.add(10);
    expect(sent).toEqual([20]); // covers the lost 10 as well
    acks.reset();
    acks.add(10);
    expect(sent).toEqual([20, 10]); // a new session counts from 0
    acks.dispose();
  });
});

describe("AuthUrlScanner", () => {
  it("decodes_utf8_split_across_chunks_and_reports_each_host_once", () => {
    const s = new AuthUrlScanner();
    const bytes = enc.encode("─ https://claude.ai/oauth/authorize?code=1 ─\r\n");
    expect(s.scan(bytes.slice(0, 2))).toEqual([]);
    expect(s.scan(bytes.slice(2))).toEqual(["https://claude.ai/oauth/authorize?code=1"]);
    expect(s.scan(enc.encode("again https://claude.ai/oauth/authorize?code=2 \r\n"))).toEqual([]);
  });

  it("ignores_links_that_are_not_sign_in_links", () => {
    expect(new AuthUrlScanner().scan(enc.encode("see https://example.com/a?b=c now"))).toEqual([]);
  });
});

describe("pane header helpers", () => {
  it("describes_each_status", () => {
    // Short state words only: never a (cut-off) message.
    expect(paneStatusText({ kind: "Connected" })).toBe("Live");
    expect(paneStatusText({ kind: "Exited", code: 0 })).toBe("Exited 0");
    expect(paneStatusText({ kind: "Exited", code: null })).toBe("Disconnected");
    expect(paneStatusText({ kind: "Error", msg: "no sandbox" })).toBe("Failed");
    expect(paneStatusText({ kind: "Loading", step: "Booting microVM" })).toBe("Starting");
    expect(paneStatusText({ kind: "Stopped", code: 0, failed: false, reason: null, startable: true })).toBe("Stopped");
    expect(paneStatusText({ kind: "Stopped", code: 1, failed: true, reason: "x", startable: true })).toBe("Failed");
    // The detail is the tooltip's.
    expect(paneStatusDetail({ kind: "Error", msg: "no sandbox" })).toBe("no sandbox");
    expect(paneStatusDetail({ kind: "Loading", step: "Booting microVM" })).toBe("Booting microVM");
    expect(paneStatusDetail({ kind: "Stopped", code: 1, failed: true, reason: "the VM exited (code 1)", startable: true })).toBe("the VM exited (code 1)");
    expect(paneStatusDetail({ kind: "Stopped", code: 0, failed: false, reason: null, startable: true })).toBe("The sandbox stopped (exit code 0)");
  });

  it("derives_the_short_id_from_the_branch", () => {
    expect(shortId({ sandbox: "nanosb-claude-1", branch: "nanosb/a3f9c1" })).toBe("a3f9c1");
    expect(shortId({ sandbox: "nanosb-claude-1", branch: "feature/x" })).toBe("nanosb-claude-1");
    expect(shortId({ sandbox: "sb", branch: null })).toBe("sb");
    // Without a nanosb/ branch, the agent prefix of the sandbox name is dropped.
    expect(shortId({ sandbox: "opencode-91aa4e", branch: null, agent: "opencode" })).toBe("91aa4e");
    expect(shortId({ sandbox: "opencode", branch: null, agent: "opencode" })).toBe("opencode");
  });

  it("lists_loading_steps_with_attach_pending", () => {
    expect(loadingSteps(["a", "b"], "b")).toEqual([
      { label: "a", state: "done" },
      { label: "b", state: "now" },
      { label: "Attaching terminal", state: "pending" }
    ]);
    expect(loadingSteps([], "Attaching terminal")).toEqual([{ label: "Attaching terminal", state: "now" }]);
    expect(loadingSteps([], "Waiting for runtime")).toEqual([{ label: "Waiting for runtime", state: "now" }]);
  });
});

describe("a pane whose sandbox runs again", () => {
  const RIS = "\x1bc";

  it("a_started_sandbox_gets_a_clean_terminal", async () => {
    const el = await mountPane("claude-fresh");
    const term = lastTerm();
    const opens = () => ipc.opened.filter((o) => o.sandbox === "claude-fresh").length;
    expect(opens()).toBe(1);
    feed(new TextEncoder().encode("old agent screen"));
    // Stop, then Start: the pane goes Stopped, through its start-up steps, and attaches again.
    el.pane = { ...el.pane!, status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true } };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Starting sandbox" } };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" } };
    await el.updateComplete;
    await vi.waitFor(() => expect(opens()).toBe(2));
    // A full reset, queued after the old output, then nothing of a plain reconnect.
    const text = writtenText();
    expect(text.indexOf(RIS)).toBeGreaterThan(text.indexOf("old agent screen"));
    expect(text).not.toContain("[reconnecting…]");
    expect(text).not.toContain("\x1b[!p");
    expect(term.resets).toBe(0);
    el.remove();
  });

  it("a_reattach_without_a_new_run_keeps_the_terminal", async () => {
    const el = await mountPane("claude-reattach");
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Reattaching terminal" } };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Connected" } };
    await el.updateComplete;
    await tick();
    expect(writtenText()).not.toContain(RIS);
    el.remove();
  });

  it("a_plain_reconnect_keeps_the_scrollback_and_resets_the_modes", async () => {
    const el = await mountPane("claude-keep");
    const term = lastTerm();
    await el.reconnect();
    const text = writtenText();
    expect(text).not.toContain(RIS);
    // Mouse and focus reporting off, then a soft reset, before the note.
    expect(text).toContain("\x1b[?1000l");
    expect(text).toContain("\x1b[?1004l");
    expect(text.indexOf("\x1b[!p")).toBeLessThan(text.indexOf("[reconnecting…]"));
    // From the normal screen it does not leave the alternate one (that would move the cursor to the top).
    expect(text).not.toContain("\x1b[?1049l");
    term.buffer.active.type = "alternate";
    await el.reconnect();
    expect(writtenText()).toContain("\x1b[?1049l");
    el.remove();
  });
});

// Every open of an agent pane starts the agent anew: the pane keeps its
// start-up view over the terminal, with "Starting <agent>" and the agent's
// latest line, until the agent is ready (desktop/src/agent-ready.ts).
describe("the agent is ready before its terminal shows", () => {
  const overlay = (el: HTMLElement) => el.shadowRoot?.querySelector(".loading") ?? null;
  const agentStep = (el: HTMLElement) => el.shadowRoot?.querySelector('.st[data-step="agent-ready"]') ?? null;
  const opensOf = (sandbox: string) => ipc.opened.filter((o) => o.sandbox === sandbox).length;

  /** The session opened (`opens` in all): the pane connects, the agent starts, then enters its full-screen UI. */
  async function agentStarts(el: InstanceType<typeof NsbPane>, sandbox: string, opens: number, during?: () => void): Promise<void> {
    await vi.waitFor(() => expect(opensOf(sandbox)).toBe(opens));
    el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
    await el.updateComplete;
    feed(enc.encode("Starting background server...\r\n"));
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    expect(overlay(el)).not.toBeNull();
    expect(agentStep(el)?.textContent).toContain("Starting Codex");
    await vi.waitFor(() => expect(agentStep(el)?.textContent).toContain("Starting background server..."));
    during?.();
    // The session is attached the whole time: keystrokes pass through.
    const before = ipc.inputs.length;
    lastTerm().dataHandler?.("y");
    await tick();
    expect(ipc.inputs.length).toBe(before + 1);
    feed(enc.encode("\x1b[?1049h\x1b[HCodex"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  }

  function mountAt(sandbox: string, status: Pane["status"], startup: Pane["startup"] = null, agent: string | null = "codex"): InstanceType<typeof NsbPane> {
    ipc.onData = null;
    const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
    el.pane = { ...paneFixture(sandbox), agent, status, startup };
    document.body.append(el);
    return el;
  }

  const startupAt = (ids: string[], active: number): NonNullable<Pane["startup"]> => ({
    steps: ids.map((id, i) => ({
      id,
      label: id === "attach" ? "Attaching terminal" : `Step ${id}`,
      state: i < active ? "done" : i === active ? "active" : "pending",
      started_ms: i <= active ? Date.now() - 1000 : null,
      elapsed_ms: i < active ? 500 : null,
      detail: null,
      bytes_done: null,
      bytes_total: null
    }))
  });

  beforeEach(() => {
    ipc.agent = "Codex";
  });
  afterEach(() => {
    ipc.agent = null;
    document.body.replaceChildren();
  });

  it("create_keeps_the_steps_then_starting_the_agent_until_ready", async () => {
    const el = mountAt("codex-create", { kind: "Loading", step: "Step guest" }, startupAt(["guest", "attach"], 0));
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, startup: startupAt(["guest", "attach"], 1) };
    await el.updateComplete;
    await vi.waitFor(() => expect(opensOf("codex-create")).toBe(1));
    // As pty_open does (reset_for_open): Attaching terminal again, its start-up list dropped.
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, startup: null };
    await el.updateComplete;
    // Meanwhile the list it had stays, its attach step running (not the bare loading labels).
    expect(el.shadowRoot?.querySelector(".startup .st.now span")?.textContent).toBe("Attaching terminal");
    expect(el.shadowRoot?.querySelector(".startup .st .t")?.textContent).toBe("0.5 s");
    el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
    await el.updateComplete;
    // The steps of the create stay, all done, then the agent's own step.
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    const labels = [...(el.shadowRoot?.querySelectorAll(".st") ?? [])].map((s) => s.querySelector("span")?.textContent);
    expect(labels).toEqual(["Step guest", "Attaching terminal", "Starting Codex"]);
    expect(el.shadowRoot?.querySelectorAll(".st.done")).toHaveLength(2);
    // With their times (the create's list, not the attach's bare labels).
    expect(el.shadowRoot?.querySelector(".st .t")?.textContent).toBe("0.5 s");
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });

  it("a_continued_conversation_says_so_in_the_agent_step", async () => {
    ipc.resumed = true;
    try {
      const el = mountAt("codex-resume", { kind: "Loading", step: "Attaching terminal" });
      await vi.waitFor(() => expect(opensOf("codex-resume")).toBe(1));
      el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
      await el.updateComplete;
      await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
      expect(agentStep(el)?.querySelector(".det")?.textContent).toBe("Continuing the last conversation");
      feed(enc.encode("Starting background server...\r\n"));
      await vi.waitFor(() => expect(agentStep(el)?.querySelector(".det")?.textContent).toBe("Continuing the last conversation · Starting background server..."));
      feed(enc.encode("\x1b[?1049h"));
      await vi.waitFor(() => expect(overlay(el)).toBeNull());
    } finally {
      ipc.resumed = false;
    }
  });

  // A continued conversation the agent could not open (it exits at once,
  // before it is ready): the pane reopens on a new one, once, and says so.
  it("a_resume_that_fails_at_start_falls_back_to_a_new_conversation_once", async () => {
    ipc.resumed = true;
    ipc.newConversations = [];
    noticeStore.reset();
    try {
      const el = mountAt("codex-fallback", { kind: "Loading", step: "Attaching terminal" });
      await vi.waitFor(() => expect(opensOf("codex-fallback")).toBe(1));
      el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
      await el.updateComplete;
      const paneId = el.pane!.id;
      feed(enc.encode("No conversation found to continue\r\n"));
      // The core opens the requested new conversation fresh (`resumed` false).
      ipc.resumed = false;
      ipc.onExit?.({ pane_id: paneId, code: 1, error: null, bytes: 35, stopped: false });
      await vi.waitFor(() => expect(opensOf("codex-fallback")).toBe(2));
      expect(ipc.newConversations).toEqual([paneId]);
      expect(noticeStore.items.map((n) => n.title)).toEqual(["Codex exited (code 1) while continuing the last conversation"]);
      expect(noticeStore.items[0].detail).toBe("Started a new one.");
      // The fresh session fails too: no second fallback (never a loop).
      ipc.onExit?.({ pane_id: paneId, code: 1, error: null, bytes: 0, stopped: false });
      await new Promise((r) => setTimeout(r, 30));
      expect(opensOf("codex-fallback")).toBe(2);
      expect(ipc.newConversations).toEqual([paneId]);
    } finally {
      ipc.resumed = false;
    }
  });

  // A conversation chosen in Conversations that the agent could not open:
  // the failure is shown (a warning offering a new one), never an automatic
  // new conversation.
  it("a_chosen_conversation_that_fails_is_shown_not_replaced", async () => {
    ipc.resumed = true;
    ipc.byId = true;
    ipc.newConversations = [];
    noticeStore.reset();
    try {
      const el = mountAt("codex-chosen", { kind: "Loading", step: "Attaching terminal" });
      await vi.waitFor(() => expect(opensOf("codex-chosen")).toBe(1));
      el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
      await el.updateComplete;
      await vi.waitFor(() => expect(agentStep(el)?.querySelector(".det")?.textContent).toBe("Opening the chosen conversation"), { timeout: 2000 });
      const paneId = el.pane!.id;
      ipc.onExit?.({ pane_id: paneId, code: 1, error: null, bytes: 0, stopped: false });
      await vi.waitFor(() => expect(noticeStore.items.length).toBe(1));
      await new Promise((r) => setTimeout(r, 30));
      expect(opensOf("codex-chosen")).toBe(1);
      expect(ipc.newConversations).toEqual([]);
      const notice = noticeStore.items[0];
      expect(notice.title).toBe("Codex exited (code 1) while opening the chosen conversation");
      expect(notice.tone).toBe("warning");
      expect(notice.action?.label).toBe("Start new conversation");
    } finally {
      ipc.resumed = false;
      ipc.byId = false;
    }
  });

  // Exiting after it was ready (or with code 0) is the agent's own end: no
  // fallback, but a resumed pane offers a new conversation.
  it("a_resumed_agent_that_exits_later_offers_a_new_conversation", async () => {
    ipc.resumed = true;
    ipc.newConversations = [];
    noticeStore.reset();
    try {
      const el = mountAt("codex-later", { kind: "Loading", step: "Attaching terminal" });
      await vi.waitFor(() => expect(opensOf("codex-later")).toBe(1));
      el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
      await el.updateComplete;
      const paneId = el.pane!.id;
      feed(enc.encode("\x1b[?1049h"));
      await vi.waitFor(() => expect(overlay(el)).toBeNull());
      ipc.onExit?.({ pane_id: paneId, code: 2, error: null, bytes: 8, stopped: false });
      await vi.waitFor(() => expect(noticeStore.items.length).toBe(1));
      expect(opensOf("codex-later")).toBe(1);
      const notice = noticeStore.items[0];
      expect(notice.action?.label).toBe("Start new conversation");
      notice.action?.run();
      await vi.waitFor(() => expect(opensOf("codex-later")).toBe(2));
      expect(ipc.newConversations).toEqual([paneId]);
    } finally {
      ipc.resumed = false;
    }
  });

  /** A continued session that connected; returns its pane id. */
  async function resumedSession(sandbox: string): Promise<{ el: InstanceType<typeof NsbPane>; paneId: number }> {
    const el = mountAt(sandbox, { kind: "Loading", step: "Attaching terminal" });
    await vi.waitFor(() => expect(opensOf(sandbox)).toBe(1));
    el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
    await el.updateComplete;
    return { el, paneId: el.pane!.id };
  }

  // Ctrl-C (exit 130) or anything typed since the open: the user ended it, no fallback.
  it("no_fallback_after_ctrl_c_or_typing", async () => {
    ipc.resumed = true;
    ipc.newConversations = [];
    try {
      const a = await resumedSession("codex-ctrlc");
      ipc.onExit?.({ pane_id: a.paneId, code: 130, error: null, bytes: 0, stopped: false });
      const b = await resumedSession("codex-typed");
      lastTerm().dataHandler?.("\x03");
      await tick();
      ipc.onExit?.({ pane_id: b.paneId, code: 1, error: null, bytes: 0, stopped: false });
      await new Promise((r) => setTimeout(r, 30));
      expect(opensOf("codex-ctrlc")).toBe(1);
      expect(opensOf("codex-typed")).toBe(1);
      expect(ipc.newConversations).toEqual([]);
    } finally {
      ipc.resumed = false;
    }
  });

  // The terminal's own replies (a device-attributes report) are not typing.
  it("terminal_reports_are_not_typing", async () => {
    ipc.resumed = true;
    ipc.newConversations = [];
    try {
      const { paneId } = await resumedSession("codex-report");
      lastTerm().dataHandler?.("\x1b[?1;2c");
      await tick();
      ipc.resumed = false;
      ipc.onExit?.({ pane_id: paneId, code: 1, error: null, bytes: 0, stopped: false });
      await vi.waitFor(() => expect(opensOf("codex-report")).toBe(2));
      expect(ipc.newConversations).toEqual([paneId]);
    } finally {
      ipc.resumed = false;
    }
  });

  // Goose only may continue (its wrapper asks goose): the step says so and no fallback is armed.
  it("goose_may_continue_and_has_no_fallback", async () => {
    ipc.resumed = true;
    ipc.uncertain = true;
    ipc.newConversations = [];
    noticeStore.reset();
    try {
      const { el, paneId } = await resumedSession("goose-maybe");
      await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
      expect(agentStep(el)?.querySelector(".det")?.textContent).toBe("Continuing the last conversation if there is one");
      ipc.onExit?.({ pane_id: paneId, code: 1, error: null, bytes: 0, stopped: false });
      await new Promise((r) => setTimeout(r, 30));
      expect(opensOf("goose-maybe")).toBe(1);
      expect(ipc.newConversations).toEqual([]);
      expect(noticeStore.items).toHaveLength(0);
    } finally {
      ipc.resumed = false;
      ipc.uncertain = false;
    }
  });

  it("snapshots_during_the_attach_keep_the_start_up_times", async () => {
    const el = mountAt("codex-snap", { kind: "Loading", step: "Attaching terminal" }, startupAt(["guest", "attach"], 1));
    await el.updateComplete;
    await vi.waitFor(() => expect(opensOf("codex-snap")).toBe(1));
    // The reset, then more snapshots while still attaching (another pane changed).
    for (let i = 0; i < 3; i++) {
      el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, startup: null };
      await el.updateComplete;
      expect(el.shadowRoot?.querySelector(".startup .st .t")?.textContent, `snapshot ${i}`).toBe("0.5 s");
    }
    el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
    await el.updateComplete;
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    expect(el.shadowRoot?.querySelector(".st .t")?.textContent).toBe("0.5 s");
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });

  // The core reports Connected before pty_open answers: an agent pane never shows its bare terminal meanwhile.
  it("connected_before_the_open_answers_keeps_the_view_for_an_agent_pane", async () => {
    let release = () => {};
    ipc.gate = new Promise<void>((r) => (release = r));
    const el = mountAt("codex-early", { kind: "Loading", step: "Attaching terminal" }, startupAt(["guest", "attach"], 1));
    await el.updateComplete;
    await vi.waitFor(() => expect(opensOf("codex-early")).toBe(1));
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, startup: null };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Connected" }, startup: null };
    await el.updateComplete;
    await tick();
    expect(overlay(el)).not.toBeNull();
    expect(agentStep(el)).toBeNull();
    expect(el.shadowRoot?.querySelector(".st .t")?.textContent).toBe("0.5 s");
    release();
    ipc.gate = null;
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });

  it("connected_before_the_open_answers_shows_a_shell_pane_at_once", async () => {
    ipc.agent = null;
    let release = () => {};
    ipc.gate = new Promise<void>((r) => (release = r));
    const el = mountAt("shell-early", { kind: "Loading", step: "Attaching terminal" }, null, null);
    await el.updateComplete;
    await vi.waitFor(() => expect(opensOf("shell-early")).toBe(1));
    el.pane = { ...el.pane!, status: { kind: "Connected" } };
    await el.updateComplete;
    await tick();
    expect(overlay(el)).toBeNull();
    release();
    ipc.gate = null;
    await tick();
    await el.updateComplete;
    expect(overlay(el)).toBeNull();
  });

  it("a_new_open_drops_the_earlier_waits_time_and_detail", async () => {
    const el = mountAt("codex-again", { kind: "Connected" });
    await vi.waitFor(() => expect(opensOf("codex-again")).toBe(1));
    feed(enc.encode("Old detail line\r\n"));
    await vi.waitFor(() => expect(agentStep(el)?.textContent).toContain("Old detail line"), { timeout: 2000 });
    let release = () => {};
    ipc.gate = new Promise<void>((r) => (release = r));
    const reconnect = el.reconnect();
    await tick();
    await el.updateComplete;
    // Still Connected (the core has not said otherwise yet): the view stays, without the old step.
    expect(overlay(el)).not.toBeNull();
    expect(agentStep(el)).toBeNull();
    expect(paneText(el)).not.toContain("Old detail line");
    release();
    ipc.gate = null;
    await reconnect;
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    expect(agentStep(el)?.textContent).not.toContain("Old detail line");
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });

  it("start_waits_for_the_agent", async () => {
    const el = mountAt("codex-start", { kind: "Stopped", code: 0, failed: false, reason: null, startable: true });
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Step boot" }, startup: startupAt(["boot", "attach"], 0) };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, startup: startupAt(["boot", "attach"], 1) };
    await el.updateComplete;
    await agentStarts(el, "codex-start", 1);
  });

  it("restart_waits_for_the_new_agent", async () => {
    const el = mountAt("codex-restart", { kind: "Connected" });
    await agentStarts(el, "codex-restart", 1);
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Restarting" } };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" } };
    await el.updateComplete;
    // The steps before it: the restart and the attach, done.
    await agentStarts(el, "codex-restart", 2, () => {
      const steps = [...(el.shadowRoot?.querySelectorAll(".st") ?? [])].map((s) => [s.querySelector("span")?.textContent, s.classList.contains("done")]);
      expect(steps).toEqual([
        ["Restarting", true],
        ["Attaching terminal", true],
        ["Starting Codex", false]
      ]);
    });
    // The new run started on a clean terminal.
    expect(writtenText()).toContain("\x1bc");
  });

  it("recreate_waits_for_the_new_agent", async () => {
    const el = mountAt("codex-recreate", { kind: "Connected" });
    await agentStarts(el, "codex-recreate", 1);
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Step prepare" }, startup: startupAt(["prepare", "attach"], 0) };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, startup: startupAt(["prepare", "attach"], 1) };
    await el.updateComplete;
    await agentStarts(el, "codex-recreate", 2);
  });

  it("a_reconnect_waits_for_the_new_agent", async () => {
    const el = mountAt("codex-reconnect", { kind: "Connected" });
    await agentStarts(el, "codex-reconnect", 1);
    const reconnect = el.reconnect();
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" } };
    await el.updateComplete;
    await reconnect;
    await agentStarts(el, "codex-reconnect", 2);
  });

  it("a_restored_pane_waits_for_its_agent", async () => {
    const el = mountAt("codex-restore", { kind: "Loading", step: "Waiting for runtime" });
    await el.updateComplete;
    await tick();
    expect(opensOf("codex-restore")).toBe(0);
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Reattaching terminal" } };
    await el.updateComplete;
    await agentStarts(el, "codex-restore", 1);
  });

  it("show_terminal_reveals_it_early", async () => {
    const el = mountAt("codex-show", { kind: "Connected" });
    await vi.waitFor(() => expect(opensOf("codex-show")).toBe(1));
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    const show = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".loading nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Show terminal");
    expect(show).toBeDefined();
    show?.click();
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });

  it("an_agent_ready_at_once_never_shows_its_step", async () => {
    const el = mountAt("codex-fast", { kind: "Connected" });
    await vi.waitFor(() => expect(opensOf("codex-fast")).toBe(1));
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
    await new Promise((r) => setTimeout(r, 400));
    expect(agentStep(el)).toBeNull();
    expect(overlay(el)).toBeNull();
  });

  it("a_login_shell_shows_its_terminal_at_once", async () => {
    ipc.agent = null;
    const el = mountAt("shell-a", { kind: "Connected" }, null, null);
    await vi.waitFor(() => expect(opensOf("shell-a")).toBe(1));
    await tick();
    await el.updateComplete;
    expect(overlay(el)).toBeNull();
    await new Promise((r) => setTimeout(r, 400));
    expect(agentStep(el)).toBeNull();
  });

  it("a_login_shell_reconnect_never_shows_the_overlay", async () => {
    ipc.agent = null;
    const el = mountAt("shell-b", { kind: "Connected" }, null, null);
    await vi.waitFor(() => expect(opensOf("shell-b")).toBe(1));
    let release = () => {};
    ipc.gate = new Promise<void>((r) => (release = r));
    const reconnect = el.reconnect();
    await tick();
    await el.updateComplete;
    // The open has not answered: nothing says an agent starts.
    expect(overlay(el)).toBeNull();
    release();
    ipc.gate = null;
    await reconnect;
    await el.updateComplete;
    expect(overlay(el)).toBeNull();
  });

  it("clicking_the_starting_view_focuses_the_pane", async () => {
    const el = mountAt("codex-click", { kind: "Connected" });
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    const actions: string[] = [];
    el.addEventListener("nsb-pane-action", (e) => actions.push((e as CustomEvent<{ action: string }>).detail.action));
    (overlay(el) as HTMLElement).click();
    expect(actions).toContain("focus");
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });

  it("an_agent_that_exits_while_starting_shows_its_terminal", async () => {
    const el = mountAt("codex-exit", { kind: "Connected" });
    await vi.waitFor(() => expect(opensOf("codex-exit")).toBe(1));
    await vi.waitFor(() => expect(agentStep(el)).not.toBeNull(), { timeout: 2000 });
    ipc.onExit?.({ pane_id: el.pane!.id, code: 1, error: null, bytes: 0, stopped: false });
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });
});

// A stop or restart the app asked for: the pane shows what it does
// (Pane.stopping, the core's steps), centred, never a black body.
describe("a stopping or restarting pane shows its steps", () => {
  const overlay = (el: HTMLElement) => el.shadowRoot?.querySelector(".loading") ?? null;
  const head = (el: HTMLElement) => el.shadowRoot?.querySelector(".loading .head")?.textContent?.trim() ?? null;
  const labels = (el: HTMLElement) =>
    [...(el.shadowRoot?.querySelectorAll(".loading .st") ?? [])].map((s) => [s.querySelector("span")?.textContent, s.classList.contains("done") ? "done" : s.classList.contains("now") ? "now" : "?"]);
  const step = (id: string, label: string, state: "done" | "active" | "pending", started: number | null, elapsed: number | null) => ({
    id,
    label,
    state,
    started_ms: started,
    elapsed_ms: elapsed,
    detail: null,
    bytes_done: null,
    bytes_total: null
  });

  function mount(sandbox: string): InstanceType<typeof NsbPane> {
    ipc.onData = null;
    const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
    el.pane = { ...paneFixture(sandbox), agent: "codex", status: { kind: "Connected" } };
    document.body.append(el);
    return el;
  }

  beforeEach(() => {
    ipc.agent = "Codex";
  });
  afterEach(() => {
    ipc.agent = null;
    document.body.replaceChildren();
  });

  it("stopping_lists_its_steps_as_they_move_then_stopped", async () => {
    const el = mount("codex-stop");
    await vi.waitFor(() => expect(ipc.onData).not.toBeNull());
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
    const now = Date.now();
    el.pane = { ...el.pane!, status: { kind: "Stopping" }, stopping: { steps: [step("vm-stop", "Stopping the VM", "active", now, null), step("cleanup", "Cleaning up", "pending", null, null)] } };
    await el.updateComplete;
    expect(overlay(el)).not.toBeNull();
    expect(head(el)).toBe("Stopping Codex");
    expect(labels(el)).toEqual([["Stopping the VM", "now"]]);
    el.pane = { ...el.pane!, stopping: { steps: [step("vm-stop", "Stopping the VM", "done", now, 1200), step("cleanup", "Cleaning up", "active", now + 1200, null)] } };
    await el.updateComplete;
    expect(labels(el)).toEqual([
      ["Stopping the VM", "done"],
      ["Cleaning up", "now"]
    ]);
    expect(el.shadowRoot?.querySelector(".loading .st .t")?.textContent).toBe("1.2 s");
    // Show log, as the failed start's view.
    const log = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".loading nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Show log");
    expect(log).toBeDefined();
    log?.click();
    await el.updateComplete;
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".bootlog")).not.toBeNull());
    // Stopped: the state view, at once.
    el.pane = { ...el.pane!, status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true }, stopping: null };
    await el.updateComplete;
    expect(overlay(el)).not.toBeNull();
    expect(head(el)).toBe("Stopped");
  });

  it("stopping_before_any_step_still_covers_the_terminal", async () => {
    const el = mount("codex-stop-bare");
    await vi.waitFor(() => expect(ipc.onData).not.toBeNull());
    el.pane = { ...el.pane!, status: { kind: "Stopping" }, stopping: null };
    await el.updateComplete;
    expect(overlay(el)).not.toBeNull();
    expect(head(el)).toMatch(/^Stopping /);
  });

  it("restarting_lists_the_stop_and_boot_steps_then_the_agent", async () => {
    const el = mount("codex-restart-steps");
    await vi.waitFor(() => expect(ipc.onData).not.toBeNull());
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
    const now = Date.now();
    const steps = [
      step("vm-stop", "Stopping the VM", "done", now - 3000, 800),
      step("cleanup", "Cleaning up", "done", now - 2200, 400),
      step("admission", "Checking resources", "active", now - 1800, null),
      step("attach", "Attaching terminal", "pending", null, null)
    ];
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Restarting" }, stopping: { steps } };
    await el.updateComplete;
    expect(head(el)).toBe("Restarting Codex");
    expect(labels(el)).toEqual([
      ["Stopping the VM", "done"],
      ["Cleaning up", "done"],
      ["Checking resources", "now"],
      ["Attaching terminal", "?"]
    ]);
    // Back: Attaching terminal (the core sends no steps then); the list stays, with its heading.
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, stopping: null };
    await el.updateComplete;
    expect(head(el)).toBe("Restarting Codex");
    expect(labels(el).map(([l]) => l)).toContain("Cleaning up");
    await vi.waitFor(() => expect(ipc.opened.filter((o) => o.sandbox === "codex-restart-steps").length).toBe(2));
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Attaching terminal" }, stopping: null };
    await el.updateComplete;
    el.pane = { ...el.pane!, status: { kind: "Connected" }, stopping: null };
    await el.updateComplete;
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector('.st[data-step="agent-ready"]')).not.toBeNull(), { timeout: 2000 });
    expect(head(el)).toBe("Restarting Codex");
    expect(labels(el).map(([l]) => l)).toEqual(["Stopping the VM", "Cleaning up", "Checking resources", "Attaching terminal", "Starting Codex"]);
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });

  it("an_agent_ready_or_gone_during_a_stop_keeps_the_stopping_heading", async () => {
    const el = mount("codex-stop-head");
    await vi.waitFor(() => expect(ipc.onData).not.toBeNull());
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector('.st[data-step="agent-ready"]')).not.toBeNull(), { timeout: 2000 });
    el.pane = { ...el.pane!, status: { kind: "Stopping" }, stopping: { steps: [step("vm-stop", "Stopping the VM", "active", Date.now(), null)] } };
    await el.updateComplete;
    expect(head(el)).toBe("Stopping Codex");
    // The session ends (the terminal says ready: nothing to wait for).
    ipc.onExit?.({ pane_id: el.pane!.id, code: null, error: "stream closed", bytes: 0, stopped: true });
    await tick();
    await el.updateComplete;
    expect(head(el)).toBe("Stopping Codex");
  });

  it("a_refused_restart_does_not_label_the_next_agent_start", async () => {
    const el = mount("codex-refused");
    await vi.waitFor(() => expect(ipc.onData).not.toBeNull());
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
    el.pane = { ...el.pane!, status: { kind: "Loading", step: "Restarting" }, stopping: { steps: [step("vm-stop", "Stopping the VM", "active", Date.now(), null)] } };
    await el.updateComplete;
    expect(head(el)).toBe("Restarting Codex");
    // Refused: Live again at once.
    el.pane = { ...el.pane!, status: { kind: "Connected" }, stopping: null };
    await el.updateComplete;
    // A later reconnect waits for its agent without the restart's heading.
    await el.reconnect();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector('.st[data-step="agent-ready"]')).not.toBeNull(), { timeout: 2000 });
    expect(head(el)).toBe("Starting Codex");
    feed(enc.encode("\x1b[?1049h"));
    await vi.waitFor(() => expect(overlay(el)).toBeNull());
  });
});
