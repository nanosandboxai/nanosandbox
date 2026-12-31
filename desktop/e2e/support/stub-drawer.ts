// Test-only stub data for the sandbox drawer tabs and the Volumes view
// (see ipc-stub.ts). Values
// follow the sketch: claude-a3f9c1's recent logs, screen 5's images and volumes.
import { channelId } from "./channel";
import type { FsEntryDto } from "../../src/ipc/bindings/FsEntryDto";
import type { FsPreview } from "../../src/ipc/bindings/FsPreview";
import type { LogEvent } from "../../src/ipc/bindings/LogEvent";
import type { LogLineDto } from "../../src/ipc/bindings/LogLineDto";
import type { RecentLogs } from "../../src/ipc/bindings/RecentLogs";
import type { LastRun } from "../../src/ipc/bindings/LastRun";
import type { SandboxDetails } from "../../src/ipc/bindings/SandboxDetails";
import type { SnapshotRow } from "../../src/ipc/bindings/SnapshotRow";
import type { VolumeRow } from "../../src/ipc/bindings/VolumeRow";
import type { VolumeVersion } from "../../src/ipc/bindings/VolumeVersion";
import type { ImagePullEvent } from "../../src/ipc/bindings/ImagePullEvent";
import type { ImageRow } from "../../src/ipc/bindings/ImageRow";

const MIB = 1024 ** 2;
const GIB = 1024 ** 3;

/** Today at `hh:mm:ss` (local), as epoch ms. */
function at(hh: number, mm: number, ss: number): number {
  const d = new Date();
  d.setHours(hh, mm, ss, 0);
  return d.getTime();
}

const LOG_SOURCE: [number, number, number, string, string][] = [
  [12, 1, 2, "system", "state starting → running"],
  [12, 1, 2, "system", "exec-agent vsock:1024 ready"],
  [12, 1, 3, "system", "pty session 1 cols=96 rows=28"],
  [12, 1, 4, "pty", "✻ Welcome to Claude Code"],
  [12, 2, 10, "pty", "> add a retry to the supervisor client"],
  [12, 2, 12, "pty", "● Reading crates/host/src/supervisor/client.rs"],
  [12, 3, 41, "pty", "● Update(client.rs) — 18 additions, 3 removals"],
  [12, 4, 5, "stdout", "running cargo test -p nanosb-host"],
  [12, 5, 58, "stdout", "test result: ok. 42 passed; 0 failed"],
  [12, 6, 0, "stderr", "warning: unused import `std::io::Write`"],
  [12, 9, 31, "system", "snapshot a3f9c1-20261207-1209 created"],
  [12, 14, 40, "system", "metrics cpu=12% mem=812M"]
];

export const LOG_LINES: LogLineDto[] = LOG_SOURCE.map(([h, m, s, source, data], i) => ({
  cursor: String(i),
  timestamp_ms: at(h, m, s),
  source,
  data
}));

/**
 * opencode-91aa4e (stopped, no supervisor): its last lines come from the log
 * file (`source: "file"`); the first has no time of its own (`timestamp_ms` 0).
 */
export const FILE_LINES: LogLineDto[] = [
  { cursor: "", timestamp_ms: 0, source: "system", data: "supervisor log opened" },
  ...([
    [13, 58, 41, "exec-agent   pty session 1 closed"],
    [14, 2, 7, "supervisor   stop requested"],
    [14, 2, 7, "exec-agent   SIGTERM → opencode (pid 214)"],
    [14, 2, 8, "exec-agent   opencode exited 0"],
    [14, 2, 8, "supervisor   state running → stopped (exit 0)"]
  ] as const).map(([h, m, sec, data]) => ({ cursor: "", timestamp_ms: at(h, m, sec), source: "system", data }))
];

/** The core's words for a run whose supervisor went without one (crates/host `ENDED_UNSEEN`). */
export const ENDED_UNSEEN = "It ended without a word: the computer restarted, or its process was killed.";

