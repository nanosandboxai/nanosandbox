// Test-only IPC stub for the Playwright suites (and visual parity with
// desktop/design/sketches/index.html). The app has no mock: this module lives
// outside src/, is bundled by e2e/support/global-setup.ts and injected with
// `page.addInitScript` (e2e/support/app.ts `openScreen`), where it replaces
// `window.__TAURI_INTERNALS__` before the app boots. Screens:
// ws|ws-grid|sb|vol|vol-idle|img|img-nocap|first|new|pal|secrets|settings|artifacts|skills|mcp|import (plus a
// drawer tab, logs|files|snapshots|env, on `sb`). scripts/assert-no-mock.mjs
// fails the build if STUB_MARKER ever reaches dist/. It answers every IPC
// command with the same sample data the sketch shows: claude a3f9c1 / codex 7be210 / goose c41d08
// (loading) / opencode 91aa4e (headless), the six Sandboxes rows, the New
// agent sheet's four agents, the palette's `/k` completions, and the drawer
// tabs' / Volumes data (stub-drawer.ts), the Secrets / Environment stores
// and Settings pages (settings.json: stub-settings.ts), project switcher and upload progress (stub-pages.ts), and
// the slash commands' tables, details and confirms (stub-commands.ts),
// and Import sandbox.yml's preview and apply (stub-import.ts).
import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type { ApiError } from "../../src/ipc/bindings/ApiError";
import type { AppBootstrap } from "../../src/ipc/bindings/AppBootstrap";
import type { ChangedFile } from "../../src/ipc/bindings/ChangedFile";
import type { CommandOutcome } from "../../src/ipc/bindings/CommandOutcome";
import type { FileView } from "../../src/ipc/bindings/FileView";
import type { OpenedFile } from "../../src/ipc/bindings/OpenedFile";
import type { RepoChanges } from "../../src/ipc/bindings/RepoChanges";
import type { Doubt } from "../../src/ipc/bindings/Doubt";
import type { MetricsEvent } from "../../src/ipc/bindings/MetricsEvent";
import type { Pane } from "../../src/ipc/bindings/Pane";
import type { PtyExit } from "../../src/ipc/bindings/PtyExit";
import type { AgentSession } from "../../src/ipc/bindings/AgentSession";
import type { SessionList } from "../../src/ipc/bindings/SessionList";
import type { PaneKilled } from "../../src/ipc/bindings/PaneKilled";
import type { SandboxRow } from "../../src/ipc/bindings/SandboxRow";
import type { WorkspaceSnapshot } from "../../src/ipc/bindings/WorkspaceSnapshot";
import type { AgentOption } from "../../src/ipc/bindings/AgentOption";
import type { NewAgentReq } from "../../src/ipc/bindings/NewAgentReq";
import type { OwnVar } from "../../src/ipc/bindings/OwnVar";
import type { PaletteItem } from "../../src/ipc/bindings/PaletteItem";
import type { LogLineDto } from "../../src/ipc/bindings/LogLineDto";
import type { RecentProject as RecentProjectEntry } from "../../src/ipc/bindings/RecentProject";
import { METRICS_EVENT, PANE_FILES_EVENT, PANE_SESSIONS_EVENT, PTY_EXIT_EVENT, SANDBOXES_EVENT, WORKSPACE_EVENT } from "../../src/ipc/client";
import type { AttachPane } from "../../src/ipc/bindings/AttachPane";
import type { SandboxList } from "../../src/ipc/bindings/SandboxList";
import type { SandboxesPatch } from "../../src/ipc/bindings/SandboxesPatch";
import { ENDED_UNSEEN, VolumesStub, drawerHandle, stalledPull, VOLUMES } from "./stub-drawer";
import { stubCommand, stubConfirm } from "./stub-commands";
import type { ConfirmAction } from "../../src/ipc/bindings/ConfirmAction";
import { AddOnStub } from "./stub-addon";
import { PagesStub } from "./stub-pages";
import { RuntimeStub } from "./stub-runtime";
import { DISK_SAVED, SettingsStub } from "./stub-settings";
import { McpStub } from "./stub-mcp";
import { ArtifactsStub } from "./stub-artifacts";
import { SkillsStub } from "./stub-skills";
import { STUB_MANIFEST, importHandle } from "./stub-import";
import { channelId } from "./channel";
import type { DrawerTab } from "../../src/drawer";
import type { NsbShell } from "../../src/components/nsb-shell";
import type { NsbSandboxes } from "../../src/components/nsb-sandboxes";
import type { HomeChoice } from "../../src/ipc/bindings/HomeChoice";
import type { NsbVolumes } from "../../src/components/nsb-volumes";
import type { NsbImages } from "../../src/components/nsb-images";
import { gridDims } from "../../src/workspace";
import type { StartupProgress } from "../../src/ipc/bindings/StartupProgress";
import type { EntryInput } from "../../src/ipc/bindings/EntryInput";
import type { CreateCheck } from "../../src/ipc/bindings/CreateCheck";
import type { BranchChanges } from "../../src/ipc/bindings/BranchChanges";
import type { BranchSummary } from "../../src/ipc/bindings/BranchSummary";
import type { PrInfo } from "../../src/ipc/bindings/PrInfo";
import type { PrRequest } from "../../src/ipc/bindings/PrRequest";
import { UpdateStub } from "./stub-updates";
import { BOOT_LOG, LIBKRUNFW_FAILURE, createStepIds, restartStepIds, sketchStartup, startStepIds, startupAt, stopStepIds } from "./stub-startup";

declare global {
  interface Window {
    /**
     * Restore the codex pane on a sandbox whose VM could not start (its pane
     * shows Start); `"plain"`: on a sandbox that stopped cleanly ("The sandbox
     * is not running.").
     */
    __NSB_STOPPED_PANE__?: boolean | "plain" | "unseen";
    /** A restart's reboot takes 3 s (a Stop can come in meanwhile). */
    __NSB_SLOW_RESTART__?: boolean;
    /**
     * While true `sandbox_action` stays pending (rows show their in-flight
     * spinner); `__NSB_HOLD_ACTIONS__ = false` lets the held ones answer.
     */
    __NSB_HOLD_ACTIONS__?: boolean;
    /**
     * With `__NSB_HOLD_ACTIONS__`: a held Start / Restart of a stopped
     * sandbox boots meanwhile, so its row reads starting (the core's Restart
     * answers only once the sandbox runs).
     */
    __NSB_BOOT_WHILE_HELD__?: boolean;
    /** `sandbox_action` restarts, by sandbox name. */
    __NSB_RESTARTS__?: string[];
    /** `pane_retry` calls, by pane id. */
    __NSB_RETRIES__?: number[];
    /** `store_save` calls (kind and input), in order. */
    __NSB_STORE_SAVES__?: { kind: string; input: EntryInput }[];
    /** The project of a new sandbox has a home volume; `by` uses it now (null: it is free). */
    __NSB_HOME__?: { by: string | null };
    /** The answers `pane_retry` got about a home in use, in order. */
    __NSB_HOME_ANSWERS__?: (HomeChoice | null)[];
    /** `agent_create` requests, in order (the sheet's picks: ids, never a value). */
    __NSB_CREATE_REQS__?: NewAgentReq[];
    /** The variables only for the sandbox that came with each of them. */
    __NSB_CREATE_OWN__?: OwnVar[][];
    /**
     * An interactive agent pane's `pty_open` names its agent (`PtyHandle.agent`)
     * and the agent starts slowly: "Starting background server..." at once,
     * its full-screen UI (the alternate screen) after this many ms.
     */
    __NSB_SLOW_AGENT__?: number;
    /** With {@link __NSB_SLOW_AGENT__}: the banner is printed once and never moves (no spinner). */
    __NSB_STATIC_BANNER__?: boolean;
    /** `pty_open` answers this many ms after its Connected snapshot (default 0: right after it). */
    __NSB_SLOW_OPEN_ANSWER__?: number;
    /** Each step of a stub stop takes this many ms (default 300). */
    __NSB_SLOW_STOP__?: number;
    /** How long a stub remove shows Removing, in ms (default 50). */
    __NSB_SLOW_REMOVE__?: number;
    /** Why the project work of a killed pane can't be saved. */
    __NSB_UNSAVED__?: string;
    /** Remove of this sandbox answers UnsavedWork (Windows, sketch 2c⁗′) unless asked to remove it anyway. */
    __NSB_DISK_ONLY__?: string;
    /** This sandbox works on its own disk and is all saved: Remove answers SavedWork, Recreate says what it loses (2c⁗″, 2c⁗‴). */
    __NSB_DISK_SAVED__?: string;
    /** This sandbox was started by v0.3.0: the core's `ends_with_run` while it runs (2c⁗⁗). */
    __NSB_ENDS__?: string;
    /** The arguments of each recreate asked for. */
    __NSB_RECREATED__?: unknown[];
    /** A stop asked for outlives its grace: the core marks it `overdue` after this many ms. */
    __NSB_OVERDUE__?: number;
    /** The app was relaunched while claude-a3f9c1 stops: the core goes on showing it (activity.rs `seed`); it stops after this many ms. */
    __NSB_STOPPING_AT_LAUNCH__?: number;
    /** Every state the stub's core sent for a sandbox, in order ("claude-a3f9c1:stopping"). */
    __NSB_ROW_STATES__?: string[];
    /** The claude pane of `ws` works in a folder (folder mode: no clone). */
    __NSB_FOLDER_PANE__?: boolean;
    /** `pty_open` calls in order: the pane and whether its agent continued its last conversation (`PtyHandle.resumed`), and the conversation it resumed by id. */
    __NSB_PTY_OPENS__?: { paneId: number; resumed: boolean; sessionId?: string }[];
    /** `pane_start` calls in order: the pane, a new conversation, the chosen one. */
    __NSB_STARTS__?: { paneId: number; fresh: boolean; sessionId: string | null }[];
    /** `pane_sessions` answers after this many ms (the sheet's skeleton). */
    __NSB_SLOW_SESSIONS__?: number;
    /** `pane_sessions` lists no conversation. */
    __NSB_NO_SESSIONS__?: boolean;
    /** `pane_sessions` lists this many conversations (more than the stub's four; the panel's Show all). */
    __NSB_MANY_SESSIONS__?: number;
    /** Reads of `pane_sessions` so far, by pane. */
    __NSB_SESSION_READS__?: Record<number, number>;
    /** The agent of this pane saves its open conversation as `title` and the app says so (`app://pane-sessions`). */
    __NSB_SAVE_CONVERSATION__?: (paneId: number, title: string) => void;
    /** `pane_session_delete` calls in order: the pane and the conversation. */
    __NSB_SESSION_DELETES__?: { paneId: number; sessionId: string }[];
    /** How many `logs_recent` reads fail as an unreadable log file. */
    __NSB_LOG_READ_FAILS__?: number;
    /** `sandboxes_drawer_width_set` widths, in order (e2e/sandbox-drawer.spec.ts). */
    __NSB_SB_DRAWER_WIDTHS__?: number[];
    /** `pane_pr_create` requests, in order. */
    __NSB_PR_CREATES__?: PrRequest[];
    /** `pane_pr_info` says gh is not installed (Create is Push and open). */
    __NSB_NO_GH__?: boolean;
    /** Every byte sent to a terminal (`pty_input`), in order. */
    __NSB_PTY_INPUT__?: number[];
    /** The claude pane works directly in a Git worktree on feat/retry (sketch 3p). */
    __NSB_FOLDER_GIT__?: boolean;
    /** The claude pane's project holds two repositories (sketch 3o). */
    __NSB_REPOS__?: boolean;
    /** The claude pane's sandbox has no project: its files are in the guest (sketch 3l). */
    __NSB_NO_PROJECT__?: boolean;
    /** The first save of a group finds other copies at the destination (sketch 3l's ask). */
    __NSB_SAVE_DIFFERS__?: boolean;
    /** What `sandboxes_unsaved_files` answers, by sandbox (sketch 3n / 3n′). */
    __NSB_LOST_FILES__?: Record<string, { groups: { group: string; name: string; files: number }[]; unknown: boolean }>;
    /** `sandbox_save_files` calls in order, and `sandbox_stop_and_remove`'s. */
    __NSB_SB_SAVES__?: { name: string; group: string; dest: string | null }[];
    __NSB_REMOVED__?: string[];
    /** `pane_save_files` calls in order. */
    __NSB_SAVES__?: { group: string; dest: string | null; mode: string }[];
    /** `pane_pr_info` of a folder on its default branch, with what to be sure of (sketch 3j′). */
    __NSB_PR_DOUBTS__?: boolean;
    /** `pane_file_view` calls in order: path and whole. */
    __NSB_FILE_VIEWS__?: { path: string; whole: boolean }[];
    /** `pane_file_open` calls in order: path and reference. */
    __NSB_FILE_OPENS__?: { path: string; reference: string | null }[];
    /** `pane_file_save` calls in order. */
    __NSB_FILE_SAVES__?: { path: string; text: string; sha256: string; force: boolean }[];
    /** `pane_commit` calls in order. */
    __NSB_COMMITS__?: { repo: string; paths: string[]; message: string }[];
    /** Set: `pane_commit` is refused (the agent changed the index meanwhile). */
    __NSB_COMMIT_FAILS__?: boolean;
    /** How often `pane_repos` was asked. */
    __NSB_REPOS_READS__?: number;
    /** The agent writes `text` into `path` of the claude pane (`app://pane-files` follows). */
    __NSB_AGENT_WRITES__?: (path: string, text: string) => void;
    /** `pane_push_branch` calls in order. */
    __NSB_PUSHES__?: { repo: string; shown: string; head: string }[];
  }
}

