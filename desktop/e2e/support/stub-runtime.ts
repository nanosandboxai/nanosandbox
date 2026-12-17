// The runtime's lifecycle in the IPC stub (runtime_sup.rs in the core): it
// runs; a test can make the helper die and come back, or keep failing until
// it needs attention, through `window.__NSB_RUNTIME__`. `runtime_restart`
// and `runtime_repair` bring it back (recorded in `__NSB_RUNTIME_CALLS__`,
// with `runtime_log_open`); `runtime_info` reports the state, the last
// restart, `running` sandboxes (`__NSB_RUNTIME__.setRunning(n)`), other
// clients (`setClients(n)`, null: cannot be counted, as on Linux) and the
// app's runtime folder; `outdated(v)` makes the helper an older one (R2).
// `runtime_files` answers `window.__NSB_RUNTIME_FILES__` (set it with an init
// script before the page loads), else no missing file.
// `startup_get` answers the startup screen's steps: a normal launch, ready
// (the screen never shows), unless `window.__NSB_STARTUP__` (an init script)
// is "first" (a first launch that copies, checks and starts, then Ready),
// "update" (an app update from 0.2.9 with 2 sandboxes running: installed and
// checked, the runtime starting) or "fail" (step 1 failed: no access to
// /dev/kvm). "first" holds at 40 MB of 92 MB and "update" at Start the
// runtime (sketch 6b / 6c) until `window.__NSB_STARTUP_GO__` is set, so a
// test or a parity capture sees a still state. `startup_retry` (recorded in
// `__NSB_RUNTIME_CALLS__`) re-runs them, and they pass.
import { emit } from "@tauri-apps/api/event";
import type { RuntimeFiles } from "../../src/ipc/bindings/RuntimeFiles";
import type { RuntimeInfo } from "../../src/ipc/bindings/RuntimeInfo";
import type { RuntimeState } from "../../src/ipc/bindings/RuntimeState";
import type { RuntimeStatus } from "../../src/ipc/bindings/RuntimeStatus";
import type { RuntimeUpdate } from "../../src/ipc/bindings/RuntimeUpdate";
import type { LaunchChecks } from "../../src/ipc/bindings/LaunchChecks";
import type { LaunchStep } from "../../src/ipc/bindings/LaunchStep";
import { RUNTIME_EVENT, RUNTIME_STATE_EVENT, STARTUP_EVENT } from "../../src/ipc/client";

declare global {
  interface Window {
    /** Drive the stub runtime from a test. */
    __NSB_RUNTIME__?: {
      die(): Promise<void>;
      recover(): Promise<void>;
      fail(): Promise<void>;
      setRunning(n: number): void;
      setClients(n: number | null): void;
      outdated(version: string): Promise<void>;
    };
    /** What `runtime_files` answers (none missing when unset). */
    __NSB_RUNTIME_FILES__?: RuntimeFiles;
    /** `runtime_restart` / `runtime_repair` / `runtime_log_open` / `startup_retry` calls, in order. */
    __NSB_RUNTIME_CALLS__?: string[];
    /** The startup screen's scenario (unset: a normal launch, ready). */
    __NSB_STARTUP__?: "first" | "update" | "fail";
    /** Set by a test to let a held first-launch install finish (see `run`). */
    __NSB_STARTUP_GO__?: boolean;
  }
}

/** What the helper last wrote before it gave up (the banner's Details). */
export const STUB_LOG_LINE = "Error: hv_vm_create failed (Hypervisor.framework busy)";

const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

const MB = 1024 * 1024;
const LABELS: [string, string][] = [
  ["host", "Check this computer"],
  ["install", "Install the runtime"],
  ["files", "Check runtime files"],
  ["start", "Start the runtime"],
  ["data", "Check your data"]
];

function step(id: string, label: string, over: Partial<LaunchStep> = {}): LaunchStep {
  return { id, label, status: "pending", detail: "", fix: null, command: null, repair: false, progress: null, ...over };
}

/** The steps all done (a launch that went through). */
export const STUB_DONE: Record<string, string> = {
  host: "macOS 15.2 · arm64 · Hypervisor.framework available",
  install: "Copied 92 MB to ~/.nanosandbox/desktop/runtime/0.3.0",
  files: "Firmware, network helper, guest agent and signature are in place",
  start: "Answering on desktop/helper.sock",
  data: "6 sandboxes · 7 images"
};

/** The startup screen's steps in the stub (see the header). */
class StartupStub {
  private c: LaunchChecks;

  constructor(version: string) {
    const scenario = window.__NSB_STARTUP__;
    this.c = {
      reason: scenario === "first" ? "first_launch" : scenario === "update" ? "update" : "launch",
      phase: scenario ? "running" : "ready",
      version,
      previous_version: scenario === "update" ? "0.2.9" : null,
      running_sandboxes: scenario === "update" ? 2 : 0,
      platform: "macOS 15.2 · arm64",
      steps: LABELS.map(([id, label]) => step(id, label, scenario ? {} : { status: "done", detail: STUB_DONE[id] })),
      log: [],
      can_repair: true
    };
    if (scenario === "fail") this.fail();
    else if (scenario === "first") void this.run(true);
    else if (scenario === "update") void this.update();
  }