/** The drawer's Last run card (`sandbox_last_run`): only the stopped opencode-91aa4e has one. */
function lastRun(name: string): LastRun | null {
  if (name !== "opencode-91aa4e") return null;
  const stopped = at(14, 2, 8);
  if (window.__NSB_STOPPED_PANE__ === "unseen") return { started_ms: stopped - 72 * 60_000, stopped_ms: stopped, exit_code: null, failed: false, reason: ENDED_UNSEEN };
  return { started_ms: stopped - (72 * 60_000), stopped_ms: stopped, exit_code: 0, failed: false, reason: null };
}

/** The drawer's details (`sandbox_details`): claude-a3f9c1 as the sketch (2 vCPU · 2 GB · no timeout). */
function details(name: string): SandboxDetails {
  const project = name.startsWith("web") || name.startsWith("pg") ? null : "/home/developer/nanosandbox";
  return {
    cpus: 2,
    memory_mb: name === "claude-a3f9c1" ? 2048 : 4096,
    timeout_secs: 0,
    workdir: project,
    ports: name === "web-preview" ? ["3000 → 3000"] : name === "pg-test" ? ["5432 → 5432"] : [],
    volumes: name === "pg-test" ? ["pg-data → /var/lib/postgresql"] : [],
    home: "/Users/me"
  };
}

const dir = (path: string, name: string): FsEntryDto => ({ name, path: `${path === "/" ? "" : path}/${name}`, kind: "dir", size: 0, mtime_ms: null });
const file = (path: string, name: string, size: number): FsEntryDto => ({ name, path: `${path}/${name}`, kind: "file", size, mtime_ms: null });

const TREE: Record<string, FsEntryDto[]> = {
  "/": ["bin", "etc", "home", "root", "tmp", "usr", "workspace"].map((n) => dir("/", n)),
  "/workspace": [
    dir("/workspace", "crates"),
    dir("/workspace", "docs"),
    dir("/workspace", "src"),
    file("/workspace", "Cargo.lock", 182_311),
    file("/workspace", "Cargo.toml", 2_418),
    file("/workspace", "README.md", 9_874),
    { name: "VERSION", path: "/workspace/VERSION", kind: "symlink", size: 0, mtime_ms: null }
  ]
};

const README = `# Nanosandbox

Nanosandbox runs AI coding agents inside hardware-isolated microVM sandboxes.

## Quick start

    nanosb run claude --project .
`;

export const SNAPSHOTS: SnapshotRow[] = [
  { id: "a3f9c1-20261207-1209", sandbox: "claude-a3f9c1", image: "ghcr.io/nanosandboxai/claude:latest", created_at_ms: Date.now() - 5 * 60_000, includes_memory: false },
  { id: "a3f9c1-20261206-1744", sandbox: "claude-a3f9c1", image: "ghcr.io/nanosandboxai/claude:latest", created_at_ms: Date.now() - 26 * 3_600_000, includes_memory: false }
];


/** What only a shared volume has. */
const ON_DEVICE = { home_of: null, written_by: null, saved_at_ms: null, versions_error: null } as const;

const sharedRow = (name: string, used: number, gb: number): VolumeRow => ({
  ...ON_DEVICE,
  name,
  kind: "shared",
  backing: "disk-image · ext4",
  host_path: `~/.nanosandbox/volumes/${name}/disk.raw`,
  used_bytes: used,
  quota_bytes: gb * GIB,
  mounted_in: []
});