/** A string only the stub contains; the build asserts dist/ lacks it. */
export const STUB_MARKER = "nsb-dev-mock-ipc";

export type StubScreen =
  | "ws"
  | "ws-grid"
  | "sb"
  | "vol"
  | "vol-idle"
  | "vol-empty"
  | "vol-new"
  | "vol-old"
  | "vol-unshared"
  | "img"
  | "img-pull"
  | "img-nocap"
  | "first"
  | "new"
  | "pal"
  | "secrets"
  | "env"
  | "settings"
  | "artifacts"
  | "skills"
  | "mcp"
  | "import";

const SCREENS: readonly StubScreen[] = [
  "ws",
  "ws-grid",
  "sb",
  "vol",
  "vol-idle",
  "vol-empty",
  "vol-new",
  "vol-old",
  "vol-unshared",
  "img",
  "img-pull",
  "img-nocap",
  "first",
  "new",
  "pal",
  "secrets",
  "env",
  "settings",
  "artifacts",
  "skills",
  "mcp",
  "import"
];

const TABS: readonly DrawerTab[] = ["overview", "logs", "files", "snapshots", "env", "skills", "mcp"];

/** The drawer tab asked for on the `sb` screen (overview by default). */
export function stubTab(value: string | null): DrawerTab {
  return TABS.find((t) => t === value) ?? "overview";
}

export function isStubScreen(value: string): value is StubScreen {
  return (SCREENS as readonly string[]).includes(value);
}

const MIB = 1024 ** 2;
const GIB = 1024 ** 3;
const PROJECT = "~/devdone-labs/nanosandbox";

const BOOTSTRAP: AppBootstrap = {
  version: "0.3.0",
  runtime: {
    helper_socket: "~/.nanosandbox/desktop/helper.sock",
    runtime_version: "0.3.0",
    protocol_version: "1.0.0",
    capabilities: ["lifecycle", "pause", "restart", "exec_pty", "logs", "metrics", "fs", "volumes", "host_volumes", "shared_volumes", "secrets", "snapshots", "fs_write_relay"],
    source: "SpawnedBundled",
    compatible: true,
    runtime_exe: "nanosb-runtime",
    app_version: "0.3.0",
    outdated: false
  },
  host: { cpu_count: 10, memory_total_bytes: 24 * GIB, memory_available_bytes: 14.9 * GIB, disk_free_bytes: 200 * GIB }
};

/** What the core says of a sandbox that v0.3.0 started. */
const endsWithRun = (name: string): string =>
  `An older nanosb runs '${name}', and all its files outside mounted folders (/root, installed packages) end with that run. While it runs, \`cp -Rp /Users/me/.nanosandbox/bundles/138489cd-d368-4a68-8371-9e1069518001/rootfs ${name}-files\` copies its whole disk into the current folder. To bring files back, put them into a folder that is mounted into the sandbox (its project, a volume).`;

function sandboxes(now: number): SandboxRow[] {
  return allSandboxes(now).map((r) => (r.name === window.__NSB_ENDS__ && r.state !== "stopped" ? { ...r, ends_with_run: endsWithRun(r.name) } : r));
}

function allSandboxes(now: number): SandboxRow[] {
  const ago = (ms: number) => now - ms;
  const base = { overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project: null, branch: null, labels: {} };
  return [
    {
      ...base,
      name: "claude-a3f9c1",
      image: "ghcr.io/nanosandboxai/claude:latest",
      agent: "claude",
      model: "opus-4",
      state: "running",
      project_id: null, folders: [], project: PROJECT,
      branch: "nanosb/a3f9c1",
      started_at_ms: ago(14 * 60_000),
      // As the core reads them (the drawer's folded Labels).
      labels: { "nanosb.agent": "claude", "nanosb.model": "opus-4", "nanosb.project": PROJECT, "nanosb.branch": "nanosb/a3f9c1" }
    },
    { ...base, name: "codex-7be210", image: "ghcr.io/nanosandboxai/codex:latest", agent: "codex", model: "gpt-5", state: "running", project_id: null, folders: [], project: PROJECT, branch: "nanosb/7be210", started_at_ms: ago(9 * 60_000) },
    { ...base, name: "goose-c41d08", image: "ghcr.io/nanosandboxai/goose:1.12", agent: "goose", model: "sonnet", state: "starting", project_id: null, folders: [], project: PROJECT, branch: "nanosb/c41d08", started_at_ms: ago(2_000) },
    { ...base, name: "opencode-91aa4e", image: "ghcr.io/nanosandboxai/opencode:latest", agent: "opencode", model: null, state: "stopped", exit_code: 0, project_id: null, folders: [], project: PROJECT, started_at_ms: ago(30 * 60_000) },
    { ...base, name: "web-preview", image: "node:22-alpine", agent: null, model: null, state: "running", ports: ["3000→3000"], project_id: null, folders: [], started_at_ms: ago(2 * 3_600_000) },
    { ...base, name: "pg-test", image: "postgres:17", agent: null, model: null, state: "running", ports: ["5432→5432"], project_id: null, folders: [], started_at_ms: ago(2 * 3_600_000) }
  ];
}

/** Five CPU samples per running sandbox (the sketch's sparklines), then memory/disk. */
const METRICS: Record<string, { cpu: number[]; mem: number; disk: number; total?: number }> = {
  "claude-a3f9c1": { cpu: [7, 23, 13, 33, 12], mem: 812 * MIB, disk: 1.9 * GIB, total: 4 * GIB },
  "codex-7be210": { cpu: [27, 33, 37, 20, 41], mem: 1.1 * GIB, disk: 1.4 * GIB },
  "web-preview": { cpu: [3, 6, 3, 9, 2], mem: 96 * MIB, disk: 220 * MIB },
  "pg-test": { cpu: [1, 3, 1, 1, 1], mem: 148 * MIB, disk: 310 * MIB }
};


/**
 * `s` with rows × cols for what it places (as `store.rs` `snapshot`): the
 * zoomed pane or, in Tabs, the active tab alone; else every visible pane.
 */
function withDims(s: Omit<WorkspaceSnapshot, "rows" | "cols">): WorkspaceSnapshot {
  const visible = s.panes.length - s.hidden.length;
  const n = s.zoomed !== null ? 1 : s.layout === "tabs" ? Math.min(visible, 1) : visible;
  return { ...s, ...gridDims(n) };
}

function pane(id: number, over: Partial<Pane> & Pick<Pane, "sandbox">): Pane {
  const p: Pane = {
    id,
    agent: null,
    display_name: null,
    model: null,
    project_id: null, folders: [], project: PROJECT,
    branch: null,
    folder: false,
    mode: "Interactive",
    status: { kind: "Connected" },
    startup: null,
    stopping: null,
    resumable: false,
    ...over
  };
  // As the core says (resume.rs `can_continue`): every interactive agent
  // pane of the stub runs its agent's own command; Aider has no continue
  // flag, Crush none in a Folder-mode pane.
  return { ...p, resumable: over.resumable ?? canContinue(p) };
}

/** The stub's saved conversations of an agent pane (synthetic), newest first. */
function stubSessions(now: number): AgentSession[] {
  const base: AgentSession[] = [
    { id: "s-parser", title: "Parser refactor and tests", updated_ms: now - 3 * 60_000, messages: 24 },
    { id: "s-upload", title: "Fix the flaky upload test", updated_ms: now - 2 * 3_600_000, messages: 9 },
    { id: "s-theme", title: "Add a dark theme toggle", updated_ms: now - 26 * 3_600_000, messages: 31 },
    { id: "s-untitled", title: "Untitled", updated_ms: now - 5 * 86_400_000, messages: null }
  ];
  const many = window.__NSB_MANY_SESSIONS__ ?? 0;
  for (let i = base.length; i < many; i++)
    base.push({ id: `s-old-${i}`, title: `Earlier work ${i}`, updated_ms: now - (6 + i) * 86_400_000, messages: i });
  return base;
}

/** Agents whose store keeps one file per conversation (sessions.rs `can_delete`). */
function canDeleteSessions(agent: string | null): boolean {
  return agent === "claude" || agent === "oh-my-claude" || agent === "codex" || agent === "oh-my-codex" || agent === "gemini";
}

function canContinue(p: Pane): boolean {
  return p.mode === "Interactive" && p.agent !== null && p.agent !== "aider" && !(p.agent === "crush" && p.folder);
}

function workspace(screen: StubScreen): WorkspaceSnapshot {
  if (screen === "first" || screen === "new") return withDims({ panes: [], focused: null, zoomed: null, hidden: [], layout: "tabs" });
  if (screen === "pal") {
    // The palette lists the sketch's three panes as /kill arguments.
    const ws = workspace("ws");
    return withDims({ ...ws, panes: ws.panes.slice(0, 3), hidden: [] });
  }
  return withDims({
    panes: [
      // `__NSB_FOLDER_PANE__`: its project is a folder (no clone, nothing a kill saves).
      pane(1, { sandbox: "claude-a3f9c1", agent: "claude", model: "opus-4", branch: "nanosb/a3f9c1", ...(typeof window !== "undefined" && (window.__NSB_FOLDER_PANE__ || window.__NSB_FOLDER_GIT__) ? { folder: true, branch: null } : {}), ...(typeof window !== "undefined" && window.__NSB_NO_PROJECT__ ? { project: null, branch: null } : {}) }),
      pane(2, { sandbox: "codex-7be210", agent: "codex", model: "gpt-5", branch: "nanosb/7be210" }),
      // The sketch's starting pane: mid-pull, its start-up steps listed.
      pane(3, { sandbox: "goose-c41d08", agent: "goose", model: "sonnet", branch: "nanosb/c41d08", status: { kind: "Loading", step: "Image" }, startup: sketchStartup(Date.now()) }),
      pane(4, { sandbox: "opencode-91aa4e", agent: "opencode", mode: "Headless", status: { kind: "Exited", code: 0 } }),
      pane(5, { sandbox: "web-preview" })
    ],
    focused: 1,
    zoomed: null,
    hidden: [5],
    // Sketch screen 1 is Tabs (the default), 1b the grid.
    layout: screen === "ws-grid" ? "grid" : "tabs"
  });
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
    ]) + HIDE_CURSOR
};

/** The headless pane's log stream (the sketch's pane 4 text, as log lines). */
function headlessLogs(): LogLineDto[] {
  const at = (hh: number, mm: number, ss: number) => new Date().setHours(hh, mm, ss, 0);
  const lines: [number, string, string][] = [
    [at(12, 4, 2), "system", '[headless] -p "bump deps and run tests"'],
    [at(12, 4, 11), "stdout", "updating Cargo.lock"],
    [at(12, 4, 38), "stdout", "cargo test --workspace"],
    [at(12, 6, 2), "system", "✓ exited 0 · 3 files changed"]
  ];
  return lines.map(([t, source, data], i) => ({ cursor: String(i + 1), timestamp_ms: t, source, data }));
}

