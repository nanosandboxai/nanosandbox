// Closing the window or quitting with unsaved edits in the editor drawer
// asks first (Save / Discard / Cancel): Save or Discard goes on, Cancel
// keeps the window; nothing unsaved closes at once.
import { afterEach, describe, expect, it, vi } from "vitest";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import { REMOVING_EVENT, askUnsaved, mayLeave, whileRemoving, onClose, onQuitAsked, reportUnsaved, setUnsavedAsker, type QuitDeps } from "../src/quit-guard";

const deps = (dirty: boolean, answer: boolean, waits = false) => {
  const ask = vi.fn(async () => answer);
  const quit = vi.fn(async () => {});
  return { dirty: () => dirty, ask, waits: async () => waits, quit } satisfies QuitDeps;
};

afterEach(() => {
  setUnsavedAsker(null);
  clearIpc();
});

describe("quit-guard", () => {
  it("a_remove_is_told_from_its_start_to_its_end_even_when_it_fails", async () => {
    const told: string[] = [];
    const on = (e: Event) => {
      const d = (e as CustomEvent<{ name: string; removing: boolean }>).detail;
      told.push(`${d.name}:${d.removing}`);
    };
    window.addEventListener(REMOVING_EVENT, on);
    expect(await whileRemoving("sb-1", async () => (told.push("remove"), 7))).toBe(7);
    await expect(whileRemoving("sb-2", async () => Promise.reject(new Error("still stopping")))).rejects.toThrow("still stopping");
    window.removeEventListener(REMOVING_EVENT, on);
    expect(told).toEqual(["sb-1:true", "remove", "sb-1:false", "sb-2:true", "sb-2:false"]);
  });

  it("goes_on_with_nothing_unsaved_and_asks_otherwise", async () => {
    const ask = vi.fn(async () => false);
    expect(await mayLeave(false, ask)).toBe(true);
    expect(ask).not.toHaveBeenCalled();
    expect(await mayLeave(true, ask)).toBe(false);
    expect(await mayLeave(true, async () => true)).toBe(true);
  });

  it("a_close_with_unsaved_edits_is_held_by_cancel_only", async () => {
    for (const [dirty, answer, prevented, asked] of [
      [false, false, false, false],
      [true, true, false, true],
      [true, false, true, true]
    ] as const) {
      const d = deps(dirty, answer);
      const e = { preventDefault: vi.fn() };
      await onClose(e, d);
      expect(e.preventDefault).toHaveBeenCalledTimes(prevented ? 1 : 0);
      expect(d.ask).toHaveBeenCalledTimes(asked ? 1 : 0);
      expect(d.quit).not.toHaveBeenCalled();
    }
  });

  it("a_close_during_a_discard_keeps_the_window_and_quits", async () => {
    for (const [dirty, answer, quits] of [
      [false, false, 1],
      [true, true, 1],
      [true, false, 0]
    ] as const) {
      const d = deps(dirty, answer, true);
      const e = { preventDefault: vi.fn() };
      await onClose(e, d);
      expect(e.preventDefault).toHaveBeenCalledTimes(1);
      expect(d.quit).toHaveBeenCalledTimes(quits);
    }
  });

  it("quit_goes_on_after_save_or_discard", async () => {
    const saved = deps(true, true);
    await onQuitAsked(saved);
    expect(saved.quit).toHaveBeenCalledTimes(1);
    const cancelled = deps(true, false);
    await onQuitAsked(cancelled);
    expect(cancelled.quit).not.toHaveBeenCalled();
    // Saved meanwhile (the core was told late): quits without asking.
    const clean = deps(false, false);
    await onQuitAsked(clean);
    expect(clean.quit).toHaveBeenCalledTimes(1);
    expect(clean.ask).not.toHaveBeenCalled();
  });

  it("the_shells_asker_answers_for_a_sandbox", async () => {
    expect(await askUnsaved(["web"])).toBe(true);
    const seen: (readonly string[] | null)[] = [];
    setUnsavedAsker(async (s) => {
      seen.push(s);
      return false;
    });
    expect(await askUnsaved(["web"])).toBe(false);
    expect(await askUnsaved()).toBe(false);
    expect(seen).toEqual([["web"], null]);
  });

  it("tells_the_core_only_of_a_change", async () => {
    const sent: unknown[] = [];
    stubIpc({ quit_guard_set: (a) => void sent.push(a.unsaved) });
    reportUnsaved(true);
    reportUnsaved(true);
    reportUnsaved(false);
    await vi.waitFor(() => expect(sent).toEqual([true, false]));
    expect(ipcCalls.filter((c) => c === "quit_guard_set")).toHaveLength(2);
  });
});
