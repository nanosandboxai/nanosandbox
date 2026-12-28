import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TOAST_MS, toast, type NsbToast } from "../src/toast";
import { mount, part, settle } from "./helpers";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("nsb-toast", () => {
  it("is a status for success / info and an alert for errors", async () => {
    const el = await mount("nsb-toast", (t) => {
      t.tone = "success";
      t.heading = "Snapshot saved";
      t.message = "api-refactor · snap-0412";
    });
    expect(part(el, ".toast").getAttribute("role")).toBe("status");
    expect(part(el, "b").textContent).toBe("Snapshot saved");
    expect(part(el, ".body").textContent).toContain("snap-0412");
    el.tone = "error";
    await settle(el);
    expect(part(el, ".toast").getAttribute("role")).toBe("alert");
  });

  it("warning has its own triangle glyph and the amber bar", async () => {
    const el = await mount("nsb-toast", (t) => {
      t.tone = "warning";
      t.heading = "Drag-and-drop unavailable";
    });
    expect(el.getAttribute("tone")).toBe("warning");
    expect(part(el, ".toast").getAttribute("role")).toBe("status");
    expect(part(el, "svg.glyph path")?.getAttribute("d")).toBe("M12 3.5 2.5 20h19z");
    const css = [...(el.shadowRoot?.adoptedStyleSheets ?? [])].map((s) => [...s.cssRules].map((r) => r.cssText).join("\n")).join("\n");
    expect(css).toMatch(/:host\(\[tone="warning"\]\)\s*\{[^}]*--_bar:\s*var\(--_warn\)/);
    el.tone = "info";
    await settle(el);
    expect(part(el, "svg.glyph path")?.getAttribute("d")).not.toBe("M12 3.5 2.5 20h19z");
  });

  it("wraps long words in a column that can shrink, with the full title as a tooltip", async () => {
    const ref = "Could not pull ghcr.io/nanosandboxai/nanosandbox/claude:latest";
    const el = await mount("nsb-toast", (t) => {
      t.tone = "error";
      t.heading = ref;
      t.message = "x".repeat(400);
    });
    const text = part(el, ".text");
    // Without these the grid column grows to the longest word and runs past the edge.
    const css = [...(el.shadowRoot?.adoptedStyleSheets ?? [])].map((s) => [...s.cssRules].map((r) => r.cssText).join("\n")).join("\n");
    expect(css).toMatch(/\.text\s*\{[^}]*min-width:\s*0/);
    expect(css).toMatch(/\.text\s*\{[^}]*overflow-wrap:\s*anywhere/);
    expect(text.querySelector("b")?.getAttribute("title")).toBe(ref);
  });

  it("toast() stacks toasts in one labelled toaster that is not a live region itself", async () => {
    const a = toast({ tone: "success", heading: "One" });
    const b = toast({ heading: "Two" });
    const host = document.querySelector("nsb-toaster");
    expect(host?.children.length).toBe(2);
    expect(a.parentElement).toBe(host);
    expect(b.parentElement).toBe(host);
    expect(host?.getAttribute("role")).toBe("region");
    expect(host?.getAttribute("aria-label")).toBe("Notifications");
    // Each toast is its own live region (status / alert): no double announcement.
    expect(host?.hasAttribute("aria-live")).toBe(false);
    await settle(a);
    expect(part(a, ".toast").getAttribute("role")).toBe("status");
    await vi.advanceTimersByTimeAsync(20);
    expect(part(a, ".toast").classList.contains("open")).toBe(true);
  });

  it("auto-dismisses after 5 s and fires close", async () => {
    const t = toast({ heading: "Saved" });
    const closed = vi.fn();
    t.addEventListener("close", closed);
    await vi.advanceTimersByTimeAsync(TOAST_MS - 10);
    expect(t.isConnected).toBe(true);
    await vi.advanceTimersByTimeAsync(10);
    await settle(t);
    expect(part(t, ".toast").classList.contains("open")).toBe(false);
    await vi.advanceTimersByTimeAsync(200);
    expect(closed).toHaveBeenCalledOnce();
    expect(t.isConnected).toBe(false);
  });

  it("pauses while hovered and resumes with the time left", async () => {
    const t = toast({ heading: "Saved" });
    await vi.advanceTimersByTimeAsync(3000);
    t.dispatchEvent(new Event("pointerenter"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(t.isConnected).toBe(true);
    t.dispatchEvent(new Event("pointerleave"));
    await vi.advanceTimersByTimeAsync(1900);
    expect(t.isConnected).toBe(true);
    await vi.advanceTimersByTimeAsync(400);
    expect(t.isConnected).toBe(false);
  });

  it("pauses while focused", async () => {
    const t = toast({ heading: "Saved" });
    t.dispatchEvent(new Event("focusin"));
    await vi.advanceTimersByTimeAsync(TOAST_MS * 2);
    expect(t.isConnected).toBe(true);
  });

  it("stays up with actions; an action click runs and dismisses", async () => {
    const retry = vi.fn();
    const t: NsbToast = toast({ tone: "error", heading: "Couldn't start codex", actions: [{ label: "Retry", onClick: retry }, { label: "View logs" }] });
    await settle(t);
    const buttons = t.querySelectorAll("nsb-button");
    expect(buttons.length).toBe(2);
    expect(buttons[0].variant).toBe("outline");
    expect(buttons[1].variant).toBe("ghost");
    expect(part(t, ".acts").hidden).toBe(false);
    await vi.advanceTimersByTimeAsync(TOAST_MS * 3);
    expect(t.isConnected).toBe(true);
    buttons[0].click();
    expect(retry).toHaveBeenCalledOnce();
    await vi.advanceTimersByTimeAsync(200);
    expect(t.isConnected).toBe(false);
  });

  it("the dismiss button closes it; a toast outside a toaster only hides", async () => {
    const el = await mount("nsb-toast", (t) => {
      t.heading = "Update available";
      t.duration = 0;
    });
    part(el, "nsb-icon-button").click();
    await vi.advanceTimersByTimeAsync(200);
    expect(el.isConnected).toBe(true);
    expect(el.hidden).toBe(true);
  });
});