/** The palette screen's sign-in toast (sketch screen 4): claude prints its OAuth link. */
const SIGN_IN = "\r\nhttps://claude.ai/oauth/authorize?code=true&client_id=9d1c250a&state=nsb\r\n\r\n";

const FILES: ChangedFile[] = [
  { status: "M", path: "crates/host/src/supervisor/client.rs", added: 18, removed: 2, changed_ms: null },
  { status: "M", path: "crates/host/src/lib.rs", added: 1, removed: 0, changed_ms: null },
  { status: "A", path: "crates/host/tests/retry.rs", added: 42, removed: 0, changed_ms: null }
];

/** Sketch 3i: the claude pane's branch (its commits and uncommitted files against main). */
const BRANCH_FILES: ChangedFile[] = [
  ...FILES,
  { status: "M", path: "docs/desktop.md", added: 4, removed: 1, changed_ms: null },
  { status: "D", path: "crates/host/src/old_retry.rs", added: 0, removed: 2, changed_ms: null }
];
const BRANCH: BranchSummary = { project: "nanosandbox", branch: "nanosb/a3f9c1", base_name: "main", commits: 3, uncommitted: 3, files: 5, added: 65, removed: 5, large: false };
const NOW_MS = Date.now();
const BRANCH_CHANGES: BranchChanges = {
  summary: BRANCH,
  files: BRANCH_FILES,
  truncated: false,
  earlier: [
    { reference: "refs/nanosb/77c2e0", name: "nanosb/77c2e0", committed_ms: NOW_MS - 2 * 86_400_000, files: 2, added: 12, removed: 3 },
    { reference: "refs/nanosb/1b9d44", name: "nanosb/1b9d44", committed_ms: NOW_MS - 8 * 86_400_000, files: 9, added: 140, removed: 38 }
  ]
};
function prInfo(): PrInfo {
  return {
    branch: "nanosb/a3f9c1",
    base_name: "main",
    bases: ["main", "release"],
    remote: "github.com/acme/nanosandbox",
    gh: !window.__NSB_NO_GH__,
    gh_account: window.__NSB_NO_GH__ ? null : "jan",
    title: "Retry the supervisor connect",
    body: "- Retry the supervisor connect\n- Add retry tests\n- Drop the old retry helper",
    uncommitted: 3,
    problem: null,
    on_default: false,
    new_branch: null,
    other_remote: null,
    lfsconfig: false,
    lfs_server: null,
    confirm: [],
    review: {
      head: "4f1c2d9",
      commits: [
        { id: "4f1c2d9aa", subject: "Retry the supervisor connect" },
        { id: "a81e07bbb", subject: "Add retry tests" },
        { id: "c3d9e10cc", subject: "Drop the old retry helper" }
      ],
      commit_count: 3,
      earlier_commits: 0,
      files: BRANCH_FILES.filter((f) => f.path !== "crates/host/src/lib.rs"),
      file_count: 4,
      only_in_history: [],
      only_in_history_count: 0,
      uncommitted: ["crates/host/src/lib.rs", "notes.md", "src/new.rs"],
      uncommitted_count: 3,
      uncommitted_state: "e69de29"
    },
    commit_first: true,
    commit_as: "Jan Vaca <jan@example.com>"
  };
}

/** Sketch 3j′: a folder on main whose address and LFS server changed since the first sandbox. */
function prInfoDoubts(): PrInfo {
  const confirm: Doubt[] = [
    { kind: "Address", before: "github.com/acme/notes", now: "github.com/someone-else/notes" },
    { kind: "LfsServer", before: null, now: "lfs.url = https://lfs.example.com/notes" }
  ];
  return {
    ...prInfo(),
    branch: "main",
    remote: "github.com/someone-else/notes",
    title: "Add the notes app server",
    body: "- Add the notes app server",
    uncommitted: 1,
    on_default: true,
    new_branch: "notes-app",
    lfs_server: "https://lfs.example.com/notes",
    confirm,
    commit_first: false,
    review: {
      head: "e07c3fa",
      commits: [
        { id: "9a2b411aa", subject: "Sketch the notes page" },
        { id: "e07c3faab", subject: "Add the notes app server" }
      ],
      commit_count: 2,
      earlier_commits: 1,
      files: [
        { status: "M", path: "a.txt", added: 2, removed: 1, changed_ms: null },
        { status: "D", path: "gone.txt", added: 0, removed: 1, changed_ms: null },
        { status: "A", path: "notes-app/server.js", added: 78, removed: 0, changed_ms: null }
      ],
      file_count: 3,
      only_in_history: [".env"],
      only_in_history_count: 1,
      uncommitted: ["notes-app/README.md"],
      uncommitted_count: 1,
      uncommitted_state: "b1c2d3"
    }
  };
}

/** `pane_repos`: the claude pane's repository (sketch 3p), two of them with `__NSB_REPOS__` (3o), a folder without Git with `__NSB_FOLDER_PANE__`. */
function repos(id: number): RepoChanges[] {
  if (id !== 1) return [];
  const group = (over: Partial<RepoChanges>): RepoChanges => ({
    kind: "Repository",
    repo: "",
    name: "nanosandbox",
    branch: "nanosb/a3f9c1",
    on_default: false,
    head: "4f1c2d9",
    base_name: "main",
    commits: 3,
    uncommitted: 3,
    added: 65,
    removed: 5,
    large: false,
    files: BRANCH_FILES,
    truncated: false,
    error: null,
    pr: null,
    pr_off: null,
    github: "acme/nanosandbox",
    push_off: null,
    unpushed: false,
    saved_to: null,
    unsaved: false,
    // A clone the app made: its uncommitted files for the editor's commit bar.
    commit: {
      files: [
        { path: "crates/host/src/supervisor/client.rs", from: null },
        { path: "crates/host/tests/retry.rs", from: null },
        { path: "docs/desktop.md", from: null },
        { path: "docs/retry.md", from: "docs/old-retry.md" }
      ],
      off: null
    },
    ...over
  });
  if (window.__NSB_NO_PROJECT__) return guestRepos();
  if (window.__NSB_FOLDER_GIT__) {
    return [
      group({
        kind: "Worktree",
        commit: null,
        branch: "feat/retry",
        commits: 1,
        uncommitted: 2,
        added: 60,
        removed: 5,
        pr_off: "The project's repo has no origin remote to push to. Add one with `git remote add origin <url>`.",
        push_off: "The project's repo has no origin remote to push to. Add one with `git remote add origin <url>`.",
        github: null,
        files: [
          { status: "M", path: "crates/host/src/client.rs", added: 18, removed: 2, changed_ms: null },
          { status: "A", path: "crates/host/tests/retry.rs", added: 42, removed: 0, changed_ms: null },
          { status: "M", path: "Cargo.lock", added: 0, removed: 3, changed_ms: null }
        ]
      })
    ];
  }
  if (window.__NSB_FOLDER_PANE__) return [group({ kind: "Files", commit: null, name: "Files", branch: "", head: "", commits: 0, uncommitted: 0, files: FILES, added: 61, removed: 2, github: null, pr_off: "This folder is not a Git repository." })];
  if (window.__NSB_REPOS__) {
    return [
      group({
        repo: "web",
        name: "web",
        pr: { number: 42, url: "https://github.com/acme/web/pull/42" },
        added: 412,
        removed: 38,
        files: [
          { status: "M", path: "src/App.tsx", added: 96, removed: 12, changed_ms: null },
          { status: "A", path: "src/Status.tsx", added: 210, removed: 0, changed_ms: null },
          { status: "M", path: "src/api.ts", added: 106, removed: 26, changed_ms: null }
        ]
      }),
      group({
        repo: "api",
        name: "api",
        added: 60,
        removed: 5,
        uncommitted: 2,
        files: [
          { status: "M", path: "src/client.rs", added: 18, removed: 2, changed_ms: null },
          { status: "A", path: "tests/retry.rs", added: 42, removed: 0, changed_ms: null },
          { status: "M", path: "Cargo.lock", added: 0, removed: 3, changed_ms: null }
        ]
      })
    ];
  }
  // Sketch 3r: the repository's Changes row, and the files the agent wrote beside it (Outputs, newest first).
  const out = (path: string, ago: number): ChangedFile => ({ status: "A", path, added: null, removed: null, changed_ms: NOW_MS - ago * 60_000 });
  const outputs = [out("report.md", 1), out("out/summary.csv", 2), out("out/chart.png", 3), out("docs/notes.md", 4), out("drafts/notes.md", 5), out("data/raw.json", 6), out("data/clean.json", 7)];
  return [group({}), group({ kind: "Files", commit: null, repo: ".", name: "Files", branch: "", head: "", commits: 0, uncommitted: 0, added: 0, removed: 0, files: outputs, github: null })];
}

/** The saved copy of each group (`pane_save_files`). */
const SAVED = new Map<string, string>();

/** `pane_repos` of a sandbox with no project (sketch 3l): todo-app, then the loose files. */
function guestRepos(): RepoChanges[] {
  const todo: ChangedFile[] = [
    ["README.md", 34],
    ["index.html", 13],
    ["package.json", 27],
    ["src/App.css", 186],
    ["src/App.jsx", 148],
    ["src/main.jsx", 10],
    ["vite.config.js", 7]
  ].map(([p, n]) => ({ status: "A", path: `todo-app/${p}`, added: n as number, removed: 0, changed_ms: null }));
  const group = (repo: string, name: string, files: ChangedFile[]): RepoChanges => ({
    kind: "Guest",
    repo,
    name,
    branch: "",
    on_default: false,
    head: "",
    base_name: "",
    commits: 0,
    uncommitted: 0,
    added: files.reduce((n, f) => n + (f.added ?? 0), 0),
    removed: 0,
    large: false,
    files,
    truncated: false,
    error: null,
    pr: null,
    pr_off: null,
    github: null,
    push_off: null,
    unpushed: false,
    saved_to: SAVED.get(repo) ?? null,
    unsaved: !SAVED.has(repo),
    commit: null
  });
  return [group("todo-app", "todo-app", todo)];
}

/** `pane_file_view`: the sketch's client.rs (3q); a new file all green; others a short change. */
function fileView(path: string, whole: boolean): FileView {
  const file = [...BRANCH_FILES, ...FILES].find((f) => f.path === path) ?? { status: "M", path, added: 1, removed: 0 };
  const line = (old: number | null, now: number | null, kind: string, text: string) => ({ old, new: now, kind, text });
  let lines;
  if (path.endsWith("client.rs")) {
    const head = [
      "//! A client of a sandbox's supervisor: its control socket.",
      "",
      "use std::io::{self, ErrorKind};",
      "use std::os::unix::net::UnixStream;",
      "use std::path::{Path, PathBuf};",
      "use std::time::Duration;",
      "",
      "use crate::retry::retry;",
      "",
      "/// How long one connect may take.",
      "const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);",
      "",
      "/// The stream to a supervisor.",
      "pub type Stream = UnixStream;",
      "",
      "/// What the client needs to reach one supervisor.",
      "#[derive(Debug, Clone)]",
      "pub struct SupervisorClient {",
      "    /// The sandbox's name.",
      "    name: String,",
      "    /// Its control socket.",
      "    sock: PathBuf,",
      "}",
      "",
      "impl SupervisorClient {",
      "    /// The client of the sandbox in `dir`.",
      "    pub fn new(name: &str, dir: &Path) -> Self {",
      "        Self {",
      "            name: name.to_string(),",
      "            sock: dir.join(\"control.sock\"),",
      "        }",
      "    }",
      "",
      "    /// The control socket's path.",
      "    pub fn socket(&self) -> &Path {",
      "        &self.sock",
      "    }"
    ];
    const before = whole ? head.map((t, i) => line(i + 1, i + 1, " ", t)) : [];
    lines = [
      ...before,
      line(38, 38, " ", ""),
      line(39, 39, " ", "    /// Connect to the sandbox's supervisor."),
      line(40, 40, " ", "    pub fn connect(&self) -> Result<Stream> {"),
      line(41, null, "-", "        UnixStream::connect(&self.sock)"),
      line(null, 41, "+", "        retry(3, || UnixStream::connect(&self.sock))"),
      line(42, 42, " ", "    }"),
      line(43, 43, " ", ""),
      line(null, 44, "+", "    /// Whether an error is worth another try."),
      line(null, 45, "+", "    fn again(e: &io::Error) -> bool {"),
      line(null, 46, "+", "        matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound)"),
      line(null, 47, "+", "    }"),
      line(44, 48, " ", "    pub fn name(&self) -> &str {"),
      line(45, 49, " ", "        &self.name"),
      line(46, 50, " ", "    }"),
      line(47, 51, " ", "}")
    ];
  } else if (file.status === "A") lines = Array.from({ length: 6 }, (_, i) => line(null, i + 1, "+", `// line ${i + 1}`));
  else lines = [line(1, 1, " ", "pub mod client;"), line(null, 2, "+", "pub mod retry;")];
  return { path, status: file.status, added: file.added, removed: file.removed, note: null, content: { type: "text", lines, whole, too_large: false, cut: false } };
}

