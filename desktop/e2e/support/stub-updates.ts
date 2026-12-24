// In-app updates in the IPC stub (updater.rs in the core). `update_get`
// answers the scenario in `window.__NSB_UPDATE__` (set with an init script
// before the page loads): unset is "up_to_date" (checked 2 minutes ago);
// "ready" (0.4.1 downloaded, notes URL), "downloading", "available" (a .deb
// install: notice with the install command), "failed" or "off". The
// switches follow `settings.json` `updates`. `update_check` moves to
// Checking and back to the scenario's answer; `update_restart` is recorded
// in `window.__NSB_UPDATE_CALLS__` (and fails in "failed").
import { emit } from "@tauri-apps/api/event";
import type { UpdateInfo } from "../../src/ipc/bindings/UpdateInfo";
import type { UpdatePhase } from "../../src/ipc/bindings/UpdatePhase";
import { UPDATE_EVENT } from "../../src/ipc/client";

declare global {
  interface Window {
    __NSB_UPDATE__?: "ready" | "downloading" | "available" | "failed" | "off";
    /** `update_check` / `update_restart` calls, in order. */
    __NSB_UPDATE_CALLS__?: string[];
  }
}

const NOTES = "https://github.com/nanosandboxai/nanosandbox/releases/tag/v0.4.1";
const MB = 1024 * 1024;
const DEB = "curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.sh | NANOSB_DESKTOP_FORMAT=deb bash";

function phaseFor(scenario: Window["__NSB_UPDATE__"]): UpdatePhase {
  switch (scenario) {
    case "ready":
      return { kind: "ready", version: "0.4.1", notes: NOTES };
    case "downloading":
      return { kind: "downloading", version: "0.4.1", done_bytes: 38 * MB, total_bytes: 96 * MB };
    case "available":
      return { kind: "available", version: "0.4.1", notes: NOTES };
    case "failed":
      return { kind: "failed", message: "Could not reach the update server (offline?)." };
    case "off":
      return { kind: "off", reason: "This build was made without the update key, so it cannot update itself." };
    default:
      return { kind: "up_to_date" };
  }
}

export class UpdateStub {
  private info: UpdateInfo;

  constructor(version: string) {
    const scenario = window.__NSB_UPDATE__;
    this.info = {
      phase: phaseFor(scenario),
      current_version: version,
      install: scenario === "available" ? "notice" : scenario === "off" ? "unsupported" : "in_app",
      last_checked_ms: Date.now() - 2 * 60_000,
      auto_check: true,
      install_on_quit: false,
      command: scenario === "available" ? DEB : null
    };
  }

  private calls(): string[] {
    window.__NSB_UPDATE_CALLS__ ??= [];
    return window.__NSB_UPDATE_CALLS__;
  }

  private async set(phase: UpdatePhase): Promise<void> {
    this.info = { ...this.info, phase };
    await emit(UPDATE_EVENT, this.info);
  }

  /** The settings stub saved `updates`: follow it. */
  settings(updates: { auto_check: boolean; install_on_quit: boolean }): void {
    this.info = { ...this.info, ...updates };
  }

  /** `undefined` when `cmd` is not an update command. */
  handle(cmd: string): unknown {
    switch (cmd) {
      case "update_get":
        return this.info;
      case "update_check": {
        this.calls().push("update_check");
        const answer = phaseFor(window.__NSB_UPDATE__);
        void this.set({ kind: "checking" }).then(
          () =>
            new Promise<void>((resolve) =>
              setTimeout(() => {
                this.info = { ...this.info, last_checked_ms: Date.now() };
                void this.set(answer).then(resolve);
              }, 300)
            )
        );
        return null;
      }
      case "update_restart":
        this.calls().push("update_restart");
        if (window.__NSB_UPDATE__ === "failed") throw { code: "Internal", message: "No update is ready to install." };
        return null;
      default:
        return undefined;
    }
  }
}
