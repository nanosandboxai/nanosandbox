// Start-up steps for the Playwright IPC stub (shape of `startup.rs`
// `StartupProgress`): the sketch's goose pane mid-pull, and the steps a
// stubbed create walks through.
import type { StartupProgress } from "../../src/ipc/bindings/StartupProgress";
import type { StartupStep } from "../../src/ipc/bindings/StartupStep";

const STEPS: readonly [string, string][] = [
  ["clone", "Cloning project"],
  ["prepare", "Preparing sandbox"],
  ["admission", "Checking resources"],
  ["image", "Image"],
  ["rootfs", "Root filesystem"],
  ["network", "Network"],
  ["vm", "Starting microVM"],
  ["guest", "Guest boot"],
  ["agent", "Starting agent"],
  ["attach", "Attaching terminal"],
  // A stop or restart (stopping.rs).
  ["vm-stop", "Stopping the VM"],
  ["cleanup", "Cleaning up"],
  ["save", "Saving project work"]
];

/** The step ids of a stop (`saves`: Kill / Remove of a clone) (stopping.rs `for_stop`). */
export function stopStepIds(saves: boolean): string[] {
  return saves ? ["vm-stop", "cleanup", "save"] : ["vm-stop", "cleanup"];
}

/** The step ids of a restart (stopping.rs `for_restart`): the stop, the boot phases, attach. */
export function restartStepIds(): string[] {
  return ["vm-stop", "cleanup", "admission", "image", "rootfs", "network", "vm", "guest", "attach"];
}

/** The step ids of a create (`cloning`: a project is set; `interactive`: an exec PTY). */
export function createStepIds(cloning: boolean, interactive: boolean): string[] {
  const stop = ["vm-stop", "cleanup", "save"];
  return STEPS.map(([id]) => id).filter((id) => !stop.includes(id) && (id !== "clone" || cloning) && (id !== "agent" || interactive));
}

/** The step ids of a Start (a stopped sandbox started again): the boot phases, the agent, attach. */
export function startStepIds(interactive: boolean): string[] {
  return createStepIds(false, interactive).filter((id) => id !== "prepare");
}

/** What a sandbox whose VM could not load libkrunfw recorded (`state.json` `failure`). */
export const LIBKRUNFW_FAILURE =
  "the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2";

function blank(id: string): StartupStep {
  const label = STEPS.find(([s]) => s === id)?.[1] ?? id;
  return { id, label, state: "pending", started_ms: null, elapsed_ms: null, detail: null, bytes_done: null, bytes_total: null };
}

/** `ids` with the one at `active` running since `now`, earlier ones done (`times[i]` ms each). */
export function startupAt(ids: string[], active: number, now: number, times: number[] = [], detail: string | null = null): StartupProgress {
  return {
    steps: ids.map((id, i): StartupStep => {
      if (i < active) return { ...blank(id), state: "done", elapsed_ms: times[i] ?? 200, detail: id === "image" ? "cached" : null };
      if (i === active) return { ...blank(id), state: "active", started_ms: now, detail };
      return blank(id);
    })
  };
}

/** The sketch's goose pane: three steps done, the image pulling 45 of 120 MB for 2.4 s. */
export function sketchStartup(now: number): StartupProgress {
  const sp = startupAt(createStepIds(true, true), 3, now - 2_400, [600, 300, 100]);
  const image = sp.steps[3];
  sp.steps[3] = { ...image, detail: "pulling ghcr.io/nanosandboxai/goose:1.12 45/120 MB", bytes_done: 45 * 1024 * 1024, bytes_total: 120 * 1024 * 1024 };
  return sp;
}

/** What `pane_boot_log` answers: a supervisor log's last lines. */
export const BOOT_LOG = [
  "2026-12-09T10:00:00Z  INFO nanosb::supervisor: admission ok (512 MB, 1 cpu)",
  "2026-12-09T10:00:00Z  INFO runtime::image: Pulling image ghcr.io/nanosandboxai/goose:1.12",
  "2026-12-09T10:00:01Z  INFO runtime::image: 2/5 layers cached, 3 to download",
  "2026-12-09T10:00:01Z  INFO runtime::image: Downloading 3 layers in parallel"
];