/** What the editor drawer's files hold now (`pane_file_open` / `pane_file_save`), by path, and their versions. */
const EDITED = new Map<string, { text: string; version: number }>();

/** Sketch 3s: the output report.md. */
const REPORT_MD = "# Quarterly report\n\nRevenue grew 12% over the quarter, led by\nthe new onboarding flow and fewer drop-offs.\n\n## Highlights\n\n- Retry added to the supervisor client\n- Upload errors down 40%\n\n## Next\n\nShip the dark theme toggle in January.\n";

/** A file's text from the file view's lines: the new side (`new`) or the base (`old`). */
function sideOf(path: string, side: "old" | "new"): string {
  const c = fileView(path, true).content;
  if (c.type !== "text") return "";
  return c.lines
    .filter((l) => (side === "new" ? l.kind !== "-" && l.kind !== "@" : l.kind !== "+" && l.kind !== "@"))
    .map((l) => `${l.text}\n`)
    .join("");
}

/** `pane_file_open`: report.md as the sketch has it, a picture as binary, else the file view's text with its base. */
function openedFile(path: string, reference: string | null): OpenedFile {
  const language = path.includes(".") ? (path.split(".").pop() ?? "") : "";
  const sha = (v: number) => `sha-${path}-${v}`;
  if (/\.png$/.test(path)) return { path, text: null, sha256: sha(0), editable: false, why: "It is a binary file.", base: null, language };
  const output = !path.includes("/") || path.startsWith("out/") || path.startsWith("docs/notes") || path.startsWith("drafts/") || path.startsWith("data/");
  const now = EDITED.get(path) ?? { text: path === "report.md" ? REPORT_MD : sideOf(path, "new"), version: 0 };
  EDITED.set(path, now);
  const status = [...BRANCH_FILES, ...FILES].find((f) => f.path === path)?.status ?? "M";
  const base = output || status === "A" ? null : sideOf(path, "old");
  if (reference !== null) return { path, text: now.text, sha256: sha(now.version), editable: false, why: "It is on an earlier branch.", base: null, language };
  return { path, text: now.text, sha256: sha(now.version), editable: true, why: null, base, language };
}

/** `pane_file_save`: kept when the hash is the file's (or `force`), else the core's Conflict. */
function savedFile(path: string, text: string, sha256: string, force: boolean): { sha256: string } {
  (window.__NSB_FILE_SAVES__ ??= []).push({ path, text, sha256, force });
  const now = EDITED.get(path) ?? { text: "", version: 0 };
  if (!force && sha256 !== `sha-${path}-${now.version}`) throw { code: "Conflict", message: "changed since you opened it" } satisfies ApiError;
  const next = { text, version: now.version + 1 };
  EDITED.set(path, next);
  return { sha256: `sha-${path}-${next.version}` };
}

/** The agent writes `text` into `path` (window.__NSB_AGENT_WRITES__). */
function agentWrites(path: string, text: string): void {
  const now = EDITED.get(path) ?? { text: "", version: 0 };
  EDITED.set(path, { text, version: now.version + 1 });
  void emit(PANE_FILES_EVENT, 1);
}

const HOUR = 3_600_000;

/**
 * `project_status`: a folder with no git repository (`…/notes` and
 * `…/docs-site`), the home folder, a sandbox's clone and a file refused with
 * the core's Project messages, else a clean repository.
 */
function projectStatus(project: string): string {
  if (/\/(notes|docs-site)$/.test(project)) return "no git";
  if (project === "/Users/me" || project === "~") throw { code: "Conflict", message: "Choose a project folder inside your home folder, not the home folder itself" } satisfies ApiError;
  if (project.includes("/.nanosandbox/clones/")) throw { code: "Conflict", message: "This folder is a sandbox's working copy — choose the original project" } satisfies ApiError;
  if (project.endsWith("/README.md")) throw { code: "NotFound", message: "No folder at this path" } satisfies ApiError;
  return "git, clean";
}

function recentEntries(now: number): RecentProjectEntry[] {
  return [
    { path: PROJECT, last_used_ms: now - 2 * HOUR },
    { path: "~/devdone-labs/webshop", last_used_ms: now - 26 * HOUR },
    { path: "~/devdone-labs/docs-site", last_used_ms: now - 74 * HOUR }
  ];
}

/** Sketch screen 3's agent cards (only ANTHROPIC_API_KEY, OPENAI_API_KEY and GITHUB_TOKEN are "configured"). */
const CONFIGURED = new Set(["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GITHUB_TOKEN"]);

function option(name: string, label: string, provider: string | null, keys: string[], models: string[]): AgentOption {
  return {
    name,
    label,
    provider,
    providers: keys.map((key) => ({ key, configured: CONFIGURED.has(key) })),
    models,
    default_model: models[0] ?? null,
    cpus: 2,
    memory_mb: 2048,
    interactive_sign_in: true
  };
}

const CATALOG: AgentOption[] = [
  option("claude", "Claude Code", "anthropic", ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"], ["claude-opus-4", "claude-sonnet-4-5", "claude-sonnet-4-5-20250929"]),
  option("codex", "Codex", "openai", ["CODEX_API_KEY", "OPENAI_API_KEY"], ["gpt-5", "gpt-5.4-mini"]),
  option("goose", "Goose", "openrouter", ["ANTHROPIC_API_KEY", "GOOGLE_API_KEY", "OPENAI_API_KEY", "OPENROUTER_API_KEY"], []),
  option("opencode", "OpenCode", null, ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "OPENROUTER_API_KEY"], [])
].map((a) => (a.name === "goose" || a.name === "opencode" ? { ...a, providers: a.providers.map((p) => ({ ...p, configured: false })) } : a));

/** A few `/help` entries, enough for the sketch's `/k`. */
const HELP: [string, string][] = [
  ["/add <agent>", "Add an agent panel"],
  ["/kill [n|name] [--keep-clone]", "Kill sandbox & remove panel"],
  ["/close [n|name]", "Hide a panel"],
  ["/open [n|name]", "Show a hidden panel"],
  ["/zoom", "Zoom the focused panel"],
  ["/theme <name>", "Switch the theme"],
  ["/help", "Show help"]
];

function paletteItems(input: string, panes: Pane[]): PaletteItem[] {
  const q = input.trim();
  if (!q.startsWith("/")) return [];
  const [cmd, rest] = q.includes(" ") ? [q.slice(0, q.indexOf(" ")), q.slice(q.indexOf(" ") + 1).trim()] : [q, null];
  const args = (name: string, prefix: string): PaletteItem[] =>
    ["/kill", "/close", "/open"].includes(name)
      ? panes
          .filter((p) => p.sandbox.startsWith(prefix))
          .map((p, i) => ({ group: "Argument", insert: `${name} ${p.sandbox}`, label: p.sandbox, detail: `panel ${i}`, command: name, pane_id: p.id }))
      : [];
  if (rest !== null) return args(cmd, rest);
  const commands: PaletteItem[] = HELP.filter(([pattern]) => pattern.split(" ")[0].startsWith(cmd)).map(([pattern, detail]) => ({
    group: "Command",
    insert: pattern.split(" ")[0],
    label: pattern,
    detail,
    command: null,
    pane_id: null
  }));
  return commands.length > 0 ? [...commands, ...args(commands[0].insert, "")] : [];
}


// ── IPC ──────────────────────────────────────────────────────────────────

interface TauriInternals {
  runCallback(id: number, data: unknown): void;
}

function internals(): TauriInternals {
  const w = window as unknown as { __TAURI_INTERNALS__?: TauriInternals };
  if (!w.__TAURI_INTERNALS__) throw new Error("the IPC stub is not installed");
  return w.__TAURI_INTERNALS__;
}

const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** The visible pane after `id`, wrapping (store.rs `hide` moves focus there). */
function nextVisible(s: WorkspaceSnapshot, id: number): number | null {
  const at = s.panes.findIndex((p) => p.id === id);
  const order = [...s.panes.slice(at + 1), ...s.panes.slice(0, at)];
  return order.find((p) => p.id !== id && !s.hidden.includes(p.id))?.id ?? null;
}

function unsupported(cmd: string): ApiError {
  return { code: "Unsupported", message: `${cmd} is not stubbed` };
}

/** Session key standing in for workspace.json's `drawer_width` (kept across a reload, like the file). */
const DRAWER_WIDTH_KEY = "nsb-stub.drawer_width";

/** The panel width the stub has saved (340 by default); with `set`, save it clamped to 260–560 as the core does. */
function stubDrawerWidth(set?: number): number {
  if (set !== undefined) {
    const width = Math.min(560, Math.max(260, Math.round(set)));
    window.sessionStorage.setItem(DRAWER_WIDTH_KEY, String(width));
    return width;
  }
  const saved = Number(window.sessionStorage.getItem(DRAWER_WIDTH_KEY));
  return saved > 0 ? saved : 340;
}

/** Session key standing in for workspace.json's `sandboxes_drawer_width`. */
const SB_DRAWER_WIDTH_KEY = "nsb-stub.sandboxes_drawer_width";

/** The Sandboxes drawer width the stub has saved (480 by default); with `set`, save it clamped to 420–720 as the core does. */
function stubSandboxesDrawerWidth(set?: number): number {
  if (set !== undefined) {
    const width = Math.min(720, Math.max(420, Math.round(set)));
    window.sessionStorage.setItem(SB_DRAWER_WIDTH_KEY, String(width));
    window.__NSB_SB_DRAWER_WIDTHS__ = [...(window.__NSB_SB_DRAWER_WIDTHS__ ?? []), width];
    return width;
  }
  const saved = Number(window.sessionStorage.getItem(SB_DRAWER_WIDTH_KEY));
  return saved > 0 ? saved : 480;
}

class StubBackend {
  private snap: WorkspaceSnapshot;
  private rows: SandboxRow[];
  /** The rows' revision (watchers.rs `SandboxList`). */
  private revision = 1;
  private nextId = 6;
  private readonly addon = new AddOnStub();
  private readonly pages: PagesStub;
  private readonly runtime = new RuntimeStub(BOOTSTRAP.runtime);
  private readonly settings = new SettingsStub();
  private readonly artifacts = new ArtifactsStub();
  private readonly skills = new SkillsStub();
  private readonly mcp = new McpStub();
  private readonly updates = new UpdateStub(BOOTSTRAP.runtime.app_version);
  private readonly volumes: VolumesStub;

  constructor(private readonly screen: StubScreen) {
    this.snap = workspace(screen);
    if (window.__NSB_STOPPED_PANE__) {
      const stopped: Pane["status"] =
        window.__NSB_STOPPED_PANE__ === "plain"
          ? { kind: "Stopped", code: 0, failed: false, reason: null, startable: true }
          : window.__NSB_STOPPED_PANE__ === "unseen"
          ? { kind: "Stopped", code: null, failed: false, reason: ENDED_UNSEEN, startable: true }
          : { kind: "Stopped", code: 1, failed: true, reason: LIBKRUNFW_FAILURE, startable: true };
      this.snap = { ...this.snap, panes: this.snap.panes.map((p) => (p.id === 2 ? { ...p, status: stopped } : p)) };
    }
    // `vol-idle`: no sandbox is running, yet the Volumes view still lists
    // (the helper serves the volume verbs itself).
    const rows = sandboxes(Date.now());
    this.rows = window.__NSB_STOPPING_AT_LAUNCH__ ? rows.map((r) => (r.name === "claude-a3f9c1" ? { ...r, state: "stopping" } : r)) : screen === "vol-idle" ? rows.map((r): SandboxRow => ({ ...r, state: "stopped" })) : rows;
    const left = window.__NSB_STOPPING_AT_LAUNCH__;
    if (left) setTimeout(() => void this.setRow("claude-a3f9c1", { state: "stopped", exit_code: 0 }), left);
    // The sketch's title bar: "◇ nanosandbox · main ▾".
    const running = this.rows.filter((r) => r.state === "running").map((r) => r.name);
    this.pages = new PagesStub(PROJECT, BOOTSTRAP);
    // `vol-empty` / `vol-new`: no volume yet; `vol-old`: a helper from before `host_volumes`;
    // `vol-unshared`: one from before `shared_volumes`, which has only the others.
    const mode = screen === "vol-old" ? "old" : screen === "vol-empty" || screen === "vol-new" ? "empty" : screen === "vol-unshared" ? "unshared" : "sketch";
    this.volumes = new VolumesStub(running, mode);
  }

