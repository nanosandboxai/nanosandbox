// Windows caption buttons (sketch 1g), the title bar's order on Windows and
// the Windows key defaults, against a stubbed `@tauri-apps/api/window`.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetWindow, resizeListeners, windowCalls, windowState } from "./support/window";
import { clearIpc, stubIpc } from "./support/ipc";
import { setPlatform } from "./fixtures";

vi.mock("@tauri-apps/api/window", async () => (await import("./support/window")).windowModule());

await import("../src/components/nsb-window-controls");
await import("../src/components/nsb-titlebar");
const { defaultBindings, bindings, isWindows, appKey, keymap } = await import("../src/keymap");

const settle = () => new Promise((r) => setTimeout(r, 0));

async function mount<T extends HTMLElement & { updateComplete: Promise<boolean> }>(tag: string): Promise<T> {
  const el = document.createElement(tag) as T;
  document.body.append(el);
  await el.updateComplete;
  await settle();
  await el.updateComplete;
  return el;
}

function caps(el: HTMLElement): HTMLButtonElement[] {
  return [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>("button.cap") ?? [])];
}

describe("windows caption buttons", () => {
  beforeEach(() => {
    resetWindow();
    setPlatform("windows");
    stubIpc({ window_zoom: (a) => void windowCalls.push(a.doubleClick ? "zoom:bar" : "zoom"), window_native_controls: () => false });
  });
  afterEach(() => {
    clearIpc();
    document.body.replaceChildren();
    setPlatform("linux");
  });

  it("renders_minimize_maximize_close_with_titles", async () => {
    expect(isWindows()).toBe(true);
    const el = await mount("nsb-window-controls");
    const b = caps(el);
    expect(b.map((x) => x.classList[1])).toEqual(["minimize", "maximize", "close"]);
    expect(b.map((x) => x.title)).toEqual(["Minimize", "Maximize", "Close"]);
    expect(b.map((x) => x.getAttribute("aria-label"))).toEqual(["Minimize window", "Maximize window", "Close window"]);
    expect(b.every((x) => x.querySelector("svg")?.getAttribute("viewBox") === "0 0 10 10")).toBe(true);
    expect(el.shadowRoot?.querySelectorAll("button:not(.cap)").length).toBe(0);
  });

  it("shows_restore_down_while_maximized_and_follows_resizes", async () => {
    windowState.maximized = true;
    const el = await mount("nsb-window-controls");
    expect(caps(el)[1].title).toBe("Restore down");
    expect(caps(el)[1].getAttribute("aria-label")).toBe("Restore down");
    expect(caps(el)[1].querySelectorAll("rect, path").length).toBe(2);
    windowState.maximized = false;
    resizeListeners.forEach((cb) => cb());
    await settle();
    await el.updateComplete;
    expect(caps(el)[1].title).toBe("Maximize");
  });

  it("buttons_call_the_window_actions", async () => {
    const el = await mount("nsb-window-controls");
    const [min, max, close] = caps(el);
    min.click();
    max.click();
    close.click();
    await settle();
    expect(windowCalls).toEqual(["minimize", "zoom", "close"]);
  });

  it("coalesces_a_burst_of_resizes_into_few_reads", async () => {
    await mount("nsb-window-controls");
    const before = windowState.maximizedReads;
    for (let i = 0; i < 50; i++) resizeListeners.forEach((cb) => cb());
    await settle();
    await settle();
    expect(windowState.maximizedReads - before).toBeLessThanOrEqual(2);
  });

  it("stops_listening_when_removed", async () => {
    const el = await mount("nsb-window-controls");
    expect(resizeListeners.length).toBe(1);
    el.remove();
    expect(resizeListeners.length).toBe(0);
  });

  it("titlebar_puts_the_controls_at_the_right_end_and_drops_the_separator", async () => {
    const bar = await mount("nsb-titlebar");
    const kids = [...(bar.shadowRoot?.children ?? [])].map((c) => c.localName);
    expect(kids[kids.length - 1]).toBe("nsb-window-controls");
    expect(kids[0]).not.toBe("nsb-window-controls");
    expect(bar.shadowRoot?.querySelector(".sep")).toBeNull();
  });

  it("titlebar_keeps_the_dots_at_the_start_elsewhere", async () => {
    for (const p of ["mac", "linux"] as const) {
      setPlatform(p);
      const bar = await mount("nsb-titlebar");
      const kids = [...(bar.shadowRoot?.children ?? [])].map((c) => c.localName);
      expect(kids[0]).toBe("nsb-window-controls");
      expect(bar.shadowRoot?.querySelector(".sep")).not.toBeNull();
      expect(kids).not.toContain("nsb-window-controls-end");
      expect(bar.shadowRoot?.querySelectorAll("nsb-window-controls").length).toBe(1);
      bar.remove();
    }
  });
});

describe("windows key defaults", () => {
  afterEach(() => setPlatform("linux"));

  it("full_screen_is_f11_and_minimize_has_no_default", () => {
    setPlatform("windows");
    expect(defaultBindings("fullscreen")).toEqual(["F11"]);
    expect(bindings("fullscreen")).toEqual(["F11"]);
    expect(defaultBindings("minimize")).toEqual([]);
  });

  it("other_actions_fall_back_to_the_linux_defaults", () => {
    setPlatform("windows");
    expect(defaultBindings("palette")).toEqual(["Ctrl+Shift+KeyP"]);
    expect(defaultBindings("new-sandbox")).toEqual(["Ctrl+Shift+KeyN"]);
  });

  it("f11_is_full_screen_on_windows_only", () => {
    const f11 = { metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, key: "F11", code: "F11" };
    setPlatform("windows");
    expect(appKey(f11, false)).toEqual({ kind: "fullscreen" });
    setPlatform("linux");
    expect(appKey(f11, false)).toBeNull();
    setPlatform("mac");
    expect(appKey(f11, true)).toBeNull();
  });

  it("the_docs_table_lists_the_windows_keys", () => {
    setPlatform("windows");
    const rows = Object.fromEntries(keymap().map((b) => [b.action, b.keys]));
    expect(rows["Full screen on / off"]).toBe("F11");
    expect(rows["Minimise the window"]).toBe("Win+Down (system)");
    expect(rows["New sandbox"]).toBe("Ctrl+Shift+N");
    setPlatform("linux");
    const linux = Object.fromEntries(keymap().map((b) => [b.action, b.keys]));
    expect(linux["Full screen on / off"]).toBe("Ctrl+Shift+F");
    expect(linux["Minimise the window"]).toBe("Ctrl+Shift+M");
  });

  it("linux_and_mac_are_unchanged", () => {
    setPlatform("linux");
    expect(defaultBindings("fullscreen")).toEqual(["Ctrl+Shift+KeyF"]);
    expect(defaultBindings("minimize")).toEqual(["Ctrl+Shift+KeyM"]);
    expect(defaultBindings("fullscreen", true)).toEqual([]);
    setPlatform("mac");
    expect(defaultBindings("palette")).toEqual(["Meta+KeyK"]);
  });
});
