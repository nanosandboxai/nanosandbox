// The runtime's lifecycle in the IPC stub (runtime_sup.rs in the core): it
// runs; a test can make the helper die and come back, or keep failing until
// it needs attention, through `window.__NSB_RUNTIME__`. `runtime_restart`
// and `runtime_repair` bring it back (recorded in `__NSB_RUNTIME_CALLS__`).
import { emit } from "@tauri-apps/api/event";
import type { RuntimeState } from "../../src/ipc/bindings/RuntimeState";
import type { RuntimeStatus } from "../../src/ipc/bindings/RuntimeStatus";
import { RUNTIME_STATE_EVENT } from "../../src/ipc/client";

declare global {
  interface Window {
    /** Drive the stub runtime from a test. */
    __NSB_RUNTIME__?: { die(): Promise<void>; recover(): Promise<void>; fail(): Promise<void> };
    /** `runtime_restart` / `runtime_repair` calls, in order. */
    __NSB_RUNTIME_CALLS__?: string[];
  }
}

/** What the helper last wrote before it gave up (the banner's Details). */
export const STUB_LOG_LINE = "Error: hv_vm_create failed (Hypervisor.framework busy)";

const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

export class RuntimeStub {
  private state: RuntimeState = { kind: "Running" };

  constructor(private readonly status: RuntimeStatus) {
    window.__NSB_RUNTIME__ = {
      die: () => this.set({ kind: "Restarting", attempt: 1 }),
      recover: () => this.set({ kind: "Running" }),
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
    this.state = state;
    return emit(RUNTIME_STATE_EVENT, state);
  }

  /** `undefined` when `cmd` is not a runtime command. */
  handle(cmd: string): unknown {
    switch (cmd) {
      case "runtime_state":
        return this.state;
      case "runtime_restart":
      case "runtime_repair":
        (window.__NSB_RUNTIME_CALLS__ ??= []).push(cmd);
        return (async () => {
          await this.set({ kind: "Restarting", attempt: 1 });
          await delay(100);
          await this.set({ kind: "Running" });
          return this.status;
        })();
      default:
        return undefined;
    }
  }
}