export const VOLUMES: VolumeRow[] = [
  { ...ON_DEVICE, name: "pg-data", kind: "disk_image", backing: "disk-image · ext4", host_path: "~/.nanosandbox/volumes/pg-data/disk.raw", used_bytes: 1.8 * GIB, quota_bytes: 10 * GIB, mounted_in: ["pg-test:/var/lib/postgresql"] },
  { ...ON_DEVICE, name: "npm-cache", kind: "folder", backing: "dir", host_path: "~/.nanosandbox/volumes/npm-cache/data", used_bytes: 290 * MIB, quota_bytes: null, mounted_in: ["web-preview:/root/.npm"] },
  { ...ON_DEVICE, name: "scratch", kind: "folder", backing: "dir", host_path: "~/.nanosandbox/volumes/scratch/data", used_bytes: 12 * MIB, quota_bytes: null, mounted_in: [] },
  { ...sharedRow("nanosandbox", 3.4 * GIB, 16), home_of: "/Users/me/devdone-labs/nanosandbox", mounted_in: ["claude-a3f9c1:/home/developer"], written_by: "claude-a3f9c1" },
  sharedRow("datasets", 640 * MIB, 32)
];

/** The versions of the stub's shared volumes, newest first. */
const versions = (): Map<string, VolumeVersion[]> =>
  new Map([
    [
      "nanosandbox",
      [
        { id: "c3", saved_at_ms: Date.now() - 2 * 3_600_000, kept: false, notice: null },
        { id: "c2", saved_at_ms: Date.now() - 26 * 3_600_000, kept: true, notice: null },
        { id: "c1", saved_at_ms: Date.now() - 3 * 86_400_000, kept: false, notice: "The last changes may be missing: the sandbox did not answer." }
      ]
    ],
    ["datasets", [{ id: "d1", saved_at_ms: Date.now() - 6 * 86_400_000, kept: true, notice: null }]]
  ]);

/** volumes.rs `OLD_HELPER`: every volume call of a helper from before `host_volumes`. */
export const OLD_HELPER =
  "The running runtime helper is older than this app and can't manage volumes without a sandbox. Restart the runtime helper to update it.";

/**
 * The host's volumes, stateful: create adds a row (managed or on an existing
 * folder), remove drops one but refuses a volume a running sandbox mounts
 * (like the helper). `empty` starts with none; `old` is a helper from before
 * `host_volumes`, so every call fails with {@link OLD_HELPER}. Shared volumes can
 * be saved, copied and, while no sandbox writes to one, restored.
 */
export class VolumesStub {
  private rows: VolumeRow[];
  private readonly versions = versions();

  constructor(
    private readonly running: readonly string[],
    private readonly mode: "sketch" | "empty" | "old" | "unshared"
  ) {
    this.rows = mode === "empty" ? [] : VOLUMES.filter((v) => mode !== "unshared" || v.kind !== "shared");
  }

  private save(name: string): VolumeVersion {
    const saved = this.versions.get(name) ?? [];
    const v: VolumeVersion = { id: `m${saved.length + 1}`, saved_at_ms: Date.now(), kept: true, notice: null };
    this.versions.set(name, [v, ...saved]);
    return v;
  }

  /** Answer the volume commands; `undefined` for any other. */
  handle(cmd: string, args: Record<string, unknown>): unknown {
    if (!cmd.startsWith("volume_")) return undefined;
    if (this.mode === "old") throw { code: "Conflict", message: OLD_HELPER };
    const name = String(args.name);
    switch (cmd) {
      case "volume_list":
        return this.rows.map((r) => ({
          ...r,
          written_by: r.written_by !== null && this.running.includes(r.written_by) ? r.written_by : null,
          saved_at_ms: this.versions.get(r.name)?.[0]?.saved_at_ms ?? null
        }));
      case "volume_create": {
        if (this.rows.some((r) => r.name === name)) throw { code: "Conflict", message: `volume '${name}' already exists` };
        const dir = typeof args.dir === "string" ? args.dir : null;
        const row: VolumeRow = { ...ON_DEVICE, name, kind: "folder", backing: "dir", host_path: dir ?? `~/.nanosandbox/volumes/${name}/data`, used_bytes: 0, quota_bytes: null, mounted_in: [] };
        this.rows = [...this.rows, row];
        return row;
      }
      case "volume_remove": {
        const users = (this.rows.find((r) => r.name === name)?.mounted_in ?? []).map((m) => m.split(":")[0]).filter((s) => this.running.includes(s));
        if (users.length > 0) throw { code: "Conflict", message: `volume '${name}' is mounted by running sandbox(es): ${users.join(", ")}; stop them first` };
        this.rows = this.rows.filter((r) => r.name !== name);
        return null;
      }
      case "volume_create_shared":
      case "volume_copy": {
        const made = cmd === "volume_copy" ? String(args.newName) : name;
        if (this.rows.some((r) => r.name === made)) throw { code: "Conflict", message: `volume '${made}' already exists` };
        const from = this.rows.find((r) => cmd === "volume_copy" && r.name === name);
        this.rows = [...this.rows, sharedRow(made, from?.used_bytes ?? 0, from?.quota_bytes ? from.quota_bytes / GIB : Number(args.sizeGb))];
        return null;
      }
      case "volume_versions":
        return this.versions.get(name) ?? [];
      case "volume_save":
        return this.save(name);
      case "volume_restore": {
        const by = this.rows.find((r) => r.name === name)?.written_by;
        if (by && this.running.includes(by)) throw { code: "Conflict", message: `volume '${name}' is in use by another sandbox. Only one can write to it: stop that one first, attach it read-only, or use a copy` };
        this.save(name);
        return null;
      }
      case "volume_browse":
        return null;
      default:
        return undefined;
    }
  }
}

