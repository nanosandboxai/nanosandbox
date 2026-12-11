// The runtime's lifecycle as the core reports it (`app://runtime-state`,
// desktop/src-tauri/src/runtime_sup.rs): Starting, Running, Restarting
// {attempt}, NeedsAttention {reason, log_line}. The shell keeps the current
// one here so plain-language errors (errors.ts) can say what the runtime is
// doing instead of "not running", and panes can reattach after a restart.
import type { RuntimeFiles } from "./ipc/bindings/RuntimeFiles";
import type { RuntimeState } from "./ipc/bindings/RuntimeState";

/** Window event fired when the runtime answers again after a restart (panes reattach). */
export const RUNTIME_RESTARTED_EVENT = "nsb-runtime-restarted";

let current: RuntimeState | null = null;

/** The last state the shell received (null before the first). */
export function currentRuntimeState(): RuntimeState | null {
  return current;
}

export function setCurrentRuntimeState(state: RuntimeState | null): void {
  current = state;
}

/** Whether the runtime is on its way up (calls wait; pages show loading, not an error). */
export function isStarting(state: RuntimeState | null): boolean {
  return state?.kind === "Starting" || state?.kind === "Restarting";
}

/** A restart that ended well: from Restarting / NeedsAttention back to Running ("Runtime restarted"). */
export function isRecovery(prev: RuntimeState | null, next: RuntimeState): boolean {
  return next.kind === "Running" && (prev?.kind === "Restarting" || prev?.kind === "NeedsAttention");
}

/** Window event asking the shell to run a runtime action (`"repair"`), with its usual confirm. */
export const RUNTIME_ACTION_EVENT = "nsb-runtime-action";

let canRepair = false;

/** Whether this build carries a bundled runtime (Repair installation works); false until known. */
export function currentCanRepair(): boolean {
  return canRepair;
}

export function setCurrentCanRepair(value: boolean): void {
  canRepair = value;
}

/**
 * Why a sandbox can't be created now because of the runtime files (the
 * problem that applies, then the fix), or null. `interactive`: the sandbox
 * has a terminal (the exec agent is needed only then).
 */
export function filesBlock(files: RuntimeFiles | null, interactive: boolean): string | null {
  const p = files?.problems.find((x) => interactive || !x.interactive_only);
  return p && files ? `${p.reason} ${files.fix}` : null;
}

/** The banner's text for missing runtime files: every problem on the first line, the fix on the next; null when none. */
export function filesBanner(files: RuntimeFiles | null): string | null {
  if (!files || files.problems.length === 0) return null;
  return `${files.problems.map((p) => p.reason).join(" ")}\n${files.fix}`;
}
