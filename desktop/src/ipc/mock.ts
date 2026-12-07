// Dev-only mock IPC for visual parity with desktop/design/sketches/index.html.
//
// Loaded only from `main.ts` under `import.meta.env.DEV` when the URL has
// `?mock=ws|sb|first`, so `vite build` drops it (scripts/assert-no-mock.mjs
// checks dist/ for MOCK_MARKER). It answers every IPC command with the same
// sample data the sketch shows: claude a3f9c1 / codex 7be210 / goose c41d08
// (loading) / opencode 91aa4e (headless), and the six Sandboxes rows.
import { Channel } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import type { ApiError } from "./bindings/ApiError";
import type { AppBootstrap } from "./bindings/AppBootstrap";
import type { ChangedFile } from "./bindings/ChangedFile";
import type { CommandOutcome } from "./bindings/CommandOutcome";
import type { McpServer } from "./bindings/McpServer";
import type { MetricsEvent } from "./bindings/MetricsEvent";
import type { Pane } from "./bindings/Pane";
import type { SandboxRow } from "./bindings/SandboxRow";
import type { WorkspaceSnapshot } from "./bindings/WorkspaceSnapshot";
import { METRICS_EVENT, WORKSPACE_EVENT } from "./client";
import type { NsbShell } from "../components/nsb-shell";
import type { NsbSandboxes } from "../components/nsb-sandboxes";
import type { NsbWorkspace } from "../components/nsb-workspace";
import type { RecentProject } from "../components/nsb-first-run";

/** A string only this module contains; the build asserts dist/ lacks it. */
export const MOCK_MARKER = "nsb-dev-mock-ipc";

export type MockScreen = "ws" | "sb" | "first";

export function isMockScreen(value: string): value is MockScreen {
  return value === "ws" || value === "sb" || value === "first";
}

const MIB = 1024 ** 2;
const GIB = 1024 ** 3;
const PROJECT = "~/devdone-labs/nanosandbox";

const BOOTSTRAP: AppBootstrap = {
  version: "0.3.0",
  runtime: {
    helper_socket: "~/.nanosandbox/helper.sock",
    runtime_version: "0.3.0",
    protocol_version: "1.0.0",
    capabilities: ["lifecycle", "exec_pty", "logs", "metrics", "fs", "volumes", "secrets", "snapshots"],
    source: "SpawnedBundled",
    compatible: true,
    runtime_exe: "nanosb-runtime"
  },
  host: { cpu_count: 10, memory_total_bytes: 24 * GIB, memory_available_bytes: 14.9 * GIB, disk_free_bytes: 200 * GIB }
};

function sandboxes(now: number): SandboxRow[] {
  const ago = (ms: number) => now - ms;
  const base = { exit_code: null, ports: [], project: null, branch: null, labels: {} };
  return [
    { ...base, name: "claude-a3f9c1", image: "ghcr.io/nanosandboxai/claude:latest", agent: "claude", model: "opus-4", state: "running", project: PROJECT, branch: "nanosb/a3f9c1", started_at_ms: ago(14 * 60_000) },
    { ...base, name: "codex-7be210", image: "ghcr.io/nanosandboxai/codex:latest", agent: "codex", model: "gpt-5", state: "running", project: PROJECT, branch: "nanosb/7be210", started_at_ms: ago(9 * 60_000) },
    { ...base, name: "goose-c41d08", image: "ghcr.io/nanosandboxai/goose:1.12", agent: "goose", model: "sonnet", state: "starting", project: PROJECT, branch: "nanosb/c41d08", started_at_ms: ago(2_000) },
    { ...base, name: "opencode-91aa4e", image: "ghcr.io/nanosandboxai/opencode:latest", agent: "opencode", model: null, state: "stopped", exit_code: 0, project: PROJECT, started_at_ms: ago(30 * 60_000) },
    { ...base, name: "web-preview", image: "node:22-alpine", agent: null, model: null, state: "running", ports: ["3000→3000"], started_at_ms: ago(2 * 3_600_000) },
    { ...base, name: "pg-test", image: "postgres:17", agent: null, model: null, state: "running", ports: ["5432→5432"], started_at_ms: ago(2 * 3_600_000) }
  ];
}

/** Five CPU samples per running sandbox (the sketch's sparklines), then memory/disk. */
const METRICS: Record<string, { cpu: number[]; mem: number; disk: number }> = {
  "claude-a3f9c1": { cpu: [7, 23, 13, 33, 12], mem: 812 * MIB, disk: 1.9 * GIB },
  "codex-7be210": { cpu: [27, 33, 37, 20, 41], mem: 1.1 * GIB, disk: 1.4 * GIB },
  "web-preview": { cpu: [3, 6, 3, 9, 2], mem: 96 * MIB, disk: 220 * MIB },
  "pg-test": { cpu: [1, 3, 1, 1, 1], mem: 148 * MIB, disk: 310 * MIB }
};

const GOOSE_STEPS = ["Pulled image goose:1.12 (cached)", "Cloned project → nanosb/c41d08", "Booting microVM… 1.4s"];