type Send = (channelId: number, index: number, message: unknown) => void;

const DAY = 86_400_000;

/** Screen 5's images (plus opencode, which the stub's opencode-91aa4e uses): 7 cached · 6.4 GB. */
function images(now: number): ImageRow[] {
  const row = (reference: string, name: string, tag: string, bytes: number, used_by: string[], days: number): ImageRow => ({
    reference,
    name,
    tag,
    digest: `sha256:${(name + tag).length.toString(16).padStart(4, "0")}e1f0`,
    size_bytes: Math.round(bytes),
    pulled_at_ms: now - days * DAY,
    used_by,
    used_by_unknown: false
  });
  return [
    row("ghcr.io/nanosandboxai/claude:latest", "ghcr.io/nanosandboxai/claude", "latest", 1.2 * GIB, ["claude-a3f9c1"], 2),
    row("ghcr.io/nanosandboxai/codex:latest", "ghcr.io/nanosandboxai/codex", "latest", 1.1 * GIB, ["codex-7be210"], 2),
    row("ghcr.io/nanosandboxai/goose:1.12", "ghcr.io/nanosandboxai/goose", "1.12", 980 * MIB, ["goose-c41d08"], 5),
    row("ghcr.io/nanosandboxai/opencode:latest", "ghcr.io/nanosandboxai/opencode", "latest", 2.5 * GIB, ["opencode-91aa4e"], 2),
    row("docker.io/library/node:22-alpine", "node", "22-alpine", 142 * MIB, ["web-preview"], 7),
    row("docker.io/library/postgres:17", "postgres", "17", 438 * MIB, ["pg-test"], 8),
    row("docker.io/library/ubuntu:24.04", "ubuntu", "24.04", 78 * MIB, [], 21)
  ];
}

/** References `image_remove` took away (this page load). */
const removedImages = new Set<string>();

/** A stub pull that stalls halfway (the `img-pull` parity screen): never ends. */
export function stalledPull(channel: unknown, send: Send): void {
  const ch = channelId(channel);
  if (ch === null) return;
  const events: ImagePullEvent[] = [
    { kind: "Progress", layer: "sha256:9a1f", current: 24 * MIB, total: 24 * MIB, done: true },
    { kind: "Progress", layer: "sha256:4c2e", current: 9 * MIB, total: 24 * MIB, done: false },
    { kind: "Progress", layer: "sha256:77d0", current: 0, total: 24 * MIB, done: false }
  ];
  events.forEach((ev, i) => setTimeout(() => send(ch, i, ev), 30 * (i + 1)));
}

