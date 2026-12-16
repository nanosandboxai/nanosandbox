import { describe, expect, it } from "vitest";
import { announcement, checkedText, updateRow } from "../src/updates";
import type { UpdateInfo } from "../src/ipc/bindings/UpdateInfo";
import type { UpdatePhase } from "../src/ipc/bindings/UpdatePhase";

const NOW = 1_800_000_000_000;
const MB = 1024 * 1024;

function info(phase: UpdatePhase, over: Partial<UpdateInfo> = {}): UpdateInfo {
  return {
    phase,
    current_version: "0.4.0",
    install: "in_app",
    last_checked_ms: NOW - 2 * 60_000,
    auto_check: true,
    install_on_quit: false,
    command: null,
    ...over
  };
}

describe("updateRow", () => {
  it("up to date offers Check now with when it checked", () => {
    const r = updateRow(info({ kind: "up_to_date" }), NOW);
    expect(r).toMatchObject({ status: "Nanosandbox is up to date", help: "Checked 2m ago", control: "check", warn: false });
  });

  it("ready offers Restart to update and links the notes only when they are a URL", () => {
    const r = updateRow(info({ kind: "ready", version: "0.4.1", notes: "https://github.com/x/releases/tag/v0.4.1" }), NOW);
    expect(r).toMatchObject({ status: "Nanosandbox 0.4.1 is ready", control: "restart", notes: "https://github.com/x/releases/tag/v0.4.1" });
    expect(r.help).toContain("Running sandboxes keep running.");
    expect(updateRow(info({ kind: "ready", version: "0.4.1", notes: "Fixes" }), NOW).notes).toBeNull();
  });

  it("downloading shows its bytes and progress", () => {
    const r = updateRow(info({ kind: "downloading", version: "0.4.1", done_bytes: 38 * MB, total_bytes: 96 * MB }), NOW);
    expect(r).toMatchObject({ status: "Downloading 0.4.1…", help: "38 MB of 96 MB", control: "progress", progress: { done: 38 * MB, total: 96 * MB } });
    expect(updateRow(info({ kind: "downloading", version: "0.4.1", done_bytes: 5 * MB, total_bytes: null }), NOW).help).toBe("5 MB");
  });

  it("an install that can't update itself gets the command", () => {
    const r = updateRow(info({ kind: "available", version: "0.4.1", notes: null }, { install: "notice", command: "curl … | bash" }), NOW);
    expect(r).toMatchObject({ status: "Nanosandbox 0.4.1 is available", control: "none", command: "curl … | bash" });
  });

  it("a failure is a warning with Check now; off says why", () => {
    expect(updateRow(info({ kind: "failed", message: "offline" }), NOW)).toMatchObject({ status: "Could not check for updates", help: "offline", control: "check", warn: true });
    expect(updateRow(info({ kind: "off", reason: "no key" }), NOW)).toMatchObject({ status: "Updates are off", help: "no key", control: "none" });
    expect(updateRow(info({ kind: "checking" }), NOW).control).toBe("progress");
    expect(updateRow(info({ kind: "idle" }, { last_checked_ms: null }), NOW)).toMatchObject({ status: "Nanosandbox 0.4.0", help: "Not checked yet" });
  });
});

describe("checkedText", () => {
  it("says just now, an age, or never", () => {
    expect(checkedText(info({ kind: "idle" }, { last_checked_ms: NOW - 5_000 }), NOW)).toBe("Checked just now");
    expect(checkedText(info({ kind: "idle" }, { last_checked_ms: NOW - 3 * 3600_000 }), NOW)).toBe("Checked 3h ago");
    expect(checkedText(info({ kind: "idle" }, { last_checked_ms: null }), NOW)).toBe("Not checked yet");
  });
});

describe("announcement", () => {
  it("announces a ready or available version once", () => {
    const seen = new Set<string>();
    const ready = info({ kind: "ready", version: "0.4.1", notes: null });
    expect(announcement(ready, seen)).toEqual({ kind: "ready", version: "0.4.1" });
    seen.add("ready:0.4.1");
    expect(announcement(ready, seen)).toBeNull();
    expect(announcement(info({ kind: "ready", version: "0.4.2", notes: null }), seen)).toEqual({ kind: "ready", version: "0.4.2" });
    expect(announcement(info({ kind: "available", version: "0.4.1", notes: null }), seen)).toEqual({ kind: "available", version: "0.4.1" });
    for (const p of [{ kind: "up_to_date" }, { kind: "checking" }, { kind: "failed", message: "x" }] as UpdatePhase[]) {
      expect(announcement(info(p), new Set())).toBeNull();
    }
  });
});
