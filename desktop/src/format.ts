import type { MetricsEvent } from "./ipc/bindings/MetricsEvent";

const GIB = 1024 ** 3;

/** Bytes as GiB with one decimal, e.g. `8.0`. */
export function gib(bytes: number): string {
  return (bytes / GIB).toFixed(1);
}

/** Bytes as GiB with one decimal, dropping a trailing `.0`: `9.1`, `24`. */
export function gibShort(bytes: number): string {
  return gib(bytes).replace(/\.0$/, "");
}

/** `1.4.2` → `1.4`; anything else is returned unchanged. */
export function majorMinor(version: string): string {
  const m = /^(\d+)\.(\d+)/.exec(version);
  return m ? `${m[1]}.${m[2]}` : version;
}

const MIB = 1024 ** 2;

/** Bytes for tables: `96 MB`, `1.1 GB` (binary units, short labels). */
export function bytes(n: number): string {
  if (n >= GIB) return `${(n / GIB).toFixed(1)} GB`;
  return `${Math.round(n / MIB)} MB`;
}

/** Elapsed milliseconds as `2s`, `14m`, `2h`, `3d`. */
export function duration(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

/** How long ago `ms` (epoch) was, for lists: `just now`, `2h ago`, `yesterday`, `3d ago`; 0 → null. */
export function ago(ms: number, now: number): string | null {
  if (ms <= 0) return null;
  const s = Math.max(0, Math.floor((now - ms) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86_400) return `${Math.floor(s / 3600)}h ago`;
  if (s < 2 * 86_400) return "yesterday";
  return `${Math.floor(s / 86_400)}d ago`;
}

/** The warning for a compatible runtime helper older than this app (decision R2: the app offers Restart runtime). */
export function outdatedMessage(runtimeVersion: string, appVersion: string): string {
  return `An older runtime (v${runtimeVersion}) is running. Restart it to use v${appVersion} — running sandboxes keep running.`;
}

/** What the CPU meter's percent is of: all the sandbox's vCPUs together. */
export function cpuTitle(m: Pick<MetricsEvent, "cpus">): string {
  if (m.cpus === 0) return "Of the sandbox's vCPUs";
  return m.cpus === 1 ? "Of its 1 vCPU" : `Of its ${m.cpus} vCPUs together`;
}

/** The memory meter in words: what the sandbox's programs use, and what it takes here. */
export function memTitle(m: Pick<MetricsEvent, "mem_bytes" | "mem_total_bytes" | "host_mem_bytes">): string {
  const used = `In use: ${bytes(m.mem_bytes)}${m.mem_total_bytes > 0 ? ` of ${bytes(m.mem_total_bytes)}` : ""}`;
  return m.host_mem_bytes > m.mem_bytes ? `${used}. With its file cache it takes ${bytes(m.host_mem_bytes)} of this computer's memory.` : used;
}