  /**
   * `agent_create`: a new pane walks its start-up steps (clone, prepare, the
   * boot phases, agent) to "Attaching terminal"; its terminal then opens and
   * the pane connects (`pty_open`).
   */
  private create(req: NewAgentReq): number {
    // The runtime's disk-full refusal, for the plain-language test (e2e/notify.spec.ts).
    if (req.model === "stub/full-disk") {
      throw { code: "Conflict", message: "invalid_state: host disk too full (785 MiB free, need at least 2048 MiB); free disk space" } satisfies ApiError;
    }
    (window.__NSB_CREATE_REQS__ ??= []).push(req);
    const id = this.nextId++;
    const name = `${req.agent}-${id.toString(16).padStart(6, "0")}`;
    this.settings.seedSandboxEnv(name, req.picks, req.env_file, req.own_env);
    const interactive = req.headless_prompt === null;
    const folder = req.project !== null && req.project_mode === "folder";
    const ids = createStepIds(req.project !== null && !folder, interactive);
    const at = (i: number) => startupAt(ids, i, Date.now(), [], ids[i] === "clone" ? req.project : null);
    const loading = (i: number): Pane["status"] => ({ kind: "Loading", step: at(i).steps[i].label });
    const p = pane(id, { sandbox: name, agent: req.agent, model: req.model, project: req.project, folder, mode: interactive ? "Interactive" : "Headless", status: loading(0), startup: at(0) });
    this.creating.add(id);
    this.unsaved.add(id);
    void this.update((s) => ({ ...s, panes: [...s.panes, p], focused: id }));
    // `stub/fail-once`: the create fails at Guest boot (after its spawn);
    // a Retry (`pane_retry`) then creates it again in the same pane.
    const failAt = req.model === "stub/fail-once" ? ids.indexOf("guest") : -1;
    // The home it would get is in use and nobody asked (`home_volume::create`).
    const by = window.__NSB_HOME__?.by;
    if (by && req.project !== null && req.home_volume === "auto") {
      this.retryable.set(id, req);
      void this.meetHomeInUse(id, at(0), by);
      return id;
    }
    if (failAt >= 0) this.retryable.set(id, req);
    void this.walk(id, ids, at, loading, failAt, 250);
    return id;
  }

  private async meetHomeInUse(id: number, startup: StartupProgress, by: string): Promise<void> {
    await delay(250);
    this.creating.delete(id);
    const msg = `the home volume 'nanosandbox' of this project is in use by the sandbox '${by}', and only one can write to it`;
    await this.updatePane(id, { status: { kind: "Error", msg }, startup: { ...startup, home_in_use: { volume: "nanosandbox", by } } });
  }

  /**
   * `agent_check` (the core's `new_agent::create_check`): a name a pane
   * uses, a branch another pane's clone of the project is on (an error),
   * `main` exists (a note).
   */
  private check(req: NewAgentReq): CreateCheck {
    const errors: CreateCheck["errors"] = [];
    const notes: CreateCheck["notes"] = [];
    if (req.name && this.snap.panes.some((p) => p.sandbox === req.name)) errors.push({ field: "name", message: `A sandbox named ${req.name} already exists` });
    const home = (p: string | null) => (p ?? "").replace(/^~(?=\/|$)/, "/Users/me");
    if (req.branch && req.project && req.project_mode === "git") {
      const user = this.snap.panes.find((p) => !p.folder && p.branch === req.branch && home(p.project) === home(req.project));
      if (user) errors.push({ field: "branch", message: `Branch ${req.branch} is used by sandbox ${user.sandbox}` });
      else if (req.branch === "main") notes.push({ field: "branch", message: "Exists — the sandbox will use main-2" });
    }
    // The Credentials row (`new_agent::credential_status`): the stub has no
    // model-to-provider map, so the agent's keys apply; a configured key is
    // "saved in the app". Create refuses a headless run, or an agent with no
    // sign-in, when none is found.
    const agent = CATALOG.find((a) => a.name === req.agent);
    let credentials: CreateCheck["credentials"];
    if (agent) {
      const headless = req.headless_prompt !== null;
      const found = agent.providers.some((p) => p.configured);
      const missing =
        agent.providers.length > 0 && !found && (headless || !agent.interactive_sign_in)
          ? `Agent '${req.agent}' is missing credentials: set one of ${agent.providers.map((p) => p.key).join(", ")} in Settings → Provider keys (saved in the encrypted secret store), in the environment the app was started from, or in an env file. A headless agent cannot sign in or set up keys inside the agent.`
          : null;
      if (missing) errors.push({ field: "credentials", message: missing });
      credentials = {
        keys: agent.providers.map((p) => ({ key: p.key, source: p.configured ? "stored" : null })),
        sign_in: !headless && agent.interactive_sign_in,
        missing,
        store_problem: null
      };
    }
    const used = req.project !== null ? window.__NSB_HOME__ : undefined;
    const inUse = used?.by != null;
    const answer: CreateCheck = { errors, notes, credentials };
    // `extra_volumes::problems`, as far as the tests go.
    for (const v of req.extra_volumes) {
      const why = /^(\/[^/]+)+$/.test(v.path) ? (v.path === "/etc" ? "The sandbox needs its own /etc. Type another path, such as /data." : "") : "Type a full path such as /data.";
      if (why) errors.push({ field: "volumes", message: `${v.name}: ${why}` });
    }
    if (req.agent === "custom") return answer;
    const other = req.home_other;
    if (used) answer.own_home = "nanosandbox";
    if (other !== null && other !== "new") {
      const row = VOLUMES.find((v) => v.name === other.volume);
      if (row) answer.home = { volume: row.name, in_use: row.written_by !== null, by: row.written_by, has_pane: false };
      else errors.push({ field: "home", message: "This volume is not there any more." });
      return answer;
    }
    if ((!used || other === "new") && req.project !== null) {
      const typed = (req.home_name ?? "").trim();
      if (typed === "scratch") errors.push({ field: "home", message: "Another volume has this name." });
      answer.new_home = typed === "" ? "nanosandbox-2" : typed === "scratch" ? "scratch-2" : typed;
    }
    if (used && other === null) answer.home = { volume: "nanosandbox", in_use: inUse, by: used.by, has_pane: this.snap.panes.some((p) => p.sandbox === used.by) };
    return answer;
  }

  /** Walk pane `id` through `ids` from the second step; at `failAt` (≥ 0) the create fails there instead. */
  private async walk(
    id: number,
    ids: string[],
    at: (i: number) => StartupProgress,
    loading: (i: number) => Pane["status"],
    failAt: number,
    ms: number
  ): Promise<void> {
    for (let i = 1; i < ids.length; i++) {
      await delay(ms);
      if (i === failAt) {
        const sp = at(i);
        sp.steps[i] = { ...sp.steps[i], state: "failed", started_ms: null, elapsed_ms: 2_000 };
        this.creating.delete(id);
        await this.updatePane(id, { status: { kind: "Error", msg: `Supervisor did not start: ${LIBKRUNFW_FAILURE}` }, startup: sp });
        return;
      }
      await this.updatePane(id, { status: loading(i), startup: at(i) });
    }
  }

  /** `pane_retry`: a failed create of the stub is created again in its pane (and succeeds). */
  private retry(id: number, home: HomeChoice | null): null {
    const p = this.snap.panes.find((x) => x.id === id);
    const req = this.retryable.get(id);
    if (!p || p.status.kind !== "Error" || !p.startup || !req) {
      throw { code: "Conflict", message: "did not fail to be created, so there is nothing to retry" } satisfies ApiError;
    }
    this.retryable.delete(id);
    (window.__NSB_RETRIES__ ??= []).push(id);
    if (p.startup.home_in_use) (window.__NSB_HOME_ANSWERS__ ??= []).push(home);
    const folder = req.project !== null && req.project_mode === "folder";
    const ids = createStepIds(req.project !== null && !folder, req.headless_prompt === null);
    const at = (i: number) => startupAt(ids, i, Date.now());
    const loading = (i: number): Pane["status"] => ({ kind: "Loading", step: at(i).steps[i].label });
    this.creating.add(id);
    void this.updatePane(id, { status: loading(0), startup: at(0) });
    void this.walk(id, ids, at, loading, -1, 150);
    return null;
  }

  /** Failed creates `pane_retry` can create again, by pane. */
  private readonly retryable = new Map<number, NewAgentReq>();

  /** Panes whose next `pty_open` starts a new conversation (`pane_new_conversation`, `pane_start` `freshConversation`). */
  private readonly fresh = new Set<number>();
  /** Panes whose next `pty_open` resumes a conversation by id (`pane_resume_session`, `pane_start` `sessionId`). */
  private readonly chosen = new Map<number, string>();
  /** The conversation each pane runs (`pane_sessions` `current`). */
  private readonly current = new Map<number, string>();
  /** Panes whose open conversation is a new one, not saved yet (`pane_sessions` `unsaved`). */
  private readonly opensNew = new Set<number>();
  /** Conversations the agents saved since ({@link saveConversation}), newest first, by pane. */
  private readonly savedNow = new Map<number, AgentSession[]>();

  /** The saved conversation each pane's agent was started on, by id. */
  private readonly startedOn = new Map<number, string>();
  /** Conversations written since each pane's terminal opened (`in_use` while it runs, as the core). */
  private readonly written = new Map<number, Set<string>>();

  /** The core's sessions_watch.rs: pane `id`'s agent saved its conversation (a new one, or a `/clear`'s). */
  saveConversation(id: number, title: string): void {
    const saved = this.savedNow.get(id) ?? [];
    const s: AgentSession = { id: `s-saved-${saved.length + 1}`, title, updated_ms: Date.now(), messages: 1 };
    this.savedNow.set(id, [s, ...saved]);
    this.opensNew.delete(id);
    this.current.set(id, s.id);
    this.written.set(id, (this.written.get(id) ?? new Set<string>()).add(s.id));
    void emit(PANE_SESSIONS_EVENT, id);
  }

  /** `pane_sessions`: the stub's conversations for an agent pane that can resume one. */
  private async sessions(id: number): Promise<SessionList> {
    const reads = (window.__NSB_SESSION_READS__ ??= {});
    reads[id] = (reads[id] ?? 0) + 1;
    await delay(window.__NSB_SLOW_SESSIONS__ ?? 0);
    const p = this.snap.panes.find((x) => x.id === id);
    if (!p) throw { code: "NotFound", message: `pane ${id} not found` } satisfies ApiError;
    if (!canContinue(p)) return { sessions: [], current: null, unsaved: false, partial: false, supported: false, readable: true, why: null, can_delete: false, in_use: [] };
    const gone = this.deleted.get(id) ?? new Set<string>();
    const sessions = [...(this.savedNow.get(id) ?? []), ...(window.__NSB_NO_SESSIONS__ ? [] : stubSessions(Date.now()))].filter((s) => !gone.has(s.id));
    const running = p.status.kind === "Connected" || p.status.kind === "Loading";
    const open = this.opensNew.has(id) ? undefined : (this.current.get(id) ?? sessions[0]?.id);
    const current = running && sessions.some((s) => s.id === open) ? (open ?? null) : null;
    return { sessions, current, unsaved: running && current === null, partial: false, supported: true, readable: true, why: null, can_delete: canDeleteSessions(p.agent), in_use: running ? this.inUse(id, sessions) : [] };
  }

  /** What a running pane's agent wrote since it opened, and the conversation the pane is about to open. */
  private inUse(id: number, sessions: AgentSession[]): string[] {
    const written = this.written.get(id);
    return sessions.filter((s) => written?.has(s.id) || this.startedOn.get(id) === s.id || this.chosen.get(id) === s.id).map((s) => s.id);
  }

