// The Workspace's Tabs layout (the default, the TUI's `render_tabs_and_panel`):
// the tab strip, switching tabs with real panes and terminals (xterm faked),
// and the tab keys. The grid is covered by nsb-workspace.test.ts.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setPlatform } from "./fixtures";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { WorkspaceSnapshot } from "../src/ipc/bindings/WorkspaceSnapshot";

const xterm = vi.hoisted(() => {
  class FakeTerminal {
    static all: FakeTerminal[] = [];
    cols = 80;
    rows = 24;
    written: (string | Uint8Array)[] = [];
    unicode = { activeVersion: "6" };
    options: Record<string, unknown> = {};
    buffer = { active: { length: 0, getLine: () => undefined } };
    textarea: HTMLTextAreaElement | null = null;
    constructor() {
      FakeTerminal.all.push(this);
    }
    loadAddon(addon: { activate?: (t: FakeTerminal) => void }) {
      addon.activate?.(this);
    }
    /** Like xterm: a helper textarea that takes the keyboard focus. */
    open(host: HTMLElement) {
      this.textarea = document.createElement("textarea");
      this.textarea.className = "xterm-helper-textarea";
      host.append(this.textarea);
    }
    /** A browser cannot focus an element under `display: none` (a `hidden` pane): then nothing happens. */
    focus() {
      for (let n: Node | null = this.textarea; n; n = n instanceof ShadowRoot ? n.host : n.parentNode) {
        if (n instanceof HTMLElement && n.hasAttribute("hidden")) return;
      }
      this.textarea?.focus();
    }
    write(data: string | Uint8Array, cb?: () => void) {
      this.written.push(data);
      cb?.();
    }
    onData() {}
    onBinary() {}
    dispose() {}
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
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: async () => {} }));

const ipc = vi.hoisted(() => ({
  calls: [] as string[],
  onWorkspace: null as ((s: WorkspaceSnapshot) => void) | null,
  /** When set, paneFocus resolves only once this does (its response arrives late). */
  focusGate: null as Promise<void> | null,
  onData: new Map<number, (b: Uint8Array) => void>()
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  const record =
    (name: string) =>
    async (...args: unknown[]) => {
      ipc.calls.push(`${name}(${args.map((a) => JSON.stringify(a)).join(",")})`);
    };
  return {
    ...real,
    onWorkspace: async (cb: (s: WorkspaceSnapshot) => void) => {
      ipc.onWorkspace = cb;
      return () => {};
    },
    onNotice: async () => () => {},
    startupNotices: async () => [],
    workspaceSnapshot: async () => ({ panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0, layout: "tabs" }),
    paneFocus: async (id: number) => {
      ipc.calls.push(`paneFocus(${id})`);
      if (ipc.focusGate) await ipc.focusGate;
    },
    paneZoom: record("paneZoom"),
    paneHide: record("paneHide"),
    layoutSet: record("layoutSet"),
    paneChangedFiles: async () => [],
    paneMcp: async () => [],
    paneEnvList: async () => [],
    ptyOpen: async (paneId: number, _sandbox: string, _cols: number, _rows: number, onData: (b: Uint8Array) => void) => {
      ipc.calls.push(`ptyOpen(${paneId})`);
      ipc.onData.set(paneId, onData);
      return { pane_id: paneId };
    },
    ptyClose: record("ptyClose"),
    ptyInput: async () => {},
    ptyAck: async () => {},
    ptyResize: async () => {},
    onPtyExit: async () => () => {}
  };
});

const { NsbWorkspace } = await import("../src/components/nsb-workspace");
const { activeTab, adjacentTab, duplicateNames } = await import("../src/workspace");
const { appKey } = await import("../src/keymap");

function pane(id: number, extra: Partial<Pane> = {}): Pane {
  return {
    id,
    sandbox: `claude-${id}0000${id}`,
    agent: "claude",
    display_name: null,
    model: null,
    project: null,
    branch: `nanosb/${id}0000${id}`,
    folder: false,
    mode: "Interactive",
    status: { kind: "Connected" },
    startup: null,
    stopping: null,
    resumable: false,
    ...extra
  };
}

function tabsSnap(panes: Pane[], extra: Partial<WorkspaceSnapshot> = {}): WorkspaceSnapshot {
  return { panes, focused: panes[0]?.id ?? null, zoomed: null, hidden: [], rows: 1, cols: 1, layout: "tabs", ...extra };
}

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

async function mount(s: WorkspaceSnapshot): Promise<InstanceType<typeof NsbWorkspace>> {
  const el = document.createElement("nsb-workspace") as InstanceType<typeof NsbWorkspace>;
  document.body.append(el);
  await vi.waitFor(() => expect(ipc.onWorkspace).not.toBeNull());
  await new Promise((r) => setTimeout(r, 0));
  await push(el, s);
  return el;
}

async function push(el: InstanceType<typeof NsbWorkspace>, s: WorkspaceSnapshot): Promise<void> {
  ipc.onWorkspace?.(s);
  await el.updateComplete;
  const strip = el.shadowRoot?.querySelector<Lit>("nsb-ws-tabs");
  if (strip) await strip.updateComplete;
}

function strip(el: HTMLElement): Lit {
  const s = el.shadowRoot?.querySelector<Lit>("nsb-ws-tabs");
  if (!s) throw new Error("no tab strip");
  return s;
}

/** Each tab's text, whitespace collapsed; the active one marked with `*`. */
function tabs(el: HTMLElement): string[] {
  return [...(strip(el).shadowRoot?.querySelectorAll<HTMLElement>('[role="tab"]') ?? [])].map(
    (t) =>
      `${t.getAttribute("aria-selected") === "true" ? "*" : ""}${[...t.querySelectorAll(".n, .m, .ix")].map((c) => c.textContent).join(" ")}`
  );
}

function placed(el: HTMLElement): boolean[] {
  return [...(el.shadowRoot?.querySelectorAll("nsb-pane") ?? [])].map((p) => !p.hasAttribute("hidden"));
}

/** The element with keyboard focus, through every shadow root. */
function deepActive(): Element | null {
  let el: Element | null = document.activeElement;
  while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
  return el;
}

/** Pane `id`'s xterm helper textarea. */
function termInput(el: HTMLElement, id: number): Element | null {
  const pane = el.shadowRoot?.querySelector(`nsb-pane[data-id="${id}"]`);
  return pane?.shadowRoot?.querySelector("nsb-terminal")?.shadowRoot?.querySelector("textarea") ?? null;
}

const tick = () => new Promise((r) => setTimeout(r, 0));

function key(init: KeyboardEventInit): KeyboardEvent {
  const ev = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init });
  window.dispatchEvent(ev);
  return ev;
}

