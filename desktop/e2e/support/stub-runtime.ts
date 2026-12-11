// The runtime's lifecycle in the IPC stub (runtime_sup.rs in the core): it
// runs; a test can make the helper die and come back, or keep failing until
// it needs attention, through `window.__NSB_RUNTIME__`. `runtime_restart`
// and `runtime_repair` bring it back (recorded in `__NSB_RUNTIME_CALLS__`,
// with `runtime_log_open`); `runtime_info` reports the state, the last
// restart, `running` sandboxes (`__NSB_RUNTIME__.setRunning(n)`), other
// clients (`setClients(n)`, null: cannot be counted, as on Linux) and the installed / bundled versions
// (`setInstalled(v)`); `outdated(v)` makes the helper an older one (R2).
// `runtime_files` answers `window.__NSB_RUNTIME_FILES__` (set it with an init
// script before the page loads), else no missing file.
import { emit } from "@tauri-apps/api/event";
import type { RuntimeFiles } from "../../src/ipc/bindings/RuntimeFiles";
import type { RuntimeInfo } from "../../src/ipc/bindings/RuntimeInfo";
import type { RuntimeState } from "../../src/ipc/bindings/RuntimeState";
import type { RuntimeStatus } from "../../src/ipc/bindings/RuntimeStatus";
import type { RuntimeUpdate } from "../../src/ipc/bindings/RuntimeUpdate";
import { RUNTIME_EVENT, RUNTIME_STATE_EVENT } from "../../src/ipc/client";

declare global {
  interface Window {
    /** Drive the stub runtime from a test. */
    __NSB_RUNTIME__?: {
      die(): Promise<void>;
      recover(): Promise<void>;
      fail(): Promise<void>;
      setRunning(n: number): void;
      setClients(n: number | null): void;
      setInstalled(version: string): void;
      outdated(version: string): Promise<void>;
    };
    /** What `runtime_files` answers (none missing when unset). */
    __NSB_RUNTIME_FILES__?: RuntimeFiles;
    /** `runtime_restart` / `runtime_repair` / `runtime_log_open` calls, in order. */
    __NSB_RUNTIME_CALLS__?: string[];
  }
}

/** What the helper last wrote before it gave up (the banner's Details). */
export const STUB_LOG_LINE = "Error: hv_vm_create failed (Hypervisor.framework busy)";

const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

export class RuntimeStub {
  private state: RuntimeState = { kind: "Running" };
  private running = 0;
  private clients: number | null = 0;
  private installed: string | null = null;
  private lastRestart: number | null = null;

  constructor(private readonly status: RuntimeStatus) {
    window.__NSB_RUNTIME__ = {
      die: () => this.set({ kind: "Restarting", attempt: 1 }),
      recover: () => this.set({ kind: "Running" }),
      setRunning: (n) => {
        this.running = n;
      },
      setClients: (n) => {
        this.clients = n;
      },
      setInstalled: (v) => {
        this.installed = v;
      },
      outdated: (v) =>
        emit<RuntimeUpdate>(RUNTIME_EVENT, { status: { ...this.status, runtime_version: v, source: "Running", outdated: true }, error: null }),
      fail: async () => {
        for (let attempt = 1; attempt <= 3; attempt++) {
          await this.set({ kind: "Restarting", attempt });
          await delay(30);
        }
        await this.set({ kind: "NeedsAttention", reason: "Runtime helper exited: the hypervisor is busy.", log_line: STUB_LOG_LINE });
      }
    };
  }

  private set(state: RuntimeState): Promise<void> {
    if (state.kind === "Running" && this.state.kind !== "Running") this.lastRestart = Date.now();
    this.state = state;
    return emit(RUNTIME_STATE_EVENT, state);
  }

  /** `undefined` when `cmd` is not a runtime command. */
  handle(cmd: string): unknown {
    switch (cmd) {
      case "runtime_state":
        return this.state;
      case "runtime_info":
        return {
          state: this.state,
          started_by_app: true,
          spawned: "SpawnedBundled",
          last_restart_ms: this.lastRestart,
          helper_log: "/Users/me/.nanosandbox/logs/helper.log",
          can_repair: true,
          running_sandboxes: this.running,
          other_clients: this.clients,
          installed_version: this.installed ?? this.status.runtime_version,
          bundled_version: this.status.app_version
        } satisfies RuntimeInfo;
      case "runtime_files":
        return window.__NSB_RUNTIME_FILES__ ?? ({ problems: [], fix: "", can_repair: true } satisfies RuntimeFiles);
      case "runtime_log_open":
        (window.__NSB_RUNTIME_CALLS__ ??= []).push(cmd);
        return null;
      case "runtime_restart":
      case "runtime_repair":
        (window.__NSB_RUNTIME_CALLS__ ??= []).push(cmd);
        return (async () => {
          await this.set({ kind: "Restarting", attempt: 1 });
          await delay(100);
          await this.set({ kind: "Running" });
          await emit<RuntimeUpdate>(RUNTIME_EVENT, { status: this.status, error: null });
          return this.status;
        })();
      default:
        return undefined;
    }
  }
}
