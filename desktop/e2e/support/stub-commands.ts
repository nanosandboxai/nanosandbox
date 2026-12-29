// Test-only stub answers for `command_run` / `command_confirm` (see ipc-stub.ts):
// sample outcomes for the slash commands with their own UI surfaces —
// `/logs` (drawer Logs tab), `/discard`, `/apply --force`, `/destroy` and
// `/gc` (confirms), and the tables / details of `/disk`, `/mounts`,
// `/projects`, `/agent list|show`, `/skills show`, `/gc --dry-run` and `/sync`.
import type { CommandOutcome } from "../../src/ipc/bindings/CommandOutcome";
import type { ConfirmAction } from "../../src/ipc/bindings/ConfirmAction";

const PROJECT = "~/devdone-labs/nanosandbox";
const CLONE = "~/.nanosandbox/clones/8f3a/a3f9c1";

/** What `command_run` answers for `input` in the stub, with `sandbox` focused. */
export function stubCommand(input: string, paneId: number | null, sandbox: string | null): CommandOutcome {
  const words = input.trim().split(/\s+/);
  const [cmd, arg] = words;
  const focused = paneId ?? 1;
  switch (cmd) {
    case "/logs":
      return { kind: "OpenLogs", sandbox: sandbox ?? "claude-a3f9c1", tail: arg ? Number(arg) : 50 };
    case "/discard":
      return {
        kind: "Confirm",
        action: { kind: "Discard", pane_id: focused },
        title: "Discard claude's changes?",
        body: "The project clone is reset to its base commit 4e1c2a9: every agent commit and uncommitted change since then is lost. The source project and its refs/nanosb review refs are not touched.",
        items: [`clone ${CLONE}`, "reset --hard 4e1c2a9"],
        confirm: "Discard"
      };
    case "/apply":
      if (arg === "--force") {
        return {
          kind: "Confirm",
          action: { kind: "ApplyForce", pane_id: focused },
          title: "Force-apply claude's commits?",
          body: "Merges the agent's synced commits into your current branch even when it cannot fast-forward (a merge commit). Conflicts stop the merge for you to resolve.",
          items: ["merge refs/nanosb/a3f9c1", `into the current branch of ${PROJECT}`],
          confirm: "Force apply"
        };
      }
      return { kind: "Message", text: "Applied refs/nanosb/a3f9c1 into your branch (fast-forward)." };
    case "/destroy":
      return {
        kind: "Confirm",
        action: { kind: "Destroy", pane_ids: [1, 2, 3, 4] },
        title: "Destroy 4 agents?",
        body: "Each sandbox below is killed and its pane removed. Work in a project clone is committed and fetched back to the project's refs/nanosb/<id> before the clone is deleted. The app stays open.",
        items: [
          `claude · sandbox claude-a3f9c1 · clone ${CLONE}`,
          "codex · sandbox codex-7be210 · clone ~/.nanosandbox/clones/8f3a/7be210",
          "goose · sandbox goose-c41d08 · clone ~/.nanosandbox/clones/8f3a/c41d08",
          "opencode · sandbox opencode-91aa4e · no project clone"
        ],
        confirm: "Destroy"
      };
    case "/disk":
      return {
        kind: "Table",
        title: "nanosb state disk usage",
        columns: ["Directory", "Size"],
        rows: [
          ["clones", "412.3 MiB"],
          ["sandboxes", "1.9 GiB"],
          ["images", "3.4 GiB"]
        ],
        note: "Under ~/.nanosandbox"
      };
    case "/gc": {
      const dir = "~/.nanosandbox/sandboxes/opencode-91aa4e";
      const others = "2 other stopped sandboxes not created by this app are left alone (use `nanosb gc`).";
      return arg === "--dry-run"
        ? {
            kind: "Table",
            title: "gc dry run",
            columns: ["Sandbox", "Directory", "Size"],
            rows: [["opencode-91aa4e", dir, "212.0 MiB"]],
            note: `1 stopped sandbox(es) created by this app would be removed.\n${others}\n3 clone tree(s) present; /gc never removes clones (\`nanosb gc\` reclaims unreferenced ones).\nNothing was removed.`
          }
        : {
            kind: "Confirm",
            action: { kind: "Gc", sandboxes: ["opencode-91aa4e"], pane_ids: [] },
            title: "Remove 1 stopped sandbox?",
            body: `Each stopped sandbox below was created by this app; its state directory (logs and saved spec) is deleted, so it cannot be restarted. Each is checked again just before removal and kept if it is no longer proven stopped. A pane still open on one closes and its project clone is torn down (work committed and fetched back first). ${others}`,
            items: [`opencode-91aa4e · ${dir} · 212.0 MiB`],
            confirm: "Remove"
          };
    }
    case "/mounts":
      return {
        kind: "Table",
        title: "Mounts · claude",
        columns: ["Mode", "Host", "Guest"],
        rows: [["RW", CLONE, "/home/developer"]],
        note: `Source repo: ${PROJECT}\nAlso: agent config/state mounts are set up by the deploy planner (read-only + per-sandbox state).`
      };
    case "/projects":
    case "/project":
      if (arg === "forget" || (cmd === "/project" && arg)) return { kind: "ProjectsChanged", text: arg === "forget" ? `Forgot project '${words[2] ?? ""}'.` : `Active project: nanosandbox (${PROJECT})` };
      return {
        kind: "Table",
        title: cmd === "/project" ? "Active project: (all projects)" : "Registered projects",
        columns: ["#", "Project", "Path", "Last used"],
        rows: [
          ["1", "nanosandbox", PROJECT, "2m ago"],
          ["2", "webshop", "~/devdone-labs/webshop", "3h ago"]
        ],
        note: cmd === "/project" ? "Use /project <n|path> to switch." : null
      };
    case "/agent":
      if (arg === "list") {
        return {
          kind: "Table",
          title: "Available agents",
          columns: ["Agent", "Description", "Tags"],
          rows: [
            ["reviewer", "Reviews pull requests", "review"],
            ["tester", "Writes and runs tests", "testing"]
          ],
          note: null
        };
      }
      if (arg === "show") {
        return {
          kind: "Details",
          title: `Agent: ${words[2] ?? "reviewer"}`,
          fields: [
            { key: "Description", value: "Reviews pull requests" },
            { key: "Skills", value: "tdd, lint" },
            { key: "MCPs", value: "github" }
          ],
          body: "You review code changes for correctness and clarity…"
        };
      }
      break;
    case "/skills":
      if (arg === "show") {
        return {
          kind: "Details",
          title: `Skill: ${words[2] ?? "tdd"}`,
          fields: [
            { key: "Description", value: "Test-driven development" },
            { key: "Version", value: "1.0" }
          ],
          body: "# TDD\n\nWrite the failing test first."
        };
      }
      break;
    case "/sync":
      if (!arg) {
        return {
          kind: "Details",
          title: "Git sync · claude",
          fields: [
            { key: "Git sync", value: "OFF (safe)" },
            { key: "Notify on commit", value: "ON" },
            { key: "Branch", value: "nanosb/a3f9c1" }
          ],
          body: null
        };
      }
      break;
  }
  return { kind: "Message", text: `(stub) ${input}` };
}

/** What `command_confirm` answers in the stub. */
export function stubConfirm(action: ConfirmAction): CommandOutcome {
  switch (action.kind) {
    case "Discard":
      return { kind: "Message", text: "Discarded agent changes (in-guest reset to 4e1c2a9)." };
    case "ApplyForce":
      return { kind: "Message", text: "Applied refs/nanosb/a3f9c1 into your branch." };
    case "Destroy":
      return {
        kind: "Table",
        title: `Destroyed ${action.pane_ids.length} agent(s)`,
        columns: ["Agent", "Sandbox", "Result"],
        rows: action.pane_ids.map((id) => [`pane ${id}`, "—", "(stub) killed"]),
        note: null
      };
    case "Gc":
      return {
        kind: "Table",
        title: `gc: removed ${action.sandboxes.length} stopped sandbox(es)`,
        columns: ["Sandbox", "Directory", "Result"],
        rows: action.sandboxes.map((name) => [name, `~/.nanosandbox/sandboxes/${name}`, "Removed."]),
        note: "2 other stopped sandboxes not created by this app are left alone (use `nanosb gc`)."
      };
  }
}