describe("nsb-workspace tabs", () => {
  beforeEach(() => {
    setPlatform("mac");
    ipc.calls = [];
  });
  // A failed test must not leave a workspace listening for keys.
  afterEach(() => document.body.replaceChildren());

  it("tab_strip_renders_visible_panes", async () => {
    const s = tabsSnap(
      [pane(1), pane(2, { agent: "codex", status: { kind: "Loading", step: "Booting microVM" } }), pane(3, { agent: "goose" })],
      { focused: 2, hidden: [3] }
    );
    const el = await mount(s);
    // One tab per visible pane (hidden ones have none); the focused one is active.
    expect(tabs(el)).toEqual(["claude 100001", "*codex 200002"]);
    const dots = [...(strip(el).shadowRoot?.querySelectorAll(".dot") ?? [])].map((d) => d.className);
    expect(dots).toEqual(["dot ", "dot w"]);
    // ONE pane full size; the others stay mounted.
    expect(placed(el)).toEqual([false, true, false]);
    expect(el.shadowRoot?.querySelector(".grid")?.getAttribute("style")).toContain("repeat(1, minmax(0, 1fr))");
    // The toolbar says Tabs.
    const bar = el.shadowRoot?.querySelector<Lit>("nsb-ws-bar");
    await bar?.updateComplete;
    expect(bar?.shadowRoot?.querySelector(".tab.on")?.textContent?.trim()).toBe("Tabs");
    // Focus on a hidden pane falls back to the first visible tab.
    await push(el, { ...s, focused: 3 });
    expect(tabs(el)).toEqual(["*claude 100001", "codex 200002"]);
    expect(activeTab({ ...s, focused: null })).toBe(1);
    expect(activeTab({ ...s, hidden: [1, 2, 3] })).toBeNull();
    // Clicking a tab focuses its pane; ✕ hides it (same as ⌘W).
    strip(el).shadowRoot?.querySelectorAll<HTMLElement>('[role="tab"]')[1]?.click();
    strip(el).shadowRoot?.querySelector<HTMLButtonElement>('[role="tab"] .x')?.click();
    await vi.waitFor(() => expect(ipc.calls.filter((c) => !c.startsWith("pty"))).toEqual(["paneFocus(2)", "paneHide(1)"]));
    el.remove();
  });

  it("duplicate_names_show_index", async () => {
    const el = await mount(tabsSnap([pane(1), pane(2, { agent: "codex" }), pane(3)]));
    // Two "claude" tabs: every tab shows its pane index (the TUI's `[n]`).
    expect(tabs(el)).toEqual(["*claude 100001 [0]", "codex 200002 [1]", "claude 300003 [2]"]);
    // The index is the pane's among all panes, also with one hidden.
    await push(el, tabsSnap([pane(1), pane(2, { agent: "codex" }), pane(3)], { hidden: [2] }));
    expect(tabs(el)).toEqual(["*claude 100001 [0]", "claude 300003 [2]"]);
    await push(el, tabsSnap([pane(1, { display_name: "Reviewer" }), pane(2, { agent: "codex" }), pane(3)]));
    expect(tabs(el)).toEqual(["*Reviewer 100001", "codex 200002", "claude 300003"]);
    expect(duplicateNames([pane(1), pane(2, { display_name: "claude", agent: "x" })])).toBe(true);
    el.remove();
  });

  it("panes_leave_their_name_to_the_tab_only_in_tabs", async () => {
    const s = tabsSnap([pane(1), pane(2)]);
    const el = await mount(s);
    const tabbed = () => [...(el.shadowRoot?.querySelectorAll<HTMLElement & { tabbed: boolean }>("nsb-pane") ?? [])].map((p) => p.tabbed);
    expect(tabbed()).toEqual([true, true]);
    await push(el, { ...s, layout: "grid", rows: 1, cols: 2 });
    expect(tabbed()).toEqual([false, false]);
  });

  it("switching_tabs_keeps_terminal_sessions", async () => {
    const s = tabsSnap([pane(1), pane(2), pane(3)]);
    const el = await mount(s);
    // Every pane's terminal opens its session, active tab or not.
    await vi.waitFor(() => expect(ipc.calls.filter((c) => c.startsWith("ptyOpen")).sort()).toEqual(["ptyOpen(1)", "ptyOpen(2)", "ptyOpen(3)"]));
    const terms = [...xterm.FakeTerminal.all];
    ipc.calls = [];
    for (const focused of [2, 3, 1, 3]) await push(el, { ...s, focused });
    // To the grid and back: still the same panes and sessions.
    await push(el, { ...s, focused: 3, layout: "grid", rows: 2, cols: 2 });
    expect(el.shadowRoot?.querySelector("nsb-ws-tabs")).toBeNull();
    expect(placed(el)).toEqual([true, true, true]);
    await push(el, { ...s, focused: 2 });
    expect(placed(el)).toEqual([false, true, false]);
    expect(ipc.calls.filter((c) => c.startsWith("pty"))).toEqual([]);
    expect(xterm.FakeTerminal.all).toEqual(terms);
    // Output keeps flowing into an inactive tab's terminal (complete scrollback).
    const before = terms.map((t) => t.written.length);
    ipc.onData.get(1)?.(new TextEncoder().encode("still running\r\n"));
    const grew = terms.map((t, i) => t.written.length > (before[i] ?? 0));
    expect(grew.filter(Boolean)).toHaveLength(1);
    el.remove();
    await vi.waitFor(() => expect(ipc.calls.filter((c) => c.startsWith("ptyClose")).sort()).toEqual(["ptyClose(1)", "ptyClose(2)", "ptyClose(3)"]));
  });

  it("ctrl_tab_cycles", async () => {
    const s = tabsSnap([pane(1), pane(2), pane(3), pane(4)], { focused: 4, hidden: [2] });
    const el = await mount(s);
    const next = key({ key: "Tab", ctrlKey: true });
    const prev = key({ key: "Tab", ctrlKey: true, shiftKey: true });
    // macOS also ⌘⇧] / ⌘⇧[ (Shift turns ] into }).
    key({ key: "}", code: "BracketRight", metaKey: true, shiftKey: true });
    key({ key: "{", code: "BracketLeft", metaKey: true, shiftKey: true });
    expect([next.defaultPrevented, prev.defaultPrevented]).toEqual([true, true]);
    // From 4: next wraps to 1, previous is 3 (hidden 2 is skipped).
    await vi.waitFor(() => expect(ipc.calls.filter((c) => c.startsWith("pane"))).toEqual(["paneFocus(1)", "paneFocus(3)", "paneFocus(1)", "paneFocus(3)"]));
    expect(adjacentTab({ ...s, focused: 1 }, 1)).toBe(3);
    expect(adjacentTab({ ...s, focused: 1 }, -1)).toBe(4);
    // Linux: Ctrl+Tab and Ctrl+Shift+PageDown / PageUp.
    const linux = (init: Partial<KeyboardEvent>) => appKey({ metaKey: false, altKey: false, ctrlKey: true, shiftKey: true, key: "", ...init }, false);
    expect([linux({ key: "PageDown" }), linux({ key: "PageUp" }), linux({ key: "Tab", shiftKey: false })]).toEqual([
      { kind: "tab", step: 1 },
      { kind: "tab", step: -1 },
      { kind: "tab", step: 1 }
    ]);
    // ⌘3 selects the third tab (= the third visible pane).
    ipc.calls = [];
    key({ key: "3", metaKey: true });
    await vi.waitFor(() => expect(ipc.calls.filter((c) => c.startsWith("pane"))).toEqual(["paneFocus(4)"]));
    el.remove();
  });

  it("plain_tab_reaches_terminal", async () => {
    const el = await mount(tabsSnap([pane(1), pane(2)]));
    ipc.calls = [];
    const events = [key({ key: "Tab" }), key({ key: "Tab", shiftKey: true }), key({ key: "Tab", altKey: true, ctrlKey: true })];
    await new Promise((r) => setTimeout(r, 0));
    expect(events.map((e) => e.defaultPrevented)).toEqual([false, false, false]);
    expect(ipc.calls.filter((c) => c.startsWith("pane"))).toEqual([]);
    expect(appKey({ key: "Tab", metaKey: false, ctrlKey: false, shiftKey: false, altKey: false }, true)).toBeNull();
    el.remove();
  });

  it("tab_switch_focuses_new_terminal", async () => {
    const s = tabsSnap([pane(1), pane(2, { agent: "codex" }), pane(3, { agent: "goose" })]);
    const el = await mount(s);
    await vi.waitFor(() => expect(termInput(el, 3)).not.toBeNull());

    // The snapshot arrives before pane_focus returns.
    let release = () => {};
    ipc.focusGate = new Promise<void>((r) => (release = r));
    key({ key: "Tab", ctrlKey: true });
    expect(deepActive()).not.toBe(termInput(el, 2));
    // The snapshot shows the pane: it gets the focus right away, and keeps it
    // when the response comes.
    await push(el, { ...s, focused: 2 });
    expect(deepActive()).toBe(termInput(el, 2));
    release();
    await tick();
    expect(deepActive()).toBe(termInput(el, 2));
    ipc.focusGate = null;

    // pane_focus returns before the snapshot: the pane is still hidden, so the
    // focus waits for the snapshot that shows it.
    strip(el).shadowRoot?.querySelectorAll<HTMLElement>('[role="tab"]')[2]?.click();
    await tick();
    expect(deepActive()).not.toBe(termInput(el, 3));
    await push(el, { ...s, focused: 3 });
    expect(deepActive()).toBe(termInput(el, 3));

    // A pane that goes away drops the pending focus.
    ipc.focusGate = new Promise<void>((r) => (release = r));
    key({ key: "1", metaKey: true });
    await push(el, { ...s, panes: s.panes.slice(1), focused: 3 });
    release();
    await tick();
    await push(el, { ...s, focused: 1 });
    expect(deepActive()).toBe(termInput(el, 3));
    ipc.focusGate = null;

    // Grid: the pane already shows, so the focus lands when pane_focus returns.
    await push(el, { ...s, focused: 3, layout: "grid", rows: 2, cols: 2 });
    key({ key: "2", metaKey: true });
    await vi.waitFor(() => expect(deepActive()).toBe(termInput(el, 2)));
    el.remove();
  });

  it("layout_buttons_switch_and_end_a_zoom", async () => {
    const el = await mount(tabsSnap([pane(1), pane(2, { agent: "codex" })], { zoomed: 2, focused: 2 }));
    const bar = el.shadowRoot?.querySelector<Lit>("nsb-ws-bar");
    await bar?.updateComplete;
    // Zoom lives on the pane: the bar keeps the layout lit and says a pick ends the zoom.
    const buttons = [...(bar?.shadowRoot?.querySelectorAll<HTMLButtonElement>(".seg .tab") ?? [])];
    expect(buttons.map((b) => [b.textContent?.trim(), b.classList.contains("on"), b.title.endsWith("(ends the zoom)")])).toEqual([
      ["Tabs", true, true],
      ["Grid", false, true]
    ]);
    // The tab strip stays while zoomed (TUI).
    expect(tabs(el)).toEqual(["claude 100001", "*codex 200002"]);
    buttons[1]?.click();
    await vi.waitFor(() => expect(ipc.calls.filter((c) => !c.startsWith("pty"))).toEqual(["paneZoom(2)", 'layoutSet("grid")']));
    // The palette's actions run here too.
    ipc.calls = [];
    await push(el, tabsSnap([pane(1), pane(2, { agent: "codex" })], { layout: "grid", focused: 2 }));
    el.runAction("layoutTabs");
    el.runAction("nextTab");
    await vi.waitFor(() => expect(ipc.calls.filter((c) => !c.startsWith("pty"))).toEqual(['layoutSet("tabs")', "paneFocus(1)"]));
    el.remove();
  });
});
