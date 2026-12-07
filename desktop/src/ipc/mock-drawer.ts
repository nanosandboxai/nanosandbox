// Dev-only mock data for the sandbox drawer tabs and the Volumes view
// (imported only by src/ipc/mock.ts, so `vite build` drops it too). Values
// follow the sketch: claude-a3f9c1's recent logs, screen 5's three volumes.
import { Channel } from "@tauri-apps/api/core";
import type { FsEntryDto } from "./bindings/FsEntryDto";
import type { FsPreview } from "./bindings/FsPreview";
import type { LogEvent } from "./bindings/LogEvent";
import type { LogLineDto } from "./bindings/LogLineDto";
import type { SecretName } from "./bindings/SecretName";
import type { SnapshotRow } from "./bindings/SnapshotRow";
import type { VolumeRow } from "./bindings/VolumeRow";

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

export const SECRETS: SecretName[] = [{ key: "ANTHROPIC_API_KEY" }, { key: "GITHUB_TOKEN" }];

export const VOLUMES: VolumeRow[] = [
  { name: "pg-data", backing: "disk-image · ext4", host_path: "~/.nanosandbox/volumes/pg-data/disk.raw", used_bytes: 1.8 * GIB, quota_bytes: 10 * GIB, mounted_in: ["pg-test:/var/lib/postgresql"] },
  { name: "npm-cache", backing: "dir", host_path: "~/.nanosandbox/volumes/npm-cache/data", used_bytes: 290 * MIB, quota_bytes: null, mounted_in: ["web-preview:/root/.npm"] },
  { name: "scratch", backing: "dir", host_path: "~/.nanosandbox/volumes/scratch/data", used_bytes: 12 * MIB, quota_bytes: null, mounted_in: [] }
];

type Send = (channelId: number, index: number, message: unknown) => void;

/**
 * Answer the drawer/Volumes commands; `undefined` for any other command.
 * `send` delivers a channel message (the mock's `runCallback`).
 */
export function drawerHandle(cmd: string, args: Record<string, unknown>, send: Send): unknown {
  switch (cmd) {
    case "logs_follow": {
      const ch = args.onLine;
      if (ch instanceof Channel) {
        const after = typeof args.cursor === "string" ? Number(args.cursor) : -1;
        const lines = LOG_LINES.filter((l) => Number(l.cursor) > after);
        setTimeout(() => lines.forEach((line, i) => send(ch.id, i, { kind: "Line", line } satisfies LogEvent)), 20);
      }
      return { id: 1 };
    }
    case "logs_stop":
      return null;
    case "logs_recent":
      return LOG_LINES.slice(-Number(args.n ?? 4));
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
    case "snapshot_fork":
    case "sandbox_fork":
      return `${String(args.sandbox)}-fork-1a2b`;
    case "snapshot_restore":
    case "snapshot_remove":
    case "secret_set":
    case "secret_remove":
    case "volume_create":
    case "volume_remove":
    case "volume_browse":
      return null;
    case "secret_list":
      return SECRETS;
    case "volume_list":
      return VOLUMES;
    default:
      return undefined;
  }
}