function pane(id: number, over: Partial<Pane> & Pick<Pane, "sandbox">): Pane {
  return {
    id,
    agent: null,
    display_name: null,
    model: null,
    project: PROJECT,
    branch: null,
    mode: "Interactive",
    status: { kind: "Connected" },
    ...over
  };
}

function workspace(screen: MockScreen): WorkspaceSnapshot {
  if (screen === "first") return { panes: [], focused: null, zoomed: null, hidden: [], rows: 0, cols: 0 };
  return {
    panes: [
      pane(1, { sandbox: "claude-a3f9c1", agent: "claude", model: "opus-4", branch: "nanosb/a3f9c1" }),
      pane(2, { sandbox: "codex-7be210", agent: "codex", model: "gpt-5", branch: "nanosb/7be210" }),
      pane(3, { sandbox: "goose-c41d08", agent: "goose", model: "sonnet", branch: "nanosb/c41d08", status: { kind: "Loading", step: GOOSE_STEPS[0] } }),
      pane(4, { sandbox: "opencode-91aa4e", agent: "opencode", mode: "Headless" }),
      pane(5, { sandbox: "web-preview", project: null })
    ],
    focused: 1,
    zoomed: null,
    hidden: [5],
    rows: 2,
    cols: 2
  };
}

// ── terminal output (sketch `.term`, colours as 24-bit SGR) ─────────────────

const SGR: Record<string, string> = {
  p: "\x1b[38;2;255;107;107m",
  g: "\x1b[38;2;110;231;183m",
  d: "\x1b[38;2;143;137;153m",
  y: "\x1b[38;2;252;211;77m",
  v: "\x1b[38;2;139;123;255m"
};

/** `{d:text}` → coloured text; lines joined with CRLF. */
function ansi(lines: string[]): string {
  return lines.map((l) => l.replace(/\{(\w):([^}]*)\}/g, (_m, c: string, t: string) => `${SGR[c] ?? ""}${t}\x1b[0m`)).join("\r\n");
}

const HIDE_CURSOR = "\x1b[?25l";

const OUTPUT: Record<number, string> = {
  1: ansi([
    "{d:╭─────────────────────────────────────────╮}",
    "{d:│} {p:✻} Welcome to Claude Code              {d:│}",
    "{d:╰─────────────────────────────────────────╯}",
    "{p:>} add a retry to the supervisor client",
    "{g:●} Reading crates/host/src/supervisor/client.rs",
    "{g:●} Update(client.rs)",
    "  {d:⎿  Updated with 18 additions, 3 removals}",
    "{g:●} Bash(cargo test -p nanosb-host)",
    "  {d:⎿}  test result: {g:ok}. 42 passed",
    "{p:>} "
  ]),
  2:
    ansi([
      "{v:codex} {d:›} write docs for helper.sock",
      "",
      "{d:• Explored}",
      "  └ Read nanosb_runtime.rs, runtime-capability-contract.md",
      "{d:• Edited} docs/runtime-setup.md {g:(+34 -2)}",
      "",
      "{y:▌} Working (12s · esc to interrupt)"
    ]) + HIDE_CURSOR,
  4:
    ansi([
      '{d:[headless] -p "bump deps and run tests"}',
      "{d:12:04:11} updating Cargo.lock",
      "{d:12:04:38} cargo test --workspace",
      "{d:12:06:02} {g:✓ exited 0} · 3 files changed",
      "{d:            → Review diff   Keep sandbox   Kill}"
    ]) + HIDE_CURSOR
};

const FILES: ChangedFile[] = [
  { status: "M", path: "crates/host/src/supervisor/client.rs" },
  { status: "M", path: "crates/host/src/lib.rs" },
  { status: "A", path: "crates/host/tests/retry.rs" }
];

const MCP: McpServer[] = [
  { name: "github", enabled: true, command: "github-mcp" },
  { name: "context7", enabled: true, command: "context7-mcp" }
];

const RECENT: RecentProject[] = [
  { path: PROJECT, detail: "2 branches", when: "2h ago" },
  { path: "~/devdone-labs/cloud", when: "yesterday" },
  { path: "~/devdone-labs/nanosandbox-shim", when: "3d ago" }
];

// ── IPC ──────────────────────────────────────────────────────────────────

interface TauriInternals {
  runCallback(id: number, data: unknown): void;
}

function internals(): TauriInternals {
  const w = window as unknown as { __TAURI_INTERNALS__?: TauriInternals };
  if (!w.__TAURI_INTERNALS__) throw new Error("mockIPC is not installed");
  return w.__TAURI_INTERNALS__;
}

const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

function unsupported(cmd: string): ApiError {
  return { code: "Unsupported", message: `${cmd} is not mocked` };
}

class MockBackend {
  private snap: WorkspaceSnapshot;
  private readonly rows: SandboxRow[];

  constructor(private readonly screen: MockScreen) {
    this.snap = workspace(screen);
    this.rows = sandboxes(Date.now());
  }