  /** Conversations `pane_session_delete` removed, by pane. */
  private readonly deleted = new Map<number, Set<string>>();

  /** `pane_session_delete`: refuses the running pane's current conversation and an id not listed; answers the list again. */
  private async deleteSession(id: number, sessionId: unknown): Promise<SessionList> {
    const sid = String(sessionId);
    const p = this.snap.panes.find((x) => x.id === id);
    if (!p) throw { code: "NotFound", message: `pane ${id} not found` } satisfies ApiError;
    if (!canContinue(p) || !canDeleteSessions(p.agent))
      throw { code: "Unsupported", message: "This agent's saved conversations can't be deleted from the app." } satisfies ApiError;
    const before = await this.sessions(id);
    if (!before.sessions.some((s) => s.id === sid)) throw { code: "NotFound", message: "That conversation is no longer saved." } satisfies ApiError;
    if (p.status.kind === "Connected" && before.current === sid)
      throw { code: "Conflict", message: "That conversation is open in this pane. Switch to another one first." } satisfies ApiError;
    if (before.in_use.includes(sid))
      throw { code: "Conflict", message: "The agent in this pane is writing to that conversation. Stop the pane or switch it first." } satisfies ApiError;
    (window.__NSB_SESSION_DELETES__ ??= []).push({ paneId: id, sessionId: sid });
    const gone = this.deleted.get(id) ?? new Set<string>();
    gone.add(sid);
    this.deleted.set(id, gone);
    return this.sessions(id);
  }

  /** `pane_resume_session` (and `pane_start` `sessionId`): the id must be one the stub lists. */
  private chooseSession(id: number, sessionId: unknown): void {
    const sid = String(sessionId);
    if (!stubSessions(0).some((s) => s.id === sid) || this.deleted.get(id)?.has(sid)) throw { code: "NotFound", message: "That conversation is no longer saved in this sandbox." } satisfies ApiError;
    this.fresh.delete(id);
    this.chosen.set(id, sid);
  }
  /** New sandboxes: no conversation saved before their first open. */
  private readonly unsaved = new Set<number>();

  /**
   * Whether pane `paneId`'s open continues its agent's last conversation, as
   * the core decides (resume.rs): every interactive agent pane but aider has
   * one saved here once it ran (a new sandbox from its first open on), unless
   * a new conversation was asked for (consumed).
   */
  private resumes(p: Pane | undefined, paneId: number): boolean {
    const fresh = this.fresh.delete(paneId);
    const sessionId = this.chosen.get(paneId);
    this.chosen.delete(paneId);
    const saved = !this.unsaved.delete(paneId);
    const resumed = sessionId !== undefined || (!fresh && saved && p !== undefined && canContinue(p));
    if (sessionId !== undefined) this.current.set(paneId, sessionId);
    else this.current.delete(paneId);
    this.written.delete(paneId);
    if (sessionId !== undefined) this.startedOn.set(paneId, sessionId);
    else this.startedOn.delete(paneId);
    if (resumed) this.opensNew.delete(paneId);
    else this.opensNew.add(paneId);
    (window.__NSB_PTY_OPENS__ ??= []).push(sessionId !== undefined ? { paneId, resumed, sessionId } : { paneId, resumed });
    return resumed;
  }

  /** `pane_start`: a stopped pane walks the start's steps to "Attaching terminal", then connects. */
  private start(id: number, freshConversation: boolean, sessionId: string | null = null): null {
    const p = this.snap.panes.find((x) => x.id === id);
    if (!p || p.status.kind !== "Stopped") throw { code: "Conflict", message: "not stopped, so there is nothing to start" } satisfies ApiError;
    (window.__NSB_STARTS__ ??= []).push({ paneId: id, fresh: freshConversation, sessionId });
    if (sessionId !== null) this.chooseSession(id, sessionId);
    else if (freshConversation) this.fresh.add(id);
    this.walkStart(id, p.mode === "Interactive");
    return null;
  }

  /** Pane `id` walks a Start's steps to "Attaching terminal" (`pane_start`, a followed start). */
  private walkStart(id: number, interactive: boolean): void {
    const ids = startStepIds(interactive);
    const at = (i: number) => startupAt(ids, i, Date.now());
    const loading = (i: number): Pane["status"] => ({ kind: "Loading", step: at(i).steps[i].label });
    void this.updatePane(id, { status: loading(0), startup: at(0) });
    this.creating.add(id);
    void (async () => {
      for (let i = 1; i < ids.length; i++) {
        await delay(400);
        await this.updatePane(id, { status: loading(i), startup: at(i) });
      }
    })();
  }

  /**
   * `pane_attach` (Sandboxes → Open terminal): focus the sandbox's pane, else
   * add one; on a sandbox still starting the pane follows its start
   * (`start::follow`: a pane with no live session shows the Start's steps).
   */
  private attach(req: AttachPane): number {
    const row = this.rows.find((r) => r.name === req.sandbox);
    let p = this.snap.panes.find((x) => x.sandbox === req.sandbox);
    if (!p) {
      p = pane(this.nextId++, { sandbox: req.sandbox, agent: req.agent, model: req.model, project: req.project, branch: req.branch, mode: "Interactive", status: { kind: "Loading", step: "Attaching terminal" } });
      const added = p;
      void this.update((s) => ({ ...s, panes: [...s.panes, added], focused: added.id }));
    } else {
      const id = p.id;
      void this.update((s) => ({ ...s, focused: id }));
    }
    const idle = ["Exited", "Stopped", "Error"].includes(p.status.kind) || (p.status.kind === "Loading" && p.status.step === "Attaching terminal");
    if (row?.state === "starting" && idle && !p.startup) this.walkStart(p.id, p.mode === "Interactive");
    return p.id;
  }

  /** The core's state for a sandbox changed (`app://sandboxes`). */
  private async setRow(name: string, over: Partial<SandboxRow>): Promise<void> {
    const row = this.rows.find((r) => r.name === name);
    if (!row) return;
    const next = { ...row, overdue: false, saving_bytes: null, ...over };
    if (next.state === "stopped" || next.state === "error") next.ends_with_run = null;
    this.rows = this.rows.map((r) => (r.name === name ? next : r));
    (window.__NSB_ROW_STATES__ ??= []).push(`${name}:${next.state}`);
    await emit<SandboxesPatch>(SANDBOXES_EVENT, { revision: ++this.revision, upserted: [next], removed: [] });
  }

  /**
   * One lifecycle action as the core does it (activity.rs): the row shows
   * what is under way before the request is sent; the runtime then answers
   * a stop or kill **at once**, while the sandbox still runs, and the row
   * reads stopped only once it has stopped.
   */
  private async act(name: string, action: string): Promise<null> {
    const before = this.rows.find((r) => r.name === name);
    const up = before && before.state !== "stopped" && before.state !== "error";
    switch (action) {
      case "stop":
      case "kill": {
        await this.setRow(name, { state: "stopping" });
        // A runtime refusal for the notifications test (e2e/notify.spec.ts).
        if (name === "web-preview" && action === "kill") {
          await this.setRow(name, { state: "running" });
          throw { code: "Conflict", message: "invalid_state: sandbox 'web-preview' is busy" } satisfies ApiError;
        }
        const overdue = window.__NSB_OVERDUE__;
        if (overdue !== undefined && action === "stop") {
          setTimeout(() => void this.setRow(name, { state: "stopping", overdue: true }), overdue);
          return null;
        }
        void this.stopPanes(name).then(() => this.setRow(name, { state: "stopped", exit_code: action === "kill" ? 137 : 0 }));
        return null;
      }
      case "pause":
      case "resume":
        await this.setRow(name, { state: action === "pause" ? "pausing" : "resuming" });
        await delay(200);
        await this.setRow(name, { state: action === "pause" ? "paused" : "running" });
        return null;
      case "restart":
        (window.__NSB_RESTARTS__ ??= []).push(name);
        this.skills.started(name);
        this.mcp.started(name);
        await this.setRow(name, { state: up ? "restarting" : "starting", exit_code: null });
        // Answers only once it runs again.
        await this.restartPanes(name);
        // Not over a stop asked for meanwhile; codex's boot fails.
        if (["restarting", "starting"].includes(this.rows.find((r) => r.name === name)?.state ?? "")) {
          await this.setRow(name, { state: name === "codex-7be210" ? "error" : "running", started_at_ms: Date.now() });
        }
        return null;
      // Remove takes the row away (e2e/confirms.spec.ts); the core stops a
      // running one and waits for it first (`sandbox_stop_and_remove`).
      case "remove":
        return this.removeRow(name);
    }
    return null;
  }

  private async removeRow(name: string): Promise<null> {
    const row = this.rows.find((r) => r.name === name);
    if (!row) return null;
    if (row.state !== "stopped" && row.state !== "error") {
      await this.setRow(name, { state: "stopping" });
      await delay(100);
    }
    await this.setRow(name, { state: "removing" });
    await delay(window.__NSB_SLOW_REMOVE__ ?? 50);
    this.rows = this.rows.filter((r) => r.name !== name);
    await emit<SandboxesPatch>(SANDBOXES_EVENT, { revision: ++this.revision, upserted: [], removed: [name] });
    return null;
  }

  /**
   * A Stop the app asked for, in the core's order: the sandbox's panes show
   * `Stopping`, their terminal's stream ends (without an exit status, as a
   * stopping VM drops it), and only once the supervisor has finished do
   * they show `Stopped` (stopped.rs `requested_stop`, pty.rs `session_end`).
   */
  private async stopPanes(sandbox: string): Promise<void> {
    // Live panes, and restarting ones (a stop takes a restart over).
    const live = (p: Pane) => p.status.kind === "Connected" || (p.status.kind === "Loading" && p.status.step === "Restarting");
    const ids = this.snap.panes.filter((p) => p.sandbox === sandbox && live(p)).map((p) => p.id);
    // Its steps as the core reads them (stopping.rs): the VM, then the clean-up.
    const steps = stopStepIds(false);
    const t0 = Date.now();
    const at = (i: number) => startupAt(steps, i, Date.now(), [Date.now() - t0]);
    for (const id of ids) await this.updatePane(id, { status: { kind: "Stopping" }, stopping: at(0) });
    await delay(100);
    for (const id of ids) await emit<PtyExit>(PTY_EXIT_EVENT, { pane_id: id, code: null, error: "stream closed", bytes: 0, stopped: true });
    await delay(window.__NSB_SLOW_STOP__ ?? 300);
    for (const id of ids) await this.updatePane(id, { stopping: at(1) });
    await delay(window.__NSB_SLOW_STOP__ ?? 300);
    for (const id of ids) await this.updatePane(id, { status: { kind: "Stopped", code: 0, failed: false, reason: null, startable: true }, stopping: null });
  }

  /**
   * A restart the app asked for, in the core's order (restart.rs): the
   * sandbox's panes show Restarting, their terminal's stream ends, and once
   * it runs again they reattach (Attaching terminal; the WebView reopens the
   * terminal, `pty_open` then connects it).
   */
  private async restartPanes(sandbox: string): Promise<void> {
    const ids = this.snap.panes.filter((p) => p.sandbox === sandbox && p.status.kind === "Connected").map((p) => p.id);
    // Its steps as the core reads them (stopping.rs): the old run's stop, the new run's boot phases.
    const steps = restartStepIds();
    const at = (i: number) => startupAt(steps, i, Date.now());
    const restarting = (id: number) => {
      const p = this.snap.panes.find((x) => x.id === id);
      return p?.status.kind === "Loading" && p.status.step === "Restarting";
    };
    for (const id of ids) await this.updatePane(id, { status: { kind: "Loading", step: "Restarting" }, stopping: at(0) });
    await delay(100);
    for (const id of ids) await emit<PtyExit>(PTY_EXIT_EVENT, { pane_id: id, code: null, error: "stream closed", bytes: 0, stopped: true });
    // A slow reboot on request (a Stop can come in meanwhile); codex's boot fails.
    const total = window.__NSB_SLOW_RESTART__ ? 3_000 : 600;
    const shown = [1, 2, 3];
    for (const i of shown) {
      await delay(total / (shown.length + 1));
      for (const id of ids.filter(restarting)) await this.updatePane(id, { stopping: at(i) });
    }
    await delay(total / (shown.length + 1));
    for (const id of ids.filter(restarting)) {
      if (sandbox === "codex-7be210") {
        await this.updatePane(id, { status: { kind: "Stopped", code: -1, failed: true, reason: LIBKRUNFW_FAILURE, startable: true } });
        continue;
      }
      this.creating.add(id);
      // Back: the core sends no steps once it attaches (`Pane.stopping` only while Restarting).
      await this.updatePane(id, { status: { kind: "Loading", step: "Attaching terminal" }, stopping: null });
    }
  }

