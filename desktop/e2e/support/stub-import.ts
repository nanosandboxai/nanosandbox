// Test-only stub data for Import sandbox.yml (the `import` screen; see
// ipc-stub.ts). The manifest is the repo's
// examples/sandboxes/sandbox.yml cut to four entries, against the sketch's
// Sandboxes rows: web-preview runs unchanged, pg-test runs with an older config.
import { channelId } from "./channel";
import type { ImportEntry } from "../../src/ipc/bindings/ImportEntry";
import type { ImportEvent } from "../../src/ipc/bindings/ImportEvent";
import type { ImportPreview } from "../../src/ipc/bindings/ImportPreview";
import type { ImportResult } from "../../src/ipc/bindings/ImportResult";

const DIR = "/Users/me/devdone-labs/nanosandbox/examples/sandboxes";

/** The manifest the `import` screen opens and the file picker picks. */
export const STUB_MANIFEST = `${DIR}/sandbox.yml`;

const KEYS = ["ANTHROPIC_API_KEY", "CURSOR_API_KEY", "GEMINI_API_KEY", "GITHUB_PERSONAL_ACCESS_TOKEN", "OPENAI_API_KEY"];

function entry(over: Partial<ImportEntry> & Pick<ImportEntry, "name">): ImportEntry {
  return {
    key: over.name,
    agent: null,
    image: null,
    model: null,
    interactive: false,
    auto_mode: false,
    project: null,
    cpus: 2,
    memory_mb: 4096,
    mcp: 0,
    skills: 0,
    env_keys: KEYS,
    mounts: [],
    existing: null,
    action: "create",
    notice: null,
    error: null,
    ...over
  };
}

function preview(force: boolean): ImportPreview {
  const entries = [
    entry({ name: "claude-fullstack", agent: "claude", model: "claude-sonnet-4-5-20250929", image: "ghcr.io/nanosandboxai/nanosandbox/claude:latest", interactive: true, cpus: 4, memory_mb: 8192, mcp: 2, skills: 3 }),
    entry({ name: "claude-net-mounts", agent: "claude", image: "ghcr.io/nanosandboxai/nanosandbox/claude:latest", interactive: true, mcp: 1, skills: 2, mounts: [`${DIR}/./data → /workspace/data (ro)`] }),
    entry({ name: "pg-test", image: "docker.io/library/postgres:17", cpus: 1, memory_mb: 1024, env_keys: ["POSTGRES_PASSWORD"], existing: "running", action: "recreate" }),
    entry({ name: "web-preview", image: "docker.io/library/node:22-alpine", cpus: 1, memory_mb: 512, env_keys: [], existing: "running", action: force ? "recreate" : "unchanged" })
  ];
  return { file: STUB_MANIFEST, dir: DIR, entries, error: null, can_apply: true };
}

const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** What applying each entry ends with (pg-test's new config fails to boot; claude-fullstack misses a skill). */
function outcome(e: ImportEntry, paneId: number | null): ImportResult {
  if (e.name === "pg-test") {
    return { name: e.name, outcome: "failed", detail: "sandbox failed to start (see supervisor.log) (the supervisor was stopped)", pane_id: null, skill_problems: [] };
  }
  if (e.action === "unchanged") return { name: e.name, outcome: "unchanged", detail: "already running with this config", pane_id: null, skill_problems: [] };
  const done = e.action === "recreate" ? "recreated" : e.action === "start" ? "started" : "created";
  // One of claude-fullstack's sandbox.yml skills is in no catalog.
  const skill_problems = e.name === "claude-fullstack" ? ["Unknown skill: web-research"] : [];
  return { name: e.name, outcome: done, detail: e.image ?? "", pane_id: paneId, skill_problems };
}

/**
 * Answer `import_preview` / `import_apply`; `undefined` for anything else.
 * `send` delivers a channel message; `addPane` adds a headless pane and
 * returns its id.
 */
export function importHandle(
  cmd: string,
  args: Record<string, unknown>,
  send: (channel: number, index: number, message: unknown) => void,
  addPane: (sandbox: string, agent: string | null, model: string | null) => number
): unknown {
  const force = args.force === true;
  if (cmd === "import_preview") return preview(force);
  if (cmd !== "import_apply") return undefined;
  const selected = Array.isArray(args.selected) ? args.selected.map(String) : [];
  const channel = channelId(args.onEvent);
  let index = 0;
  const emit = (ev: ImportEvent) => {
    if (channel !== null) send(channel, index++, ev);
  };
  return (async () => {
    const results: ImportResult[] = [];
    for (const e of preview(force).entries.filter((x) => selected.includes(x.name))) {
      emit({ kind: "Applying", name: e.name });
      await delay(250);
      const ok = e.name !== "pg-test" && e.action !== "unchanged";
      const result = outcome(e, ok ? addPane(e.name, e.agent, e.model) : null);
      emit({ kind: "Done", result });
      results.push(result);
    }
    return results;
  })();
}
