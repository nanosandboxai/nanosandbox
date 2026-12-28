// Pure helpers for the sandbox detail drawer's tabs and the Volumes view.
import type { ChangedFile } from "./ipc/bindings/ChangedFile";
import type { LogLineDto } from "./ipc/bindings/LogLineDto";
import type { VolumeRow } from "./ipc/bindings/VolumeRow";
import { ago, bytes } from "./format";

export type DrawerTab = "overview" | "logs" | "files" | "snapshots" | "env" | "skills" | "mcp";

export interface TabDef {
  key: DrawerTab;
  label: string;
  /** Capability the tab needs; it is hidden without it. */
  cap: string | null;
}

/** The sketch's `.dtabs`, in order. */
export const DRAWER_TABS: readonly TabDef[] = [
  { key: "overview", label: "Overview", cap: null },
  { key: "logs", label: "Logs", cap: "logs" },
  { key: "files", label: "Files", cap: "fs" },
  { key: "snapshots", label: "Snapshots", cap: "snapshots" },
  // The app's own list (the stores and the sandbox's picks): no runtime capability.
  { key: "env", label: "Env", cap: null },
  // The app's Skills store and the sandbox's picks (nsb-sandbox-skills): no runtime capability.
  { key: "skills", label: "Skills", cap: null },
  // The app's MCP store and the sandbox's picks (nsb-sandbox-mcp): no runtime capability.
  { key: "mcp", label: "MCP", cap: null }
];

/** The tabs the runtime supports. */
export function visibleTabs(capabilities: readonly string[]): TabDef[] {
  return DRAWER_TABS.filter((t) => t.cap === null || capabilities.includes(t.cap));
}

/**
 * The helper capability uploads need: `fs_write_stream` relayed through the
 * helper (a 0.3.0 helper drops the client's data frames, so uploads hang).
 * Mirrors the Rust `commands::fs::UPLOAD_CAP`.
 */
export const UPLOAD_CAP = "fs_write_relay";

/** Why Upload is disabled with these capabilities, or `null` when it works. */
export function uploadBlocked(capabilities: readonly string[]): string | null {
  return capabilities.includes(UPLOAD_CAP)
    ? null
    : "Upload needs a newer runtime (the fs_write_relay capability) — update Nanosandbox";
}

/** Lines the Logs tab keeps (older ones scroll away). */
export const MAX_LOG_LINES = 2000;

const pad = (n: number) => String(n).padStart(2, "0");

/** `12:01:02` (local time); `--:--:--` when the runtime did not stamp it. */
export function logTime(ms: number): string {
  if (ms <= 0) return "--:--:--";
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** One log line as the sketch's `.logs` block prints it: time, source, text. */
export function formatLogLine(l: LogLineDto): string {
  return `${logTime(l.timestamp_ms)} ${l.source.padEnd(6)}  ${l.data}`;
}

/** `lines` + `more`, keeping the newest MAX_LOG_LINES. */
export function appendLines(lines: readonly LogLineDto[], more: readonly LogLineDto[]): LogLineDto[] {
  const all = [...lines, ...more];
  return all.length > MAX_LOG_LINES ? all.slice(all.length - MAX_LOG_LINES) : all;
}

/** The parent of a guest path (`/` stays `/`). */
export function parentPath(path: string): string {
  const trimmed = path.replace(/\/+$/, "");
  const i = trimmed.lastIndexOf("/");
  return i <= 0 ? "/" : trimmed.slice(0, i);
}

/** Breadcrumbs for a guest path: `[["/", "/"], ["home", "/home"], …]`. */
export function crumbs(path: string): [string, string][] {
  const out: [string, string][] = [["/", "/"]];
  let at = "";
  for (const part of path.split("/").filter(Boolean)) {
    at += `/${part}`;
    out.push([part, at]);
  }
  return out;
}

/** Sizes as the sketch writes them: `12 MB`, `1.8 GB`, `10 GB`. */
export function size(n: number): string {
  return bytes(n).replace(/\.0 GB$/, " GB");
}

/** File sizes: `512 B`, `4.0 KB`, `12 MB`. */
export function fileSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 ** 2) return `${(n / 1024).toFixed(1)} KB`;
  return size(n);
}

/** `1.8 GB / 10 GB`, or just the size without a quota. */
export function sizeQuota(v: VolumeRow): string {
  return v.quota_bytes !== null ? `${size(v.used_bytes)} / ${size(v.quota_bytes)}` : size(v.used_bytes);
}

/** The Kind column: a shared volume, else what is on this device. */
export function volumeKind(v: VolumeRow): string {
  return v.kind === "shared" ? "Shared" : "On this device";
}

/** What backs a volume on this device, in words. */
export function volumeBacking(v: VolumeRow): string {
  return v.kind === "folder" ? "folder" : v.backing.replace("disk-image", "disk image");
}

/** The Last saved column: `2h ago`, `never`; null for a volume that keeps no versions. */
export function lastSaved(v: VolumeRow, now: number): string | null {
  if (v.kind !== "shared") return null;
  if (v.versions_error !== null) return "unknown";
  return v.saved_at_ms === null ? "never" : ago(v.saved_at_ms, now);
}

/** The Volumes head's subtitle: `3 volumes · 2.1 GB` (`1 volume · 12 MB`). */
export function volumeSummary(rows: readonly VolumeRow[]): string {
  const n = rows.length;
  return `${n} volume${n === 1 ? "" : "s"} · ${size(rows.reduce((t, v) => t + v.used_bytes, 0))}`;
}

/** Upload progress as a percentage (0–100). */
export function percent(sent: number, total: number): number {
  return total <= 0 ? 100 : Math.min(100, Math.round((100 * sent) / total));
}

/** "+18 −2" parts of a changed file (zero sides left out; nothing for a binary). */
export function deltaParts(f: ChangedFile): { add: string | null; del: string | null } {
  return {
    add: f.added !== null && f.added > 0 ? `+${f.added}` : null,
    del: f.removed !== null && f.removed > 0 ? `−${f.removed}` : null
  };
}