  /** `pane_kill`, in the core's order: Stopping with its steps (stopping.rs), then the pane goes. */
  private async killPane(id: number, keepClone: boolean): Promise<PaneKilled> {
    const p = this.snap.panes.find((x) => x.id === id);
    if (window.__NSB_UNSAVED__ && p) {
      await this.setRow(p.sandbox, { state: "stopped", exit_code: 137 });
      if (!keepClone) throw { code: "SaveFailed", message: `${p.sandbox} is stopped, but its project work could not be saved: ${window.__NSB_UNSAVED__}` } satisfies ApiError;
      await this.update((s) => ({ ...s, panes: s.panes.filter((x) => x.id !== id), focused: s.focused === id ? nextVisible(s, id) : s.focused }));
      return { teardown: { kind: "Left", clone: "/c/5f1c/a3f9c1e0", cleanup: "nanosb cleanup --clone /c/5f1c/a3f9c1e0" }, message: "" } satisfies PaneKilled;
    }
    if (p) await this.setRow(p.sandbox, { state: "stopping" });
    if (p) {
      // As the core: only a git clone is saved (a project, not folder mode).
      const steps = stopStepIds(p.project !== null && !p.folder);
      const at = (i: number) => startupAt(steps, i, Date.now());
      const step = window.__NSB_SLOW_STOP__ ?? 150;
      await this.updatePane(id, { status: { kind: "Stopping" }, stopping: at(0) });
      for (let i = 1; i < steps.length; i++) {
        await delay(step);
        await this.updatePane(id, { stopping: at(i) });
      }
      await delay(step);
    }
    await this.update((s) => ({
      ...s,
      panes: s.panes.filter((x) => x.id !== id),
      hidden: s.hidden.filter((h) => h !== id),
      focused: s.focused === id ? nextVisible(s, id) : s.focused
    }));
    // The list after the kill returned says it stopped.
    if (p) void delay(50).then(() => this.setRow(p.sandbox, { state: "stopped", exit_code: 137 }));
    return { teardown: { kind: "NoClone" }, message: `Killed pane ${id}.` } satisfies PaneKilled;
  }

  private readonly creating = new Set<number>();

  /** `import_apply`: an applied entry's headless pane (apply has no exec PTY). */
  private importPane(sandbox: string, agent: string | null, model: string | null): number {
    const id = this.nextId++;
    const p = pane(id, { sandbox, agent, model, project: null, mode: "Headless", status: { kind: "Loading", step: "Attaching terminal" } });
    void this.update((s) => ({ ...s, panes: [...s.panes, p], focused: id }));
    return id;
  }

  private update(fn: (s: WorkspaceSnapshot) => WorkspaceSnapshot): Promise<void> {
    this.snap = withDims(fn(this.snap));
    return emit(WORKSPACE_EVENT, this.snap);
  }

  private updatePane(id: number, over: Partial<Pane>): Promise<void> {
    return this.update((s) => ({ ...s, panes: s.panes.map((p) => (p.id === id ? { ...p, ...over } : p)) }));
  }

  private async metrics(names: string[]): Promise<void> {
    const wanted = names.filter((n) => n in METRICS);
    for (let i = 0; i < 5; i++) {
      for (const name of wanted) {
        const m = METRICS[name];
        await emit<MetricsEvent>(METRICS_EVENT, { name, cpu_pct: m.cpu[i], cpus: 2, host_mem_bytes: 0, mem_bytes: m.mem, mem_total_bytes: m.total ?? 0, disk_bytes: m.disk });
      }
      await delay(40);
    }
  }

  /**
   * `pty_open`, in the core's order: the pane goes back to Attaching terminal
   * with its start-up list dropped (`reset_for_open`: `set_status` clears
   * `startup` for any status but Error), the session opens, and the pane
   * connects — reported before the open answers, as `report_open_status`
   * does in the core.
   */
  private async ptyOpen(paneId: number, channel: unknown): Promise<{ pane_id: number; agent: string | null; resumed: boolean; resume_uncertain: boolean; resumed_by_id: boolean }> {
    const p = this.snap.panes.find((x) => x.id === paneId);
    const byId = this.chosen.has(paneId);
    const resumed = this.resumes(p, paneId);
    if (p) void this.updatePane(paneId, { status: { kind: "Loading", step: "Attaching terminal" }, startup: null });
    const created = this.creating.delete(paneId);
    if (p) {
      await delay(100);
      await this.updatePane(paneId, { status: { kind: "Connected" }, startup: null });
      void emit(PANE_SESSIONS_EVENT, paneId);
      // The open's answer comes a moment after the Connected snapshot.
      await delay(window.__NSB_SLOW_OPEN_ANSWER__ ?? 0);
    }
    const slow = window.__NSB_SLOW_AGENT__;
    if (slow !== undefined && p && p.agent && p.mode === "Interactive") return { ...this.slowAgent(paneId, channel, p.agent, slow), resumed, resume_uncertain: resumed && !byId && p.agent === "goose", resumed_by_id: byId };
    const out = created ? "\x1b[38;2;143;137;153mnanosb-e2e: agent ready\x1b[0m\r\n" : paneId === 1 && this.screen === "pal" ? `${OUTPUT[1]}${SIGN_IN}` : OUTPUT[paneId];
    const ch = channelId(channel);
    if (out && ch !== null) {
      const bytes = new TextEncoder().encode(out);
      setTimeout(() => internals().runCallback(ch, { index: 0, message: bytes.buffer }), 20);
    }
    return { pane_id: paneId, agent: null, resumed: false, resume_uncertain: false, resumed_by_id: false };
  }

  /**
   * {@link Window.__NSB_SLOW_AGENT__}: the agent prints its banner with a
   * spinner (redrawn every 400 ms, so never quiet), then enters its
   * full-screen UI after `ms`.
   */
  private slowAgent(paneId: number, channel: unknown, agent: string, ms: number): { pane_id: number; agent: string | null } {
    const label = CATALOG.find((a) => a.name === agent)?.label ?? agent;
    const ch = channelId(channel);
    if (ch !== null && window.__NSB_STATIC_BANNER__) {
      let index = 0;
      const send = (text: string) => internals().runCallback(ch, { index: index++, message: new TextEncoder().encode(text).buffer });
      // A banner that never moves, as Codex prints it, then its UI.
      send("Starting background server...\r\n");
      setTimeout(() => send(`\x1b[?1049h\x1b[2J\x1b[H${label}: agent ready`), ms);
    } else if (ch !== null) {
      let index = 0;
      const send = (text: string) => internals().runCallback(ch, { index: index++, message: new TextEncoder().encode(text).buffer });
      const frames = ["⠋", "⠙", "⠹", "⠸"];
      let n = 0;
      setTimeout(() => send(`${frames[0]} Starting background server...`), 20);
      const spin = setInterval(() => send(`\r${frames[++n % frames.length]} Starting background server...`), 400);
      setTimeout(() => {
        clearInterval(spin);
        send(`\x1b[?1049h\x1b[2J\x1b[H${label}: agent ready`);
      }, ms);
    }
    return { pane_id: paneId, agent: label };
  }

