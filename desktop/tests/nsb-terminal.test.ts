import { describe, expect, it, vi } from "vitest";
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
    dataHandler: ((s: string) => void) | null = null;
    binaryHandler: ((s: string) => void) | null = null;
    disposed = false;
    constructor() {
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
  acks: 0,
  closed: [] as number[]
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    ptyOpen: async (paneId: number, sandbox: string, cols: number, rows: number, onData: (b: Uint8Array) => void) => {
      ipc.opened.push({ paneId, sandbox, cols, rows });
      ipc.onData = onData;
      return { pane_id: paneId };
    },
    ptyInput: async (_paneId: number, data: Uint8Array) => {
      ipc.inputs.push(Array.from(data));
    },
    ptyAck: async (_paneId: number, bytes: number) => {
      ipc.acks += bytes;
    },
    ptyClose: async (paneId: number) => {
      ipc.closed.push(paneId);
    },
    ptyResize: async () => {},
    onPtyExit: async (cb: (e: PtyExit) => void) => {
      ipc.onExit = cb;
      return () => {};
    }
  };
});

const { NsbPane, paneStatus } = await import("../src/components/nsb-pane");
const { AckBatcher, AuthUrlScanner } = await import("../src/components/nsb-terminal");

const enc = new TextEncoder();

/** Deliver output on the open pane's channel. */
function feed(bytes: Uint8Array): void {
  const onData = ipc.onData;
  if (!onData) throw new Error("no pane is open");
  onData(bytes);
}

async function mountPane(sandbox = "claude-a"): Promise<InstanceType<typeof NsbPane>> {
  const el = document.createElement("nsb-pane") as InstanceType<typeof NsbPane>;
  el.sandbox = sandbox;
  document.body.append(el);
  await el.updateComplete;
  await vi.waitFor(() => expect(ipc.onData).not.toBeNull());
  return el;
}

function paneText(el: HTMLElement): string {
  return (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
}

describe("nsb-terminal", () => {
  it("opens_a_session_and_writes_output_bytes", async () => {
    ipc.onData = null;
    const el = await mountPane();
    expect(ipc.opened.at(-1)).toMatchObject({ sandbox: "claude-a", cols: 80, rows: 24 });
    feed(enc.encode("hello ─"));
    const term = xterm.FakeTerminal.last;
    expect(term?.written.at(-1)).toEqual(enc.encode("hello ─"));
    el.remove();
  });

  it("sends_keystrokes_as_utf8_and_binary_as_bytes", async () => {
    ipc.onData = null;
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

  it("offers_a_detected_sign_in_link_in_a_toast", async () => {
    ipc.onData = null;
    opener.opened = [];
    const el = await mountPane();
    feed(enc.encode("Open https://claude.ai/oauth/authorize?code=true to sign in\r\n"));
    await el.updateComplete;
    const toast = el.shadowRoot?.querySelector("nsb-toast");
    expect(toast).not.toBeNull();
    await (toast as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    expect((toast?.shadowRoot?.textContent ?? "")).toContain("https://claude.ai/oauth/authorize?code=true");
    toast?.shadowRoot?.querySelector<HTMLButtonElement>("button")?.click();
    await vi.waitFor(() => expect(opener.opened).toEqual(["https://claude.ai/oauth/authorize?code=true"]));
    el.remove();
  });

  it("shows_the_exit_code_and_closes_the_session_on_removal", async () => {
    ipc.onData = null;
    ipc.closed = [];
    const el = await mountPane();
    const paneId = ipc.opened.at(-1)?.paneId ?? -1;
    ipc.onExit?.({ pane_id: paneId + 1000, code: 1, error: null }); // another pane: ignored
    await el.updateComplete;
    expect(paneText(el)).toContain("live");
    el.remove();
    expect(ipc.closed).toEqual([paneId]);

    ipc.onData = null;
    const el2 = await mountPane();
    const id2 = ipc.opened.at(-1)?.paneId ?? -1;
    ipc.onExit?.({ pane_id: id2, code: 3, error: null });
    await el2.updateComplete;
    expect(paneText(el2)).toContain("exited 3");
    el2.remove();
    expect(ipc.closed).toEqual([paneId]); // an ended session is not closed again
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
    await vi.waitFor(() => expect(sent).toEqual([120, 7]));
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

describe("paneStatus", () => {
  it("describes_each_state", () => {
    expect(paneStatus("live", null, null)).toBe("live");
    expect(paneStatus("exited", { pane_id: 1, code: 0, error: null }, null)).toBe("exited 0");
    expect(paneStatus("exited", { pane_id: 1, code: null, error: null }, null)).toBe("disconnected");
    expect(paneStatus("failed", null, { code: "NotFound", message: "no sandbox" })).toBe("failed: no sandbox");
  });
});
