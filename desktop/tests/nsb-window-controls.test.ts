// The own window controls (Variant A of design/sketches/toolbar-variants.html)
// and the bar's double-click, against a stubbed `@tauri-apps/api/window`.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetWindow, windowCalls } from "./support/window";
import { clearIpc, stubIpc } from "./support/ipc";

vi.mock("@tauri-apps/api/window", async () => (await import("./support/window")).windowModule());

const { NsbWindowControls, LONG_PRESS_MS } = await import("../src/components/nsb-window-controls");
await import("../src/components/nsb-titlebar");

async function mount(): Promise<InstanceType<typeof NsbWindowControls>> {
  const el = document.createElement("nsb-window-controls");
  document.body.append(el);
  await el.updateComplete;
  return el;
}

function dot(el: HTMLElement, cls: string): HTMLButtonElement {
  const b = el.shadowRoot?.querySelector<HTMLButtonElement>(`button.${cls}`);
  if (!b) throw new Error(`no ${cls} dot`);
  return b;
}

/** Let the window call's promise settle. */
const settle = () => new Promise((r) => setTimeout(r, 0));

describe("nsb-window-controls", () => {
  beforeEach(() => {
    resetWindow();
    // Zoom is the core's `window_zoom` (macOS Fill; the bar's double-click follows the system setting).
    stubIpc({ window_zoom: (a) => void windowCalls.push(a.doubleClick ? "zoom:bar" : "zoom") });
  });
  afterEach(() => {
    clearIpc();
    vi.useRealTimers();
    document.body.replaceChildren();
  });

  it("draws_three_dots_in_macos_order", async () => {
    const el = await mount();
    const dots = [...(el.shadowRoot?.querySelectorAll("button") ?? [])];
    expect(dots.map((b) => b.className)).toEqual(["close", "minimize", "zoom"]);
    expect(dots.map((b) => b.getAttribute("aria-label"))).toEqual(["Close window", "Minimise window", "Zoom window"]);
    // Every dot carries its glyph (shown on hover).
    expect(dots.every((b) => b.querySelector("svg") !== null)).toBe(true);
  });

  it("dot_actions_call_the_window_api", async () => {
    const el = await mount();
    dot(el, "close").click();
    dot(el, "minimize").click();
    dot(el, "zoom").click();
    dot(el, "zoom").dispatchEvent(new MouseEvent("click", { altKey: true, bubbles: true }));
    await settle();
    expect(windowCalls).toEqual(["close", "minimize", "zoom", "setFullscreen:true"]);
    // ⌥-click again leaves full screen.
    dot(el, "zoom").dispatchEvent(new MouseEvent("click", { altKey: true, bubbles: true }));
    await settle();
    expect(windowCalls.at(-1)).toBe("setFullscreen:false");
  });

  it("a_long_press_on_zoom_toggles_full_screen_once", async () => {
    vi.useFakeTimers();
    const el = await mount();
    const zoom = dot(el, "zoom");
    zoom.dispatchEvent(new PointerEvent("pointerdown", { button: 0 }));
    await vi.advanceTimersByTimeAsync(LONG_PRESS_MS + 10);
    zoom.dispatchEvent(new PointerEvent("pointerup", { button: 0 }));
    zoom.click();
    await vi.advanceTimersByTimeAsync(1);
    expect(windowCalls).toEqual(["setFullscreen:true"]);
    // A short press is a plain zoom.
    zoom.dispatchEvent(new PointerEvent("pointerdown", { button: 0 }));
    zoom.dispatchEvent(new PointerEvent("pointerup", { button: 0 }));
    zoom.click();
    await vi.advanceTimersByTimeAsync(LONG_PRESS_MS + 10);
    expect(windowCalls).toEqual(["setFullscreen:true", "zoom"]);
  });

  it("dims_while_the_window_is_unfocused", async () => {
    const el = await mount();
    const focus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    window.dispatchEvent(new Event("blur"));
    await el.updateComplete;
    expect(el.hasAttribute("focused")).toBe(false);
    focus.mockReturnValue(true);
    window.dispatchEvent(new Event("focus"));
    await el.updateComplete;
    expect(el.hasAttribute("focused")).toBe(true);
    focus.mockRestore();
  });

  it("double_click_on_empty_bar_space_toggles_maximise", async () => {
    const bar = document.createElement("nsb-titlebar");
    document.body.append(bar);
    await bar.updateComplete;
    expect(bar.hasAttribute("data-tauri-drag-region")).toBe(true);
    const root = bar.shadowRoot;
    const space = root?.querySelector<HTMLElement>(".drag");
    expect(space?.hasAttribute("data-tauri-drag-region")).toBe(true);
    const press = (target: Element | null | undefined, detail: number) => {
      const down = new MouseEvent("mousedown", { detail, button: 0, bubbles: true, composed: true, cancelable: true });
      target?.dispatchEvent(down);
      target?.dispatchEvent(new MouseEvent("mouseup", { detail, button: 0, bubbles: true, composed: true }));
      return down;
    };
    // Tauri's drag script listens on `document`: the bar keeps the double-click to itself.
    const reachedDocument: number[] = [];
    const spy = (e: MouseEvent) => reachedDocument.push(e.detail);
    document.addEventListener("mousedown", spy);
    press(space, 1);
    const twice = press(space, 2);
    // Controls never maximise (nor drag).
    press(root?.querySelector("nsb-window-controls"), 2);
    await settle();
    document.removeEventListener("mousedown", spy);
    expect(windowCalls).toEqual(["zoom:bar"]);
    expect(twice.defaultPrevented).toBe(true);
    expect(reachedDocument).toEqual([1, 2]);
  });
});

describe("nsb-window-controls on macOS", () => {
  afterEach(() => {
    clearIpc();
    document.body.replaceChildren();
  });

  it("draws_no_dots_and_keeps_their_space_for_the_native_traffic_lights", async () => {
    stubIpc({ window_native_controls: () => true });
    const el = document.createElement("nsb-window-controls");
    document.body.append(el);
    await vi.waitFor(() => expect(el.native).toBe(true));
    await el.updateComplete;
    expect(el.shadowRoot!.querySelectorAll("button").length).toBe(0);
    expect(el.hasAttribute("native")).toBe(true);
  });
});
