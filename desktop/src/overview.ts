// What the Overview page shows of this computer's sandboxes (no DOM, no IPC).
import type { MetricsEvent } from "./ipc/bindings/MetricsEvent";
import type { SandboxRow } from "./ipc/bindings/SandboxRow";
import { needsUser, type Notice } from "./notices";
import { exitCode, isUp } from "./sandboxes";

/** A sandbox that waits on the user. */
interface SandboxNeed {
  kind: "failed" | "overdue";
  key: string;
  title: string;
  text: string;
  row: SandboxRow;
}

/** A notice that does. */
interface NoticeNeed {
  kind: "notice";
  key: string;
  title: string;
  text: string;
  notice: Notice;
}

/** One line of "Needs you". */
export type Need = SandboxNeed | NoticeNeed;

/** What the app does to a sandbox for too long. */
const SLOW: Partial<Record<SandboxRow["state"], string>> = { restarting: "restart", pausing: "pause", resuming: "resume", removing: "delete" };

/** What waits on the user: sandboxes that failed or take too long, then the notices that ask for something. */
export function needs(rows: readonly SandboxRow[], notices: readonly Notice[]): Need[] {
  const failed = rows
    .filter((r) => r.state === "error")
    .map((row): Need => {
      const code = exitCode(row);
      return { kind: "failed", key: `s:${row.name}`, title: `${row.name} failed`, text: code === null ? "It gave no reason. Its logs may say more." : `It ended with exit code ${code}. Its logs may say more.`, row };
    });
  const overdue = rows
    .filter((r) => r.overdue)
    .map((row): Need => ({ kind: "overdue", key: `s:${row.name}`, title: `${row.name} takes long to ${SLOW[row.state] ?? "stop"}`, text: "You can wait, or kill it.", row }));
  const asked = notices.filter(needsUser).map((notice): Need => ({ kind: "notice", key: `n:${notice.id}`, title: notice.title, text: notice.detail ?? "", notice }));
  return [...failed, ...overdue, ...asked];
}

/** "2 things need you". */
export function needsLine(n: number): string {
  return n === 0 ? "Nothing needs you right now" : n === 1 ? "1 thing needs you" : `${n} things need you`;
}

/** The sandboxes that are up or starting, those with an agent first, then the longest running. */
export function active(rows: readonly SandboxRow[]): SandboxRow[] {
  const at = (r: SandboxRow) => r.started_at_ms ?? Number.MAX_SAFE_INTEGER;
  return rows.filter((r) => isUp(r) || r.state === "starting").sort((a, b) => Number(a.agent === null) - Number(b.agent === null) || at(a) - at(b) || a.name.localeCompare(b.name));
}

/** "2 running, 1 paused" of those that are up. */
export function statesLine(rows: readonly SandboxRow[]): string {
  const paused = rows.filter((r) => r.state === "paused").length;
  const starting = rows.filter((r) => r.state === "starting").length;
  const parts = [
    [rows.length - paused - starting, "running"],
    [starting, "starting"],
    [paused, "paused"]
  ] as const;
  return (
    parts
      .filter(([n]) => n > 0)
      .map(([n, how]) => `${n} ${how}`)
      .join(", ") || "none right now"
  );
}

/** What the running ones use, as far as it was measured. */
export function inUse(rows: readonly SandboxRow[], metrics: Record<string, MetricsEvent>): { cpus: number; memory: number } {
  let cpus = 0;
  let memory = 0;
  for (const r of rows) {
    const m = metrics[r.name];
    if (!m) continue;
    cpus += m.cpus;
    memory += Math.max(m.host_mem_bytes, m.mem_bytes);
  }
  return { cpus, memory };
}