  handle(cmd: string, args: Record<string, unknown>): unknown {
    const id = typeof args.id === "number" ? args.id : -1;
    switch (cmd) {
      case "app_bootstrap":
        // `img` adds the helper's `images` capability; `img-nocap` (and every
        // other screen) is a runtime without it, like the sketch's screen 6.
        return this.screen === "img" || this.screen === "img-pull"
          ? { ...BOOTSTRAP, runtime: { ...BOOTSTRAP.runtime, capabilities: [...BOOTSTRAP.runtime.capabilities, "images"] } }
          : this.screen === "vol-unshared"
            ? { ...BOOTSTRAP, runtime: { ...BOOTSTRAP.runtime, capabilities: BOOTSTRAP.runtime.capabilities.filter((c) => c !== "shared_volumes") } }
            : BOOTSTRAP;
      case "sandboxes_list":
        return { revision: this.revision, rows: this.rows } satisfies SandboxList;
      case "workspace_snapshot":
        return this.snap;
      case "startup_notices":
        return [];
      case "metrics_subscribe":
        void this.metrics(Array.isArray(args.names) ? args.names.filter((n): n is string => typeof n === "string") : []);
        return null;
      case "view_visibility":
      case "pty_input":
        (window.__NSB_PTY_INPUT__ ??= []).push(...((args.data as number[]) ?? []));
        return null;
      case "pty_resize":
      case "pty_ack":
      case "pty_close":
      case "plugin:opener|open_url":
        return null;
      case "sandboxes_unsaved_files": {
        const all = window.__NSB_LOST_FILES__ ?? {};
        return (Array.isArray(args.names) ? args.names : []).filter((n) => String(n) in all).map((n) => ({ sandbox: String(n), ...all[String(n)] }));
      }
      case "sandbox_save_files": {
        const name = String(args.name);
        const group = String(args.group);
        (window.__NSB_SB_SAVES__ ??= []).push({ name, group, dest: args.dest === null ? null : String(args.dest) });
        return { dest: `${String(args.dest)}/${group}`, saved: 7, same: 0, skipped: [], differs: [], left_out: [], note: null };
      }
      case "sandboxes_project_work":
        // The stub's sandboxes with a project have a clone to save.
        return (Array.isArray(args.names) ? args.names : []).filter((n) => this.rows.some((r) => r.name === n && r.project !== null));
      case "sandbox_stop_and_remove":
        if (window.__NSB_DISK_SAVED__ === args.name && !args.keepClones) throw { code: "SavedWork", message: DISK_SAVED } satisfies ApiError;
        if (window.__NSB_DISK_ONLY__ === args.name && !args.keepClones) {
          throw { code: "UnsavedWork", message: "Its work is not all in the project (the changes in /work/tools could not be committed; no progress for 20 s)." } satisfies ApiError;
        }
        // A VM that does not stop within the wait is not removed (the bulk
        // delete's partial failure, e2e/bulk.spec.ts).
        if (args.name === "goose-c41d08") {
          // Its stop was taken: it goes on stopping, and Kill is offered.
          void this.setRow("goose-c41d08", { state: "stopping", overdue: true });
          throw { code: "Conflict", message: "goose-c41d08 is still stopping, so it was not removed. Try again in a moment." } satisfies ApiError;
        }
        (window.__NSB_REMOVED__ ??= []).push(String(args.name));
        return this.removeRow(String(args.name));
      case "sandbox_action":
        if (window.__NSB_HOLD_ACTIONS__) {
          // A held Start / Restart of a stopped sandbox: it boots meanwhile (the
          // core's Restart answers only once it runs), so its row reads starting.
          const row = this.rows.find((r) => r.name === args.name);
          if (window.__NSB_BOOT_WHILE_HELD__ && args.action === "restart" && row && row.state === "stopped") {
            void this.setRow(row.name, { state: "starting", exit_code: null });
          }
          return (async () => {
            while (window.__NSB_HOLD_ACTIONS__) await new Promise((r) => setTimeout(r, 50));
            return this.handle(cmd, args);
          })();
        }
        return this.act(String(args.name), String(args.action));
      case "pty_open":
        return this.ptyOpen(typeof args.paneId === "number" ? args.paneId : -1, args.onData);
      case "pane_boot_log":
        return BOOT_LOG;
      case "pane_attach":
        return this.attach(args.req as AttachPane);
      case "pane_start":
        return this.start(id, args.freshConversation === true, typeof args.sessionId === "string" ? args.sessionId : null);
      case "pane_new_conversation":
        this.chosen.delete(id);
        this.fresh.add(id);
        return null;
      case "pane_sessions":
        return this.sessions(id);
      case "pane_resume_session":
        this.chooseSession(id, args.sessionId);
        return null;
      case "pane_session_delete":
        return this.deleteSession(id, args.sessionId);
      case "pane_retry":
        return this.retry(id, (args.home ?? null) as HomeChoice | null);
      case "pane_look_now":
        return null;
      case "pane_changed_files":
        return id === 1 ? FILES : [];
      case "pane_diff":
        return FILES.map((f) => `${f.status}\t${f.path}`).join("\n");
      case "pane_branch_changes":
        return BRANCH_CHANGES;
      case "pane_earlier_files":
        return [{ status: "A", path: "crates/host/src/old_retry.rs", added: 12, removed: 0, changed_ms: null }];
      case "pane_branch_open":
        return null;
      case "pane_pr_info":
        return window.__NSB_PR_DOUBTS__ ? prInfoDoubts() : prInfo();
      case "pane_repos":
        window.__NSB_REPOS_READS__ = (window.__NSB_REPOS_READS__ ?? 0) + 1;
        return repos(id);
      case "pane_commit":
        (window.__NSB_COMMITS__ ??= []).push({ repo: String(args.repo), paths: args.paths as string[], message: String(args.message) });
        if (window.__NSB_COMMIT_FAILS__) throw { code: "Conflict", message: "The clone could not take the commit: its index changed meanwhile." } satisfies ApiError;
        return { commit: "c0ffee1" };
      case "pane_save_files": {
        const group = String(args.group);
        const dest = args.dest === null ? null : String(args.dest);
        const replace = (args.replace as string[] | undefined) ?? [];
        (window.__NSB_SAVES__ ??= []).push({ group, dest, mode: replace.length > 0 ? "replace" : "ask" });
        const parent = dest ?? (SAVED.get(group) ?? "/Users/me/Projects/x").replace(/\/[^/]*$/, "");
        const to = `${parent}/${group}`;
        if (window.__NSB_SAVE_DIFFERS__ && replace.length === 0) {
          window.__NSB_SAVE_DIFFERS__ = false;
          return { dest: to, saved: 0, same: 0, skipped: [], differs: ["src/App.jsx"], left_out: [], note: null };
        }
        SAVED.set(group, to);
        return { dest: to, saved: 7, same: 0, skipped: [], differs: [], left_out: ["node_modules"], note: null };
      }
      case "pane_saved_reveal":
      case "pane_save_cancel":
        return null;
      case "plugin:path|resolve_directory":
        return "/Users/me";
      case "pane_file_view":
        (window.__NSB_FILE_VIEWS__ ??= []).push({ path: String(args.path), whole: Boolean(args.whole) });
        return fileView(String(args.path), Boolean(args.whole));
      case "pane_file_open":
        (window.__NSB_FILE_OPENS__ ??= []).push({ path: String(args.path), reference: args.reference === null || args.reference === undefined ? null : String(args.reference) });
        return openedFile(String(args.path), args.reference === null || args.reference === undefined ? null : String(args.reference));
      case "pane_file_save":
        return savedFile(String(args.path), String(args.text), String(args.sha256), Boolean(args.force));
      case "pane_push_branch":
        (window.__NSB_PUSHES__ ??= []).push({ repo: String(args.repo), shown: String(args.shown), head: String(args.head) });
        return String(args.shown);
      case "pane_pr_create": {
        (window.__NSB_PR_CREATES__ ??= []).push(args.req as PrRequest);
        const gh = !window.__NSB_NO_GH__;
        return gh
          ? { url: "https://github.com/acme/nanosandbox/pull/42", created: true }
          : { url: "https://github.com/acme/nanosandbox/compare/main...nanosb/a3f9c1?expand=1", created: false };
      }
      case "pane_focus":
        // The response comes before the snapshot event (the order a real
        // invoke can take), so the UI must not rely on the event arriving first.
        setTimeout(() => void this.update((s) => ({ ...s, focused: id, hidden: s.hidden.filter((h) => h !== id), zoomed: s.zoomed === null ? null : id })), 30);
        return null;
      case "pane_zoom":
        return this.update((s) => ({ ...s, zoomed: s.zoomed === id ? null : id, focused: id }));
      case "pane_hide":
        return this.update((s) => ({ ...s, hidden: [...s.hidden, id], focused: s.focused === id ? nextVisible(s, id) : s.focused }));
      case "layout_set":
        return this.update((s) => ({ ...s, layout: args.layout === "grid" ? "grid" : "tabs" }));
      case "drawer_width_get":
        return stubDrawerWidth();
      case "drawer_width_set":
        return stubDrawerWidth(typeof args.width === "number" ? args.width : undefined);
      case "sandboxes_drawer_width_get":
        return stubSandboxesDrawerWidth();
      case "sandboxes_drawer_width_set":
        return stubSandboxesDrawerWidth(typeof args.width === "number" ? args.width : undefined);
      case "pane_kill":
        // The Workspace's kill confirm (e2e/confirms.spec.ts): the pane shows
        // its stop's steps (with Saving project work for a clone), then goes away.
        return this.killPane(id, args.keepClone === true);
      case "sandboxes_prune_stopped":
        return { removed: [], failed: [] };
      case "command_run": {
        // `/add --name <a pane's sandbox>`: refused as the core refuses it.
        const taken = /^\/add\b.*\s--name\s+(\S+)/.exec(String(args.input))?.[1];
        if (taken && this.snap.panes.some((p) => p.sandbox === taken)) {
          throw { code: "Conflict", message: `A sandbox named ${taken} already exists` } satisfies ApiError;
        }
        const focused = this.snap.panes.find((p) => p.id === this.snap.focused) ?? null;
        // `/stop` and `/restart` ask while files hang on the run (workspace.rs `asks_first`).
        const ends = this.rows.find((r) => r.name === focused?.sandbox)?.ends_with_run;
        const action = /^\/(stop|restart)$/.exec(String(args.input).trim())?.[1] as "stop" | "restart" | undefined;
        if (focused && ends && action) return { kind: "EndsWithRun", sandbox: focused.sandbox, action, ends } satisfies CommandOutcome;
        return stubCommand(String(args.input), focused?.id ?? null, focused?.sandbox ?? null) satisfies CommandOutcome;
      }
      case "command_confirm":
        return stubConfirm(args.action as ConfirmAction);
      case "agents_catalog":
        return CATALOG;
      case "agent_create":
        (window.__NSB_CREATE_OWN__ ??= []).push(args.own as OwnVar[]);
        return this.create(args.req as NewAgentReq);
      case "recent_projects":
        return recentEntries(Date.now());
      case "project_status":
        return projectStatus(String(args.project));
      case "project_setup_get":
        // Web shop's last sandbox worked in one of its folders, used sql-conventions and left out the default release-notes.
        return args.project === "web-shop"
          ? { sandbox: "claude-77c2e0", skills: { picked: ["0000000000000c03"], excluded: ["0000000000000c02"] }, mcp: { picked: [], excluded: [] }, picks: { picked: [], excluded: [] }, sources: { project: "web-shop", folders: ["~/devdone-labs/webshop-api"], repositories: [] }, saved_ms: 0 }
          : null;
      case "agent_check":
        return this.check(args.req as NewAgentReq);
      case "project_branches":
        return args.project === PROJECT ? ["nanosb/a3f9c1", "nanosb/7be210"] : [];
      case "env_keys":
        return (Array.isArray(args.keys) ? args.keys : []).map((key) => ({ key: String(key), configured: CONFIGURED.has(String(key)) }));
      case "palette_complete":
        return paletteItems(String(args.input ?? ""), this.snap.panes);
      default: {
        const runtime = this.runtime.handle(cmd);
        if (runtime !== undefined) return runtime;
        const update = this.updates.handle(cmd);
        if (update !== undefined) return update;
        const addon = this.addon.handle(cmd, args);
        if (addon !== undefined) return addon;
        const page = this.pages.handle(cmd, args);
        if (page !== undefined) return page;
        const volume = this.volumes.handle(cmd, args);
        if (volume !== undefined) return volume;
        if (cmd === "image_pull" && this.screen === "img-pull") {
          stalledPull(args.onEvent, (channel, index, message) => internals().runCallback(channel, { index, message }));
          return { id: 1 };
        }
        const setting = this.settings.handle(cmd, args);
        if (setting !== undefined) return setting;
        const artifact = this.artifacts.handle(cmd, args);
        if (artifact !== undefined) return artifact;
        const skill = this.skills.handle(cmd, args);
        if (skill !== undefined) return skill;
        const mcp = this.mcp.handle(cmd, args);
        if (mcp !== undefined) return mcp;
        const send = (channel: number, index: number, message: unknown) => internals().runCallback(channel, { index, message });
        const ch = channelId(args.onLine);
        if (cmd === "logs_follow" && args.sandbox === "opencode-91aa4e" && ch !== null) {
          const after = typeof args.cursor === "string" ? Number(args.cursor) : 0;
          const lines = headlessLogs().filter((l) => Number(l.cursor) > after);
          setTimeout(() => lines.forEach((line, i) => send(ch, i, { kind: "Line", line })), 20);
          return { id: 4 };
        }
        const imported = importHandle(cmd, args, send, (sandbox, agent, model) => this.importPane(sandbox, agent, model));
        if (imported !== undefined) return imported;
        const v = drawerHandle(cmd, args, (channel, index, message) => internals().runCallback(channel, { index, message }));
        if (v === undefined) throw unsupported(cmd);
        return v;
      }
    }
  }
}

/**
 * Answer IPC with the sketch's sample data. Call before the shell mounts;
 * returns the screen, or null for an unknown screen name.
 */
export function installStub(value: string): StubScreen | null {
  if (!isStubScreen(value)) {
    console.warn(`nanosb: unknown stub screen ${value} (use ${SCREENS.join(", ")})`);
    return null;
  }
  const backend = new StubBackend(value);
  window.__NSB_SAVE_CONVERSATION__ = (paneId, title) => backend.saveConversation(paneId, title);
  window.__NSB_AGENT_WRITES__ = agentWrites;
  mockWindows("main");
  mockIPC((cmd, args) => backend.handle(cmd, (args ?? {}) as Record<string, unknown>), { shouldMockEvents: true });
  console.info(`nanosb: ${STUB_MARKER} serving the "${value}" sketch screen`);
  return value;
}

/** Put the mounted shell into the sketch screen's state. */
export async function showScreen(shell: NsbShell, screen: StubScreen, tab: DrawerTab | null = null): Promise<void> {
  if (screen === "sb" || screen === "import") shell.view = "sandboxes";
  if (screen === "vol" || screen === "vol-idle" || screen === "vol-empty" || screen === "vol-new" || screen === "vol-old" || screen === "vol-unshared") shell.view = "volumes";
  if (screen === "img" || screen === "img-pull" || screen === "img-nocap") shell.view = "images";
  if (screen === "secrets") shell.view = "secrets";
  if (screen === "env") shell.view = "environment";
  if (screen === "settings") shell.view = "settings";
  if (screen === "artifacts") shell.view = "artifacts";
  if (screen === "skills") shell.view = "skills";
  if (screen === "mcp") shell.view = "mcp";
  await shell.updateComplete;
  // The panel lies over the table, so it opens only where a tab is asked for.
  if (screen === "sb" && tab !== null) {
    const table = shell.shadowRoot?.querySelector<NsbSandboxes>("nsb-sandboxes");
    if (table) {
      table.selected = "claude-a3f9c1";
      await table.updateComplete;
      const drawer = table.shadowRoot?.querySelector("nsb-sandbox-drawer");
      if (drawer) drawer.tab = tab;
    }
  }
  if (screen === "import") {
    const table = shell.shadowRoot?.querySelector<NsbSandboxes>("nsb-sandboxes");
    if (table) table.importPath = STUB_MANIFEST;
  }
  if (screen === "new") {
    await delay(100);
    shell.openSheet({ use_env: ["GITHUB_TOKEN"] });
  }
  if (screen === "vol-new") {
    await delay(300);
    const view = shell.shadowRoot?.querySelector<NsbVolumes>("nsb-volumes");
    view?.openCreate();
    view?.patchForm({ name: "npm-cache", backing: "external", dir: "/Users/me/caches/npm" });
  }
  if (screen === "img-pull") {
    await delay(300);
    const view = shell.shadowRoot?.querySelector<NsbImages>("nsb-images");
    view?.openPull();
    if (view) {
      view.reference = "ghcr.io/nanosandboxai/claude:latest";
      void view.startPull(view.reference);
    }
  }
  if (screen === "pal") {
    await delay(300);
    shell.openPalette("/k");
  }
}