  private update(fn: (s: WorkspaceSnapshot) => WorkspaceSnapshot): Promise<void> {
    this.snap = fn(this.snap);
    return emit(WORKSPACE_EVENT, this.snap);
  }

  private setStatus(id: number, status: Pane["status"]): Promise<void> {
    return this.update((s) => ({ ...s, panes: s.panes.map((p) => (p.id === id ? { ...p, status } : p)) }));
  }

  /** Walk the loading pane through the sketch's steps. */
  async playLoading(): Promise<void> {
    if (this.screen === "first") return;
    for (const step of GOOSE_STEPS.slice(1)) {
      await delay(60);
      await this.setStatus(3, { kind: "Loading", step });
    }
  }

  private async metrics(names: string[]): Promise<void> {
    const wanted = names.filter((n) => n in METRICS);
    for (let i = 0; i < 5; i++) {
      for (const name of wanted) {
        const m = METRICS[name];
        await emit<MetricsEvent>(METRICS_EVENT, { name, cpu_pct: m.cpu[i], mem_bytes: m.mem, disk_bytes: m.disk });
      }
      await delay(40);
    }
  }

  private ptyOpen(paneId: number, channel: unknown): { pane_id: number } {
    const out = OUTPUT[paneId];
    if (out && channel instanceof Channel) {
      const bytes = new TextEncoder().encode(out);
      setTimeout(() => internals().runCallback(channel.id, { index: 0, message: bytes.buffer }), 20);
      // The headless run has finished: it shows as exited once its output is in.
      if (paneId === 4) setTimeout(() => void this.setStatus(4, { kind: "Exited", code: 0 }), 80);
    }
    return { pane_id: paneId };
  }

  handle(cmd: string, args: Record<string, unknown>): unknown {
    const id = typeof args.id === "number" ? args.id : -1;
    switch (cmd) {
      case "app_bootstrap":
        return BOOTSTRAP;
      case "sandboxes_list":
        return this.rows;
      case "workspace_snapshot":
        return this.snap;
      case "startup_notices":
        return [];
      case "metrics_subscribe":
        void this.metrics(Array.isArray(args.names) ? args.names.filter((n): n is string => typeof n === "string") : []);
        return null;
      case "view_visibility":
      case "pty_input":
      case "pty_resize":
      case "pty_ack":
      case "pty_close":
      case "sandbox_action":
      case "plugin:opener|open_url":
        return null;
      case "pty_open":
        return this.ptyOpen(typeof args.paneId === "number" ? args.paneId : -1, args.onData);
      case "pane_changed_files":
        return id === 1 ? FILES : [];
      case "pane_mcp":
        return id === 1 ? MCP : [];
      case "pane_diff":
        return FILES.map((f) => `${f.status}\t${f.path}`).join("\n");
      case "pane_env_list":
        return [{ key: "GITHUB_TOKEN", masked: "ghp_****" }];
      case "pane_focus":
        return this.update((s) => ({ ...s, focused: id }));
      case "pane_zoom":
        return this.update((s) => ({ ...s, zoomed: s.zoomed === id ? null : id, focused: id }));
      case "pane_hide":
        return this.update((s) => ({ ...s, hidden: [...s.hidden, id], focused: s.focused === id ? null : s.focused }));
      case "pane_show":
        return this.update((s) => ({ ...s, hidden: s.hidden.filter((h) => h !== id) }));
      case "sandboxes_prune_stopped":
        return { removed: [], failed: [] };
      case "command_run":
        return { kind: "Message", text: `(mock) ${String(args.input)}` } satisfies CommandOutcome;
      default:
        throw unsupported(cmd);
    }
  }
}

/**
 * Answer IPC with the sketch's sample data. Call before the shell mounts;
 * returns the screen, or null for an unknown `?mock=` value.
 */
export function installMock(value: string): MockScreen | null {
  if (!isMockScreen(value)) {
    console.warn(`nanosb: unknown ?mock=${value} (use ws, sb or first)`);
    return null;
  }
  const backend = new MockBackend(value);
  mockIPC((cmd, args) => backend.handle(cmd, (args ?? {}) as Record<string, unknown>), { shouldMockEvents: true });
  void backend.playLoading();
  console.info(`nanosb: ${MOCK_MARKER} serving the "${value}" sketch screen`);
  return value;
}

/** Put the mounted shell into the sketch screen's state. */
export async function showScreen(shell: NsbShell, screen: MockScreen): Promise<void> {
  shell.drawLights = true;
  if (screen === "first") shell.recentProjects = RECENT;
  if (screen === "sb") shell.view = "sandboxes";
  await shell.updateComplete;
  if (screen === "sb") {
    const table = shell.shadowRoot?.querySelector<NsbSandboxes>("nsb-sandboxes");
    if (table) table.selected = "claude-a3f9c1";
  }
  if (screen === "ws") {
    await delay(300);
    shell.shadowRoot?.querySelector<NsbWorkspace>("nsb-workspace")?.focusInput("/zoom");
  }
}