/** A stub pull: three layers stream in, then the pull completes. */
function stubPull(channel: unknown, send: Send): void {
  const ch = channelId(channel);
  if (ch === null) return;
  const layers = ["sha256:9a1f", "sha256:4c2e", "sha256:77d0"];
  const events: ImagePullEvent[] = [];
  for (const layer of layers) {
    events.push({ kind: "Progress", layer, current: 0, total: 24 * MIB, done: false });
    events.push({ kind: "Progress", layer, current: 12 * MIB, total: 24 * MIB, done: false });
    events.push({ kind: "Progress", layer, current: 24 * MIB, total: 24 * MIB, done: true });
  }
  events.push({ kind: "End", error: null, cancelled: false });
  events.forEach((ev, i) => setTimeout(() => send(ch, i, ev), 60 * (i + 1)));
}

/**
 * Answer the drawer/Volumes/Images commands; `undefined` for any other command.
 * `send` delivers a channel message (the stub's `runCallback`).
 */
export function drawerHandle(cmd: string, args: Record<string, unknown>, send: Send): unknown {
  switch (cmd) {
    case "logs_follow": {
      const ch = channelId(args.onLine);
      if (ch !== null) {
        const after = typeof args.cursor === "string" ? Number(args.cursor) : -1;
        const lines = LOG_LINES.filter((l) => Number(l.cursor) > after);
        setTimeout(() => lines.forEach((line, i) => send(ch, i, { kind: "Line", line } satisfies LogEvent)), 20);
      }
      return { id: 1 };
    }
    case "logs_stop":
      return null;
    case "logs_recent":
      // The next N reads fail as an unreadable log file (e2e/sandbox-drawer.spec.ts).
      if ((window.__NSB_LOG_READ_FAILS__ ?? 0) > 0) {
        window.__NSB_LOG_READ_FAILS__ = (window.__NSB_LOG_READ_FAILS__ ?? 0) - 1;
        throw { code: "Internal", message: `Couldn't read the log of ${String(args.sandbox)}: Permission denied (os error 13)` };
      }
      if (args.sandbox === "opencode-91aa4e") return { lines: FILE_LINES, source: "file" } satisfies RecentLogs;
      return { lines: LOG_LINES.slice(-Number(args.n ?? 20)), source: "live" } satisfies RecentLogs;
    case "sandbox_last_run":
      return lastRun(String(args.name));
    case "sandbox_details":
      return details(String(args.name));
    case "sandbox_reveal_project":
      return null;
    case "sandbox_boot_phase":
      return args.name === "goose-c41d08" ? "Starting microVM" : null;
    case "fs_list":
      return TREE[String(args.path)] ?? [];
    case "fs_read":
      return { path: String(args.path), size: README.length, truncated: false, binary: false, text: README } satisfies FsPreview;
    case "fs_upload":
      return { upload_id: 1 };
    case "snapshot_list":
      return args.sandbox === "claude-a3f9c1" ? SNAPSHOTS : [];
    case "snapshot_create":
      return SNAPSHOTS[0];
    case "sandbox_fork":
      // The runtime's disk-full refusal, for the plain-language test (e2e/notify.spec.ts).
      if (args.sandbox === "codex-7be210") {
        throw { code: "Conflict", message: "invalid_state: host disk too full (785 MiB free, need at least 2048 MiB); free disk space" };
      }
      return `${String(args.sandbox)}-fork-1a2b`;
    case "snapshot_fork":
      return `${String(args.sandbox)}-fork-1a2b`;
    case "snapshot_restore":
    case "snapshot_remove":
      return null;
    case "image_list":
      return images(Date.now()).filter((r) => !removedImages.has(r.reference));
    case "image_pull":
      stubPull(args.onEvent, send);
      return { id: 1 };
    case "image_pull_cancel":
      return null;
    case "image_remove":
      // The next list leaves it out (e2e/bulk.spec.ts).
      removedImages.add(String(args.reference));
      return null;
    case "image_prune":
      return { removed: ["docker.io/library/ubuntu:24.04"], freed_bytes: 78 * MIB };
    default:
      return undefined;
  }
}