  private fail(): void {
    this.c = {
      ...this.c,
      phase: "failed",
      platform: "Linux 6.8.0 · x86_64",
      steps: LABELS.map(([id, label], i) =>
        i === 0
          ? step(id, label, {
              status: "failed",
              detail: "You cannot read and write /dev/kvm, so sandboxes cannot start.",
              fix: "Add yourself to the kvm group with this command, then log out and back in.",
              command: "sudo usermod -aG kvm $USER"
            })
          : step(id, label, { status: "skipped", detail: "Waiting for the step above" })
      ),
      log: ["  0.0 s  Check this computer failed: You cannot read and write /dev/kvm, so sandboxes cannot start."]
    };
  }

  private async set(f: (c: LaunchChecks) => LaunchChecks): Promise<void> {
    this.c = f(this.c);
    await emit(STARTUP_EVENT, this.c);
  }

  private async mark(id: string, over: Partial<LaunchStep>): Promise<void> {
    await this.set((c) => ({ ...c, steps: c.steps.map((s) => (s.id === id ? { ...s, ...over } : s)), log: over.status === "done" ? [...c.log, `${s0(c)}  ${label(id)}: ${over.detail ?? ""}`] : c.log }));
  }

  /** Every step in turn (the install with its bar when `copy`), then Ready. */
  private async run(copy: boolean): Promise<void> {
    await delay(50);
    await this.set((c) => ({ ...c, phase: "running", steps: LABELS.map(([id, label]) => step(id, label)) }));
    await this.mark("host", { status: "done", detail: STUB_DONE.host });
    if (copy) {
      for (const done of [0, 18, 40]) {
        await this.mark("install", { status: "running", detail: `Copying files · ${done} MB of 92 MB`, progress: { done_bytes: done * MB, total_bytes: 92 * MB } });
        await delay(250);
      }
      // Hold mid-copy (sketch 6b's 40 MB) until the test has looked at the
      // running install, so a slow page load never finds it already done.
      await go();
    }
    await this.mark("install", { status: "done", detail: copy ? STUB_DONE.install : "Already installed", progress: null });
    for (const id of ["files", "start", "data"]) {
      await this.mark(id, { status: "running", detail: "" });
      await delay(120);
      await this.mark(id, { status: "done", detail: STUB_DONE[id] });
    }
    await delay(120);
    await this.set((c) => ({ ...c, phase: "ready" }));
  }

  /** An app update (sketch 6c): installed and checked, then hold while the runtime starts. */
  private async update(): Promise<void> {
    await delay(50);
    await this.mark("host", { status: "done", detail: STUB_DONE.host });
    await this.mark("install", { status: "done", detail: STUB_DONE.install });
    await this.mark("files", { status: "done", detail: STUB_DONE.files });
    await this.mark("start", { status: "running", detail: "Starting the runtime…" });
    await go();
    await this.mark("start", { status: "done", detail: STUB_DONE.start });
    await this.mark("data", { status: "done", detail: STUB_DONE.data });
    await delay(120);
    await this.set((c) => ({ ...c, phase: "ready" }));
  }

  get(): LaunchChecks {
    return this.c;
  }

  retry(): void {
    void this.run(false);
  }
}

/** Wait for `window.__NSB_STARTUP_GO__`. */
async function go(): Promise<void> {
  while (!window.__NSB_STARTUP_GO__) await delay(50);
}

function label(id: string): string {
  return LABELS.find(([i]) => i === id)?.[1] ?? id;
}

function s0(c: LaunchChecks): string {
  return `${(c.log.length * 0.1).toFixed(1).padStart(5)} s`;
}

export class RuntimeStub {
  private state: RuntimeState = { kind: "Running" };
  private running = 0;
  private clients: number | null = 0;
  private lastRestart: number | null = null;
  private readonly startup: StartupStub;

  constructor(private readonly status: RuntimeStatus) {
    this.startup = new StartupStub(status.app_version);
    window.__NSB_RUNTIME__ = {
      die: () => this.set({ kind: "Restarting", attempt: 1 }),
      recover: () => this.set({ kind: "Running" }),
      setRunning: (n) => {
        this.running = n;
      },
      setClients: (n) => {
        this.clients = n;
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
          runtime_dir: `/Users/me/.nanosandbox/desktop/runtime/${this.status.app_version}`,
          runtime_dir_version: this.status.app_version
        } satisfies RuntimeInfo;
      case "runtime_files":
        return window.__NSB_RUNTIME_FILES__ ?? ({ problems: [], fix: "", can_repair: true } satisfies RuntimeFiles);
      case "runtime_log_open":
        (window.__NSB_RUNTIME_CALLS__ ??= []).push(cmd);
        return null;
      case "startup_get":
        return this.startup.get();
      case "startup_retry":
        (window.__NSB_RUNTIME_CALLS__ ??= []).push(cmd);
        this.startup.retry();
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
